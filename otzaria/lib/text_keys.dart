/// The keys of identical-text grouping ([lineDedupHash]), read and made off
/// the calling isolate; used by library.dart only.
library;

import 'dart:async';
import 'dart:collection';
import 'dart:io';
import 'dart:isolate';
import 'dart:math';
import 'dart:typed_data';

import 'data_source.dart';
import 'user_documents.dart';

/// The most lines a reader reads between two looks at whether it is closed.
const int _linesPerRead = 1024;

/// The isolates that read lines' texts, each through a data source of its own,
/// and give back only their keys. A reader starts when there are lines for it,
/// and opens its data source with its first library line. [close] when the
/// grouping ends: nothing stays open after it.
final class TextKeyReaders {
  TextKeyReaders(this._open);
  final SeforimDataSourceOpener _open;
  final _readers = <Future<_Reader>>[];
  Future<void>? _closing;

  /// One processor is left to the caller; more than four gain little (the
  /// caller puts the hits in their groups one after the other).
  static final int most = (Platform.numberOfProcessors - 1).clamp(1, 4);

  /// The key of each of these library lines (0: no text, or too short), in
  /// their order. Shared out so that no reader gets less than one read.
  Future<List<Int64List>> ofLines(Int64List ids) {
    final parts = (ids.length / _linesPerRead).ceil().clamp(1, most);
    final size = (ids.length / parts).ceil();
    return Future.wait([
      for (var p = 0; p < parts; p++)
        _ask(p, Int64List.sublistView(ids, min(p * size, ids.length), min((p + 1) * size, ids.length))),
    ]);
  }

  /// The key of each of these texts (null: 0).
  Future<Int64List> ofTexts(List<String?> texts) => _ask(0, texts);

  Future<Int64List> _ask(int reader, Object job) async {
    if (_closing != null) throw StateError('the readers of line texts are closed');
    if (reader == _readers.length) _readers.add(_Reader.spawn(_open)..ignore());
    return (await _readers[reader]).ask(job);
  }

  /// Ends the readers, a read underway at its next [_linesPerRead] lines;
  /// completes when their data sources are closed.
  Future<void> close() => _closing ??= Future.wait([
        for (final r in _readers) r.then((r) => r.close(), onError: (_) {}),
      ]);
}

final class _Reader {
  _Reader._(this._send, this._ended);
  final SendPort _send;
  final Completer<void> _ended;
  final _asked = Queue<Completer<Int64List>>();

  static Future<_Reader> spawn(SeforimDataSourceOpener open) async {
    final receive = ReceivePort();
    final ready = Completer<SendPort>(), ended = Completer<void>();
    _Reader? reader;
    receive.listen((m) {
      switch (m) {
        case SendPort():
          ready.complete(m);
        case Int64List():
          reader?._asked.removeFirst().complete(m);
        case (final Object e, final StackTrace st):
          reader?._asked.removeFirst().completeError(e, st);
        case null: // the isolate ended (onExit)
          receive.close();
          final e = StateError('the reader of line texts ended');
          if (!ready.isCompleted) ready.completeError(e);
          for (final c in reader?._asked ?? const <Completer<Int64List>>[]) {
            c.completeError(e);
          }
          ended.complete();
      }
    });
    try {
      await Isolate.spawn(_read, (receive.sendPort, open), debugName: 'otzaria_search texts', onExit: receive.sendPort);
      return reader = _Reader._(await ready.future, ended);
    } catch (_) {
      receive.close();
      rethrow;
    }
  }

  Future<Int64List> ask(Object job) {
    if (_ended.isCompleted) return Future.error(StateError('the reader of line texts ended'));
    final c = Completer<Int64List>()..future.ignore();
    _asked.add(c);
    _send.send(job);
    return c.future;
  }

  Future<void> close() {
    _send.send(null);
    return _ended.future;
  }
}

/// A reader's isolate: line ids or texts in, their keys (or the error) out, in
/// the order asked; null ends it.
void _read((SendPort, SeforimDataSourceOpener) args) {
  final (out, open) = args;
  final jobs = ReceivePort();
  SeforimDataSource? source;
  var closed = false;
  var last = Future<void>.value();

  Future<Int64List> keys(Object? job) async {
    if (job is List<String?>) {
      return Int64List.fromList([for (final t in job) t == null ? 0 : lineDedupHash(t)]);
    }
    final ids = job as Int64List;
    final keys = Int64List(ids.length);
    final db = source ??= open();
    // in the order the lines are stored, whatever the hits' order
    final at = List.generate(ids.length, (i) => i, growable: false);
    for (var i = 1; i < ids.length; i++) {
      if (ids[i] < ids[i - 1]) {
        at.sort((a, b) => ids[a].compareTo(ids[b]));
        break;
      }
    }
    for (var from = 0; from < at.length && !closed; from += _linesPerRead) {
      final part = at.sublist(from, min(from + _linesPerRead, at.length));
      final texts = await db.lineTexts([for (final i in part) ids[i]]);
      for (final i in part) {
        if (texts[ids[i]] case final text?) keys[i] = lineDedupHash(text);
      }
      // a turn of the event loop: a close is seen
      await Future<void>.delayed(Duration.zero);
    }
    return keys;
  }

  jobs.listen((job) {
    if (job == null) closed = true;
    last = last.then((_) async {
      if (job == null) {
        try {
          source?.close();
        } finally {
          Isolate.exit();
        }
      }
      if (closed) return;
      try {
        out.send(await keys(job));
      } catch (e, st) {
        try {
          out.send((e, st));
        } catch (_) {
          out.send((RemoteError('$e', '$st'), st)); // an error that crosses no isolate
        }
      }
    });
  });
  out.send(jobs.sendPort);
}

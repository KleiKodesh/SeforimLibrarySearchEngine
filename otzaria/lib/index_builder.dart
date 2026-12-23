// First-run index build and per-book update from seforim.db, for hosts
// (Otzaria, demos): the same steps as the demo's `build` command, with a
// progress stream and cancellation, run on a background isolate.
import 'dart:async';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'otzaria_search.dart';
import 'book_updates.dart';
import 'note_ids.dart';
import 'note_layout.dart';
import 'data_source.dart';
import 'composite_source.dart' show CompositeSeforimDataSource;
import 'seforim_sql_db.dart' show SeforimSqlDb;

/// Lines per commit of [buildIndexFromDb]: the disjoint full build merges 4
/// adjacent segments as it goes after each commit (buildexp run 46266702608).
const fullBuildLinesPerCommit = 1000000;

/// The stage of an index build.
enum IndexBuildStage { indexing, merging, fmSidecar, updating, done }

/// One progress report of [SeforimIndexBuilder]: [done] of [total] lines
/// while indexing (total = every line + note of the DB); 0 / 0 in the
/// stages that are one native call.
final class IndexBuildProgress {
  const IndexBuildProgress(this.stage, this.done, this.total, {this.elapsedMs = 0, this.message});
  final IndexBuildStage stage;
  final int done, total, elapsedMs;
  final String? message;
  double? get fraction => total > 0 ? done / total : null;
  @override
  String toString() => '${stage.name} $done/$total ${elapsedMs}ms${message == null ? '' : ' $message'}';
}

/// Whether an index build feeds book [bookId]'s own lines: with [textParts]
/// a virtual notes book feeds none (its notes are its source lines' parts).
bool feedsBook(int bookId, bool textParts) => !(textParts && isVirtualId(bookId));

/// The bytes a fed line counts toward a batch's budget (its text and parts,
/// UTF-16, plus the row).
int lineDocumentBytes(LineDocument d) {
  var n = 2 * d.text.length + 64;
  for (final p in d.parts ?? const <String>[]) {
    n += 2 * p.length + 2;
  }
  return n;
}

/// The documents an index build feeds for book [bookId] (a full build, a
/// per-book update, the demo's build): its lines in reading order with
/// positions from [position]; a notes line takes its anchor line's section
/// (Otzaria indexes a note inside its line) and stands alone (no cross-line
/// phrase); a heading line interrupts the text.
///
/// [textParts] (an index built with [IndexOptions.textParts]): the line and
/// its footnotes are one document, every line laid out as Otzaria 7.6.2
/// indexes it ([otzariaNoteParts]: its footnote markers and bodies out of the
/// line, one part per run of adjacent ones), its notes' `line_note` rows read
/// per chunk of 1000 lines ([LineNotesSource.lineNoteRows], synchronous on the
/// build isolate); the notes are not fed as notes-book lines ([feedsBook]).
Iterable<LineDocument> bookLineDocuments(SeforimDataSource db, int bookId, int position,
    {bool textParts = false}) sync* {
  if (!feedsBook(bookId, textParts)) return;
  if (textParts && !isVirtualId(bookId)) {
    LineNotesSource? notes;
    if (db.hasNotes) {
      if (db is! LineNotesSource) {
        throw StateError('lines of parts: the source holds footnotes but does not read them per line '
            '(LineNotesSource)');
      }
      notes = db as LineNotesSource;
    }
    final chunk = <DbLine>[];
    Iterable<LineDocument> flush() sync* {
      if (chunk.isEmpty) return;
      final read = notes?.lineNoteRows([for (final l in chunk) l.id]);
      if (read is Future) throw StateError('lines of parts: the build needs a synchronous lineNoteRows');
      final rows = read;
      for (final line in chunk) {
        final (text, parts) = otzariaNoteParts(line.text, rows?[line.id]);
        yield LineDocument(
            lineId: line.id,
            position: position++,
            bookId: line.bookId,
            text: text,
            parts: parts,
            noCross: line.text.startsWith('<h'));
      }
      chunk.clear();
    }

    for (final line in db.bookLines(bookId)) {
      chunk.add(line);
      if (chunk.length == 1000) yield* flush();
    }
    yield* flush();
    return;
  }
  for (final line in db.bookLines(bookId)) {
    yield LineDocument(
        lineId: line.id,
        position: position++,
        bookId: line.bookId,
        text: line.text,
        sectionOf: noteSourceOf(line.id)?.sourceLineId,
        noCross: line.text.startsWith('<h') || isVirtualId(line.id));
  }
}

/// Thrown by [buildIndexFromDb] when its `cancelled` callback returns true.
class IndexBuildCancelled implements Exception {
  const IndexBuildCancelled();
  @override
  String toString() => 'index build cancelled';
}

/// Builds a fresh index at [dir] from [db] in catalog order: every line (and
/// every footnote as its virtual notes book, issue #13; with
/// [IndexOptions.textParts], each line with its footnotes as its parts
/// instead, [bookLineDocuments]) with its section and no-cross flag, then
/// one merged segment and the FM-index sidecar. The
/// payload records the DB fingerprint and line count (what
/// [updateChangedBooks] and [SeforimIndexBuilder.needsBuild] read).
/// Synchronous: call it on a background isolate (or use [SeforimIndexBuilder]).
/// The whole build holds [dir]'s update lock ([takeUpdateLockWaiting]: it
/// waits while another program updates the folder). A cancelled or failed
/// build empties the folder again with the engine's create (left as is while
/// another program has the index open: it then reads as not built).
void buildIndexFromDb(SeforimDataSource db, String dir,
    {IndexOptions options = const IndexOptions(),
    void Function(IndexBuildProgress)? onProgress,
    bool Function()? cancelled,
    int maxBooks = 0}) {
  db.checkNoteIds();
  final sw = Stopwatch()..start();
  void report(IndexBuildStage s, int done, int total) =>
      onProgress?.call(IndexBuildProgress(s, done, total, elapsedMs: sw.elapsedMilliseconds));
  // Another program (Kitvei HaKodesh) may use the same folder: the whole build
  // holds the folder's update lock, waiting while the other program updates it.
  final lock = takeUpdateLockWaiting(dir, cancelled: cancelled, onWait: onProgress);
  try {
    _buildLocked(db, dir, options, report, onProgress != null, cancelled, maxBooks);
  } finally {
    lock.release();
  }
}

void _buildLocked(SeforimDataSource db, String dir, IndexOptions options,
    void Function(IndexBuildStage, int, int) report, bool countTotal, bool Function()? cancelled, int maxBooks) {
  final books = maxBooks > 0 ? db.catalogBookOrder().take(maxBooks).toList() : db.catalogBookOrder();
  var total = 0;
  if (countTotal) {
    for (final b in books) {
      if (!feedsBook(b, options.textParts)) continue;
      total += db.bookLineCount(b);
    }
  }
  // The engine's create empties the folder (or, while the index is open in
  // another program, replaces it in place at the first commit): never a
  // folder delete under a program that has it open.
  final index = SeforimIndex.create(dir, options);
  try {
    // The engine's full-build writer (auto mode): one indexing thread over this
    // catalog-ordered feed, so its segments are disjoint and merged as it goes
    // after each commit (4 adjacent at a time). Normal priority: the OS
    // background mode starved the build on Windows (buildprof run 46244427221).
    final w = index.openWriter();
    var position = 0;
    var sinceCommit = 0;
    final batch = <LineDocument>[];
    var batchBytes = 0;
    // The scan reads every line once: no big SQLite page cache or mmap for it
    // (memexp run 46315698852: lower build peak, same time).
    _leanScan(db, true);
    try {
      report(IndexBuildStage.indexing, 0, total);
      for (final bookId in books) {
        if (cancelled?.call() ?? false) throw const IndexBuildCancelled();
        for (final doc in bookLineDocuments(db, bookId, position,
            textParts: options.textParts)) {
          batch.add(doc);
          position++;
          batchBytes += lineDocumentBytes(doc);
          if (batch.length == 1000 || batchBytes >= 16000000) {
            w.addAll(batch);
            sinceCommit += batch.length;
            batch.clear();
            batchBytes = 0;
            report(IndexBuildStage.indexing, position, total);
            // no payload yet: a build killed here still reads as not built
            if (sinceCommit >= fullBuildLinesPerCommit) {
              w.commit();
              sinceCommit = 0;
            }
          }
        }
      }
      w.addAll(batch);
      w.commit('{"lines":$position,"db":"${db.fingerprint()}","notes":${db.hasNotes ? 1 : 0}'
          '${options.textParts ? ',$noteLayoutPayload' : ''}}');
    } catch (_) {
      w.rollback();
      w.close();
      rethrow;
    } finally {
      _leanScan(db, false);
    }
    report(IndexBuildStage.indexing, position, total);
    if (cancelled?.call() ?? false) {
      w.close();
      throw const IndexBuildCancelled();
    }
    report(IndexBuildStage.merging, 0, 0);
    // the same writer: the merges it started as it went land first
    w.mergeAndClose();
    report(IndexBuildStage.fmSidecar, 0, 0);
    index.buildFmSidecar();
    report(IndexBuildStage.done, position, total);
  } catch (_) {
    index.close();
    // what was built is dropped (its commits carry no payload, so it reads as
    // not built either way); left as is while another program has it open
    try {
      SeforimIndex.create(dir, options).close();
    } catch (_) {}
    rethrow;
  }
  index.close();
}

/// The owner text this package's builder gives an index folder's update lock
/// ([UpdateLock.take]), shown to another program that finds it held.
const indexBuilderLockOwner = 'Otzaria';

/// How long [takeUpdateLockWaiting] waits between tries.
const updateLockRetryDelay = Duration(milliseconds: 500);

/// Takes [dir]'s update lock (the folder is created if missing), waiting
/// while another process holds it: Otzaria and Kitvei HaKodesh can share one
/// index folder, and an update by one waits for the other's (never builds
/// over it). [onWait] gets one progress report when it has to wait (stage
/// indexing, 0 / 0, its message names the holder). [cancelled] is checked
/// between tries: true throws [IndexBuildCancelled]. Synchronous (it sleeps):
/// call it on a background isolate, as the builder does.
UpdateLock takeUpdateLockWaiting(String dir,
    {String owner = indexBuilderLockOwner, bool Function()? cancelled, void Function(IndexBuildProgress)? onWait}) {
  var reported = false;
  while (true) {
    try {
      return UpdateLock.take(dir, owner: owner);
    } on SeforimEngineException catch (e) {
      if (!isEngineBusy(e)) rethrow;
    }
    if (cancelled?.call() ?? false) throw const IndexBuildCancelled();
    if (!reported) {
      reported = true;
      final holder = UpdateLock.ownerOf(dir);
      final who = holder == null || holder.host.isEmpty ? 'another program' : holder.host;
      onWait?.call(IndexBuildProgress(IndexBuildStage.indexing, 0, 0, message: 'waiting: $who is updating the index'));
    }
    sleep(updateLockRetryDelay);
  }
}

/// Background-isolate index build / update from seforim.db for a host's
/// first run and later DB changes.
abstract final class SeforimIndexBuilder {
  /// True when [dir] holds no usable index: missing, not
  /// openable (an older index format), built without a payload, or (with
  /// [options]) built with other index options.
  static bool needsBuild(String dir, {IndexOptions? options}) {
    if (!SeforimIndex.exists(dir)) return true;
    try {
      final i = SeforimIndex.open(dir);
      try {
        final info = i.info();
        final p = info.payload;
        // built with other options (positions / keep marks / lines of parts): rebuild
        if (options != null &&
            (info.positions != options.positions ||
                info.keepMarks != options.keepMarks ||
                info.textParts != options.textParts)) {
          return true;
        }
        // lines of parts with the removed appended footnote layout: rebuild
        if (info.oldNoteLayout) return true;
        // built with the old semantic columns (payload `chunk_keys`, format tantivy22): rebuild
        return p == null || !p.contains('"lines"') || p.contains('"chunk_keys"');
      } finally {
        i.close();
      }
    } catch (_) {
      return true;
    }
  }

  /// Builds [dir] on a new isolate from the database [open] opens there
  /// (the host's own [SeforimDataSource]; closed after the build); the
  /// stream reports progress and closes after [IndexBuildStage.done] (or with
  /// the error, [IndexBuildCancelled] after [cancel] completes).
  /// [nativePath]: the native library for the isolate (default: the
  /// package's own).
  static Stream<IndexBuildProgress> build(SeforimDataSourceOpener open, String dir,
          {IndexOptions options = const IndexOptions(), Future<void>? cancel, int maxBooks = 0, String? nativePath}) =>
      _run(cancel, nativePath, (send, isCancelled) {
        final db = open();
        try {
          buildIndexFromDb(db, dir,
              options: options, onProgress: send, cancelled: isCancelled, maxBooks: maxBooks);
        } finally {
          db.close();
        }
      });

  /// Builds when [needsBuild], otherwise runs the per-book update
  /// ([updateChangedBooks]); an update that cannot serve the change
  /// (replaced DB without content hashes) rebuilds.
  ///
  /// The decision and the work hold [dir]'s update lock: while another
  /// program (Kitvei HaKodesh on the same folder) builds or updates it, this
  /// waits ([takeUpdateLockWaiting]) and then decides on what that program
  /// left, so it never rebuilds over that program's build.
  static Stream<IndexBuildProgress> ensure(SeforimDataSourceOpener open, String dir,
          {IndexOptions options = const IndexOptions(), Future<void>? cancel, String? nativePath}) =>
      _run(cancel, nativePath, (send, isCancelled) {
        final lock = takeUpdateLockWaiting(dir, cancelled: isCancelled, onWait: send);
        try {
          _ensureLocked(open, dir, options, send, isCancelled);
        } finally {
          lock.release();
        }
      });

  static void _ensureLocked(SeforimDataSourceOpener open, String dir, IndexOptions options,
      void Function(IndexBuildProgress) send, bool Function() isCancelled) {
    final db = open();
    try {
      if (needsBuild(dir, options: options)) {
        buildIndexFromDb(db, dir, options: options, onProgress: send, cancelled: isCancelled);
        return;
      }
      final index = SeforimIndex.open(dir);
      BookUpdateReport r;
      try {
        send(const IndexBuildProgress(IndexBuildStage.updating, 0, 0));
        r = updateChangedBooks(index, db, cancelled: isCancelled);
        if (r.applicable && r.mergeStarted) index.waitBackgroundMerge();
      } finally {
        index.close();
      }
      if (!r.applicable) {
        buildIndexFromDb(db, dir, options: options, onProgress: send, cancelled: isCancelled);
      } else {
        send(IndexBuildProgress(IndexBuildStage.done, r.linesWritten, r.linesWritten, message: '$r'));
      }
    } finally {
      db.close();
    }
  }

  static Stream<IndexBuildProgress> _run(
      Future<void>? cancel, String? nativePath, void Function(void Function(IndexBuildProgress), bool Function()) body) {
    final flag = calloc<Uint8>();
    final address = flag.address;
    final ctl = StreamController<IndexBuildProgress>();
    final port = ReceivePort();
    var freed = false;
    cancel?.then((_) {
      if (!freed) flag.value = 1;
    });
    port.listen((m) {
      if (m is IndexBuildProgress) {
        ctl.add(m);
      } else {
        port.close();
        freed = true;
        calloc.free(flag);
        if (m is List && m.length == 2) {
          ctl.addError(m[0] == 'cancelled' ? const IndexBuildCancelled() : Exception(m[0]), m[1] as StackTrace?);
        }
        ctl.close();
      }
    });
    _launch(port.sendPort, address, nativePath, body).catchError((Object e) {
      port.sendPort.send(['$e', null]);
    });
    return ctl.stream;
  }

  // separate so the isolate's closure captures only sendable values
  static Future<void> _launch(SendPort send, int address, String? nativePath,
          void Function(void Function(IndexBuildProgress), bool Function()) body) =>
      Isolate.run(() {
        final f = Pointer<Uint8>.fromAddress(address);
        try {
          SeforimNative.load(nativePath);
          body(send.send, () => f.value != 0);
          send.send(null);
        } on IndexBuildCancelled {
          send.send(['cancelled', null]);
        } on BookUpdateCancelled {
          send.send(['cancelled', null]);
        } catch (e, st) {
          send.send(['$e', st]);
        }
      });
}

/// [SeforimSqlDb.leanScan] of the source (each part of a composite one).
void _leanScan(SeforimDataSource db, bool on) {
  if (db is SeforimSqlDb) db.leanScan(on);
  if (db is CompositeSeforimDataSource) db.leanScan(on);
}

import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'models.dart';
import 'native.dart';
import 'session.dart';

/// One page of hits streamed by [SearchWorker.searchStream] (issue #16).
final class HitBatch {
  const HitBatch(this.requestId, this.offset, this.hitCount, this.hits, [this.complete = true]);

  /// The request this batch belongs to (one id per [SearchWorker.searchStream]).
  final int requestId;

  /// Index of [hits]' first entry in the search's hits.
  final int offset;

  /// Matching lines of the search taken in so far (the total once
  /// [complete]; the search streams on an index with positions, issue #21).
  final int hitCount;

  /// True when every hit of the search is in ([hitCount] is the total).
  final bool complete;

  /// Hits `[offset, offset + hits.length)`, in the search's order.
  final List<PlacedHit> hits;

  /// True for the last batch.
  bool get isLast => complete && offset + hits.length >= hitCount;
}

/// A background isolate that owns its own [SeforimIndex] and runs searches
/// there, so the calling isolate (a UI) never blocks on the engine
/// (issue #16). Requests are served one at a time, in order; one worker
/// serves any number of searches (pool several workers for parallel ones).
/// Line ids only: text fetching stays in the host.
///
/// Cancellation goes through [SearchCancelToken]: the token's native flag is
/// set from the calling isolate, so a running search stops at its next
/// check even while the worker is busy.
final class SearchWorker {
  SearchWorker._(this._isolate, this._send, this._receive);

  final Isolate _isolate;
  final SendPort _send;
  final ReceivePort _receive;
  final _pending = <int, Completer<Object?>>{};
  var _nextId = 1;
  var _closed = false;

  /// Starts a worker isolate that opens the index at [directory].
  /// [nativePath] is the native library to load there (the
  /// `SEFORIM_SEARCH_NATIVE` / default resolution when null).
  ///
  /// [noMerge] (default on): the index opens with no merges of its own
  /// ([SeforimIndex.open] `noMerge`), so an interrupted background merge
  /// does not restart (and hold the update lock) on every open; the index
  /// builder's [SeforimIndexBuilder.ensure] resumes it, or the host calls
  /// [startBackgroundMerge]. False: the engine's own behaviour (the open
  /// restarts it and warms the pages). [warm] (default on): with [noMerge],
  /// the reader still warms the pages a first search reads after opens and
  /// reloads ([SeforimIndex.open] `warm`).
  static Future<SearchWorker> spawn(String directory, {String? nativePath, bool noMerge = true, bool warm = true}) async {
    final receive = ReceivePort();
    final ready = Completer<SendPort>();
    SearchWorker? worker;
    receive.listen((m) {
      final w = worker;
      if (m == null) {
        // the worker isolate exited (onExit): fail whatever still waits
        if (!ready.isCompleted) ready.completeError(StateError('SearchWorker isolate exited'));
        w?._failAll(StateError('SearchWorker isolate exited'));
      } else if (w != null) {
        w._onReply(m);
      } else if (m is SendPort) {
        ready.complete(m);
      } else {
        final (e, st) = m as (Object, String);
        ready.completeError(e, StackTrace.fromString(st));
      }
    });
    try {
      final isolate = await Isolate.spawn(_workerMain, (receive.sendPort, directory, nativePath, noMerge, warm),
          debugName: 'otzaria_search worker', onExit: receive.sendPort);
      final send = await ready.future;
      return worker = SearchWorker._(isolate, send, receive);
    } catch (_) {
      receive.close();
      rethrow;
    }
  }

  void _failAll(Object error) {
    _closed = true;
    _receive.close();
    final waiting = _pending.values.toList();
    _pending.clear();
    for (final c in waiting) {
      c.completeError(error);
    }
  }

  void _onReply(Object? m) {
    final (id, ok, value, st) = m as (int, bool, Object?, String?);
    final c = _pending.remove(id);
    if (c == null) return;
    if (ok) {
      c.complete(value);
    } else {
      c.completeError(value!, st == null ? null : StackTrace.fromString(st));
    }
  }

  Future<T> _call<T>(String op, [Object? a, Object? b, Object? c]) {
    if (_closed) return Future.error(StateError('SearchWorker is closed'));
    final id = _nextId++;
    final done = Completer<Object?>();
    _pending[id] = done;
    _send.send((id, op, a, b, c));
    return done.future.then((v) => v as T);
  }

  /// Runs a search on the worker; the session stays there until
  /// [AsyncSearchSession.close]. [cancel] stops it and every later call of
  /// the session ([SearchCancelledException]).
  Future<AsyncSearchSession> search(SearchOptions options, {SearchCancelToken? cancel}) =>
      _open(options.toJson(), options.contextWords, cancel);

  /// [SeforimIndex.openWriter] on the worker (issue #38): the writer lives
  /// on the worker's isolate and every call is a Future, so a commit, merge
  /// or re-sort never blocks the caller. The worker serves one request at a
  /// time: a search sent while a merge runs waits for it (use a second
  /// worker for searches during long writes). One writer at a time.
  Future<AsyncIndexWriter> openWriter({int heapBytes = 0, int threads = 0, bool lowPriority = false}) async {
    final id = await _call<int>('openWriter', heapBytes, threads, lowPriority);
    return AsyncIndexWriter._(this, id);
  }

  /// [SeforimIndex.buildFmSidecar] on the worker.
  Future<bool> buildFmSidecar({SearchCancelToken? cancel}) async {
    // a Finalizable local of this async function: alive until it ends
    final SearchCancelToken? c = cancel;
    return await _call<bool>('index', 'buildFmSidecar', c?.address ?? 0);
  }

  // -- shareable indexes and peers --

  /// Opens the shareable index at [directory] on the worker (with [create], a
  /// fresh one, WIPING the directory: [SeforimIndex.createShared]; else
  /// [SeforimIndex.openShared]) and sets [rules] when given. Returns its id
  /// for [attachPeers] and the calls below.
  Future<int> openShared(String directory,
          {bool create = false, IndexOptions options = const IndexOptions(), IndexRules? rules}) =>
      _call<int>('shared', 'open', (directory, create, options, rules));

  /// [SeforimIndex.attachPeers] on the worker's index with these shareable
  /// indexes ([openShared] ids; empty detaches).
  Future<void> attachPeers(List<int> sharedIds) => _call('shared', 'attach', sharedIds);

  /// Closes a shareable index (attached, it stays open until detached). As
  /// its last holder it waits on the worker until nothing of it runs on
  /// ([SeforimIndex.closeAndWait]): the folder may then be deleted or replaced.
  Future<void> closeShared(int sharedId) => _call('shared', 'close', sharedId);

  /// [SeforimIndex.info] of a shareable index (its payload included).
  Future<IndexInfo> sharedInfo(int sharedId) => _call('shared', 'info', sharedId);

  /// [SeforimIndex.reload] of a shareable index.
  Future<void> reloadShared(int sharedId) => _call('shared', 'reload', sharedId);

  /// [SeforimIndex.reloadIfChanged] of a shareable index.
  Future<bool> reloadSharedIfChanged(int sharedId) => _call('shared', 'reloadIfChanged', sharedId);

  /// [SeforimIndex.buildFmSidecar] of a shareable index (after its merge).
  Future<bool> buildSharedFmSidecar(int sharedId, {SearchCancelToken? cancel}) async {
    // a Finalizable local of this async function: alive until it ends
    final SearchCancelToken? c = cancel;
    return await _call<bool>('shared', 'buildFmSidecar', (sharedId, c?.address ?? 0));
  }

  /// [SeforimIndex.storedTexts] of a shareable index.
  Future<List<String?>> sharedStoredTexts(int sharedId, String field, List<int> lineIds) =>
      _call('shared', 'storedTexts', (sharedId, field, lineIds));

  /// [openWriter] on a shareable index.
  Future<AsyncIndexWriter> openSharedWriter(int sharedId, {int heapBytes = 0, int threads = 0, bool lowPriority = false}) async {
    final id = await _call<int>('openSharedWriter', sharedId, (heapBytes, threads), lowPriority);
    return AsyncIndexWriter._(this, id);
  }

  /// Runs [f] on the worker isolate with its [WorkerObjects] (its index and the objects opened
  /// there: semantic engines, combined sessions) and returns its value. [f] must capture only
  /// values that cross isolates (no ports, no native handles of this isolate): build it in a
  /// static or top-level function from plain arguments. The worker serves one call at a time.
  Future<T> run<T>(Object? Function(WorkerObjects objects) f) => _call<T>('run', f);

  /// [SeforimIndex.reload] on the worker.
  Future<void> reload() => _call('index', 'reload');

  /// [SeforimIndex.changed] on the worker.
  Future<bool> changed() => _call('index', 'changed');

  /// [SeforimIndex.reloadIfChanged] on the worker: call it before a search
  /// (throttled) to follow another process's updates.
  Future<bool> reloadIfChanged() => _call('index', 'reloadIfChanged');

  /// [SeforimIndex.releaseMemory] on the worker (issue #40).
  Future<void> releaseMemory() => _call('index', 'releaseMemory');

  /// [SeforimIndex.numLines] on the worker.
  Future<int> numLines() => _call('index', 'numLines');

  /// [SeforimIndex.info] on the worker (positions, keep marks, payload).
  Future<IndexInfo> info() => _call('index', 'info');

  /// [SeforimIndex.startBackgroundMerge] on the worker.
  Future<bool> startBackgroundMerge([List<int>? bookOrder]) => _call('index', 'startBackgroundMerge', bookOrder);

  /// [SeforimIndex.recordBackgroundMerge] on the worker.
  Future<void> recordBackgroundMerge(List<int>? bookOrder) => _call('index', 'recordBackgroundMerge', bookOrder);

  /// [SeforimIndex.waitBackgroundMerge] on the worker (the worker is busy
  /// until the merge ends).
  Future<void> waitBackgroundMerge() => _call('index', 'waitBackgroundMerge');

  /// [SeforimIndex.stopBackgroundMerge] on the worker.
  Future<void> stopBackgroundMerge() => _call('index', 'stopBackgroundMerge');

  /// True while the background merge runs ([SeforimIndex.backgroundMergeRunning]).
  Future<bool> backgroundMergeRunning() => _call('index', 'backgroundMergeRunning');

  /// [search] with slots built by the caller ([SearchRequest]).
  Future<AsyncSearchSession> searchRequest(SearchRequest request, {SearchCancelToken? cancel}) =>
      _open(request.toJson(), request.contextWords, cancel);

  Future<AsyncSearchSession> _open(Map<String, Object?> json, int contextWords, SearchCancelToken? cancel) async {
    final (id, hitCount) = await _call<(int, int)>('search', jsonEncode(json), contextWords, cancel?.address);
    return AsyncSearchSession._(this, id, hitCount, contextWords, cancel);
  }

  /// [SeforimIndex.count] on the worker: the totals of [options] without
  /// its hits. [cancel] stops it ([SearchCancelledException]). It repeats a
  /// search's work (see [SeforimIndex.count]): take the totals from the
  /// search you run instead.
  Future<SearchCount> count(SearchOptions options, {SearchCancelToken? cancel}) async {
    final r = await _call<SearchCount>('count', jsonEncode(options.toJson()), cancel?.address);
    // the token (and its native handle) stays reachable until the worker answered
    _reachable(cancel);
    return r;
  }

  /// [SeforimIndex.firstValues] on the worker.
  Future<List<int>> firstValues(String field, List<int> lineIds) => _call('index', 'firstValues', (field, lineIds));

  /// [SeforimIndex.searchStreaming] on the worker: completes as soon as the
  /// first hits are decided (issue #21); take the rest in with
  /// [AsyncSearchSession.pull].
  Future<AsyncSearchSession> searchStreaming(SearchOptions options, {SearchCancelToken? cancel}) async {
    final (id, hitCount, complete) = await _call<(int, int, bool)>(
        'searchStreaming', jsonEncode(options.toJson()), options.contextWords, cancel?.address);
    return AsyncSearchSession._(this, id, hitCount, options.contextWords, cancel).._complete = complete;
  }

  /// Runs a search and streams every hit in pages of [pageSize], pulled one
  /// page at a time (a paused listener pauses the worker's paging). The
  /// session is freed on the worker when the stream ends: after the last
  /// page, on an error, or when the listener cancels (which also cancels
  /// the search's token when [cancel] is null). Errors arrive as the
  /// engine's typed exceptions ([SearchCancelledException],
  /// [StaleResumeException], [SeforimEngineException]).
  Stream<HitBatch> searchStream(SearchOptions options, {SearchCancelToken? cancel, int pageSize = 4096}) {
    if (pageSize <= 0) throw RangeError.range(pageSize, 1, null, 'pageSize');
    final requestId = _nextId++;
    final token = cancel ?? SearchCancelToken();
    AsyncSearchSession? session;
    var stopped = false;
    Completer<void>? resumed;
    void wake() {
      final r = resumed;
      resumed = null;
      if (r != null && !r.isCompleted) r.complete();
    }

    late final StreamController<HitBatch> out;

    Future<void> finish() async {
      final s = session;
      session = null;
      if (s != null) await s.close();
    }

    Future<void> run() async {
      try {
        // on an index with positions the search streams (issue #21): the
        // first page comes as soon as it is decided
        final s = session = await searchStreaming(options, cancel: token);
        var offset = 0;
        var sentLast = false;
        while (true) {
          if (stopped) break;
          if (out.isPaused) {
            resumed = Completer<void>();
            await resumed!.future;
          }
          if (stopped) break;
          if (offset + pageSize > s.hitCount && !s.isComplete) await s.pull(offset + pageSize);
          if (stopped) break;
          if (offset >= s.hitCount) {
            // complete with every page sent: the last batch says so (empty
            // when the last page was sent before the stream completed)
            if (!sentLast) out.add(HitBatch(requestId, offset, s.hitCount, const []));
            break;
          }
          final page = await s.hits(offset, pageSize);
          if (stopped) break;
          offset += page.length;
          final batch = HitBatch(requestId, offset - page.length, s.hitCount, page, s.isComplete);
          sentLast = batch.isLast;
          out.add(batch);
          if (page.isEmpty) break;
        }
      } catch (e, st) {
        if (!stopped) out.addError(e, st);
      } finally {
        // a listener that took its batches and closed the worker: the session
        // is gone with it (nothing to close, no error for anyone)
        try {
          await finish();
        } catch (e, st) {
          if (!stopped) out.addError(e, st);
        }
        if (!stopped) await out.close();
      }
    }

    out = StreamController<HitBatch>(
      onListen: run,
      onResume: wake,
      onCancel: () async {
        stopped = true;
        wake();
        if (cancel == null) token.cancel();
        await finish();
      },
    );
    return out.stream;
  }

  Future<void>? _closing;

  /// Stops the worker: frees its sessions and its index, then the isolate.
  /// The index is closed with [SeforimIndex.closeAndWait] on the worker's
  /// isolate, so once this completes no file in the index folder changes
  /// (delete or replace the folder only after it). Idempotent; calls still
  /// in flight fail with [StateError].
  Future<void> close() => _closing ??= _close();

  Future<void> _close() async {
    if (_closed) return;
    try {
      await _call<void>('dispose');
    } finally {
      _isolate.kill(priority: Isolate.beforeNextEvent);
      _failAll(StateError('SearchWorker is closed'));
    }
  }
}

/// A [SearchSession] living on a [SearchWorker]: the same calls, each a
/// Future served by the worker. [close] frees the native session there.
final class AsyncSearchSession {
  AsyncSearchSession._(this._worker, this._id, this.hitCount, this.contextWords, this._cancel);

  final SearchWorker _worker;
  final int _id;
  // Keeps the cancel token alive as long as the session.
  // ignore: unused_field
  final SearchCancelToken? _cancel;
  var _closed = false;

  /// [SearchSession.hitCount] (taken in so far: see [pull]).
  int hitCount;

  var _complete = true;

  /// [SearchSession.isComplete].
  bool get isComplete => _complete;

  /// Words of context per side this search locates with.
  final int contextWords;

  /// [SearchSession.pull] on the worker; updates [hitCount] and [isComplete].
  Future<bool> pull(int minHits, {int timeoutMs = -1}) async {
    if (_complete) return true;
    final (complete, count) = await _call<(bool, int)>('pull', minHits, timeoutMs);
    hitCount = count;
    _complete = complete;
    return complete;
  }

  Future<T> _call<T>(String op, [Object? a, Object? b]) {
    if (_closed) return Future.error(StateError('SearchSession is closed'));
    return _worker._call<T>(op, _id, a, b);
  }

  /// [SearchSession.hits].
  Future<List<PlacedHit>> hits(int offset, int count) => _call('hits', offset, count);

  /// [SearchSession.locateBatch].
  Future<List<Snippet?>> locateBatch(List<String> texts) => _call('locateBatch', texts);

  /// [SearchSession.locateLines].
  Future<List<Snippet?>> locateLines(List<HitLines> hits) => _call('locateLines', hits);

  /// [SearchSession.locatePairs].
  Future<List<Snippet?>> locatePairs(List<String> texts, List<String?> nextTexts) =>
      _call('locatePairs', texts, nextTexts);

  /// [SearchSession.wordWindows].
  Future<List<WordWindow>> wordWindows(int offset, int count) => _call('wordWindows', offset, count);

  /// [SearchSession.windowWords].
  Future<List<(WordWindow, List<int>)>> windowWords(int offset, int count) => _call('windowWords', offset, count);

  /// [SearchSession.saveMatcher] ([Highlighter.open] then needs no worker).
  Future<Uint8List> saveMatcher() => _call('saveMatcher');

  /// [SearchSession.windowTerms].
  Future<List<List<int>?>> windowTerms(List<int> lineIds) => _call('windowTerms', lineIds, null);

  /// [SearchSession.finishWindows].
  Future<List<Snippet?>> finishWindows(List<WordWindow> windows, List<String> texts, [List<String?>? nextTexts]) =>
      _call('finishWindows', windows, (texts, nextTexts));

  /// [SearchSession.countNeedsText].
  Future<bool> get countNeedsText => _call('countNeedsText');

  /// [SearchSession.countBatch]; updates [hitCount] and [isComplete] (a
  /// count can end a line regex at its cap).
  Future<int> countBatch(List<String> texts) async => _counted(await _call('countBatch', texts));

  /// [SearchSession.countBatchPassing]; updates [hitCount] and [isComplete].
  Future<(int, List<bool>)> countBatchPassing(List<String> texts) async {
    final (passed, flags, count, complete) =
        await _call<(int, List<bool>, int, bool)>('countBatchPassing', texts);
    _counted((passed, count, complete));
    return (passed, flags);
  }

  /// [SearchSession.countBatchPassingBytes]; updates [hitCount] and [isComplete].
  Future<(int, List<bool>)> countBatchPassingBytes(List<Uint8List> texts) async {
    final (passed, flags, count, complete) =
        await _call<(int, List<bool>, int, bool)>('countBatchPassingBytes', texts);
    _counted((passed, count, complete));
    return (passed, flags);
  }

  /// [SearchSession.countBatchPairs]; updates [hitCount] and [isComplete].
  Future<int> countBatchPairs(List<String> texts, List<String?> nextTexts) async =>
      _counted(await _call('countBatchPairs', texts, nextTexts));

  int _counted((int, int, bool) r) {
    final (passed, count, complete) = r;
    hitCount = count;
    _complete = complete;
    return passed;
  }

  /// [SearchSession.counts].
  Future<HitCounts> counts() => _call('counts');


  /// [SearchSession.info].
  Future<SearchInfo> info() => _call('info');

  /// [SearchSession.takeNewTerms].
  Future<List<String>> takeNewTerms() => _call('takeNewTerms');

  /// [SearchSession.groupTerms].
  Future<List<List<String>>> groupTerms() => _call('groupTerms');

  /// Sets [SearchSession.matchMode].
  Future<void> setMatchMode(SnippetMatchMode mode) => _call('matchMode', mode.index);

  /// Frees the native session on the worker. Idempotent.
  Future<void> close() {
    if (_closed || _worker._closed) {
      _closed = true;
      return Future.value();
    }
    _closed = true;
    return _worker._call<void>('close', _id);
  }
}

/// An [IndexWriter] living on a [SearchWorker] (issue #38): the same calls,
/// each a Future served by the worker. [mergeAndClose], [resortAndClose]
/// and [close] end it (terminal: a closed writer never reopens).
final class AsyncIndexWriter {
  AsyncIndexWriter._(this._worker, this._id);

  final SearchWorker _worker;
  final int _id;
  var _closed = false;

  Future<T> _call<T>(String op, [Object? a, Object? b]) {
    if (_closed) return Future.error(StateError('IndexWriter is closed'));
    return _worker._call<T>('writer', _id, op, (a, b));
  }

  Future<T> _end<T>(String op, [Object? a, Object? b]) {
    final f = _call<T>(op, a, b);
    _closed = true;
    return f;
  }

  /// [IndexWriter.memoryBudgetPerThread].
  Future<int> memoryBudgetPerThread() => _call('memoryBudget');

  /// [IndexWriter.add].
  Future<void> add(LineDocument line) => _call('addAll', [line]);

  /// [IndexWriter.addAll]: one message and one native call for the batch.
  Future<void> addAll(List<LineDocument> lines) => _call('addAll', lines);

  /// [IndexWriter.delete].
  Future<void> delete(int lineId) => _call('delete', lineId);

  /// [IndexWriter.addLinesWithValues].
  Future<int> addLinesWithValues(List<LineDocument> lines) => _call('addLinesWithValues', lines);

  /// [IndexWriter.deleteBook].
  Future<void> deleteBook(int bookId) => _call('deleteBook', bookId);

  /// [IndexWriter.commit]; the worker's index (and its searches) see it after.
  Future<void> commit([String? payload]) => _call('commit', payload);

  /// [IndexWriter.rollback].
  Future<void> rollback() => _call('rollback');

  /// [IndexWriter.mergeAndClose] (terminal; merges drained before it returns).
  /// [cancel] stops it from the calling isolate.
  Future<void> mergeAndClose({SearchCancelToken? cancel}) async {
    // a Finalizable local of this async function: alive until it ends
    final SearchCancelToken? c = cancel;
    await _end<void>('mergeAndClose', c?.address ?? 0);
  }

  /// [IndexWriter.resortAndClose] (terminal). [cancel] stops it from the
  /// calling isolate; read [progress] here while it runs.
  Future<int> resortAndClose(List<int> bookOrder, {SearchCancelToken? cancel, ResortProgressCell? progress}) async {
    // both objects are Finalizable locals of this async function: kept
    // alive until it ends, so their native addresses stay valid
    final SearchCancelToken? c = cancel;
    final ResortProgressCell? p = progress;
    return await _end<int>('resortAndClose', bookOrder, (c?.address ?? 0, p?.address ?? 0));
  }

  /// [IndexWriter.close]: discards anything uncommitted. Idempotent.
  Future<void> close() {
    if (_closed) return Future.value();
    return _end('close');
  }
}

/// What a [SearchWorker.run] function reads on the worker isolate: its index and the objects
/// opened there by id ([put] / [get] / [remove]). Objects with a `close()` are closed when the
/// worker closes.
final class WorkerObjects {
  WorkerObjects._(this.index, this._objects, this._nextId);

  /// The worker's index.
  final SeforimIndex index;
  final Map<int, Object> _objects;
  final int Function() _nextId;

  /// Keeps [object] on the worker; returns its id.
  int put(Object object) {
    final id = _nextId();
    _objects[id] = object;
    return id;
  }

  /// The object of [id] (a [StateError] once removed).
  T get<T>(int id) => _objects[id] as T? ?? (throw StateError('the worker object $id is closed'));

  /// Removes the object of [id] and returns it (null when gone).
  Object? remove(int id) => _objects.remove(id);
}

void _closeObject(Object o) {
  try {
    (o as dynamic).close();
  } on NoSuchMethodError {
    // nothing to close
  }
}

// -- worker isolate --

/// The caller's token by its address (0: none), the caller's isolate keeping it alive.
SearchCancelToken? _tokenAt(int address) => address == 0 ? null : SearchCancelToken.at(address);

void _workerMain((SendPort, String, String?, bool, bool) args) {
  final (reply, directory, nativePath, noMerge, warm) = args;
  final SeforimIndex index;
  try {
    SeforimNative.load(nativePath);
    index = SeforimIndex.open(directory, noMerge: noMerge, warm: warm);
  } catch (e, st) {
    reply.send((e, st.toString()));
    return;
  }
  final control = ReceivePort();
  reply.send(control.sendPort);
  final sessions = <int, SearchSession>{};
  var nextSession = 1;
  final writers = <int, IndexWriter>{};
  final shared = <int, SeforimIndex>{};
  SeforimIndex sharedOf(Object? id) => shared[id as int] ?? (throw StateError('shareable index is closed'));
  final objects = <int, Object>{};
  final workerObjects = WorkerObjects._(index, objects, () => nextSession++);

  control.listen((m) {
    final (id, op, a, b, c) = m as (int, String, Object?, Object?, Object?);
    try {
      Object? value;
      SearchSession s() => sessions[a as int] ?? (throw StateError('SearchSession is closed'));
      switch (op) {
        case 'search':
          final n = SeforimNative.instance;
          final h = using((al) {
            final (j, jl) = utf8Native(a as String, al);
            return n.checkPtr(c == null
                ? n.search(index.handle, j, jl)
                : n.searchCancellable(index.handle, j, jl, Pointer.fromAddress(c as int)));
          });
          // the native session holds its own reference to the token
          final session = SearchSession.internal(index, h, b as int);
          final sid = nextSession++;
          sessions[sid] = session;
          value = (sid, session.hitCount);
        case 'count':
          final n = SeforimNative.instance;
          final json = using((al) {
            final (j, jl) = utf8Native(a as String, al);
            return n.takeString(n.searchCount(index.handle, j, jl, b == null ? nullptr : Pointer.fromAddress(b as int)));
          });
          value = SearchCount.fromJson(jsonDecode(json) as Map<String, dynamic>);
        case 'searchStreaming':
          final n = SeforimNative.instance;
          final h = using((al) {
            final (j, jl) = utf8Native(a as String, al);
            return n.checkPtr(n.searchStream(index.handle, j, jl, c == null ? nullptr : Pointer.fromAddress(c as int)));
          });
          final session = SearchSession.internal(index, h, b as int, null, true);
          final sid = nextSession++;
          sessions[sid] = session;
          value = (sid, session.hitCount, session.isComplete);
        case 'pull':
          final session = s();
          value = (session.pull(b as int, timeoutMs: c as int), session.hitCount);
        case 'hits':
          value = s().hits(b as int, c as int);
        case 'locateBatch':
          value = s().locateBatch((b as List).cast<String>());
        case 'locateLines':
          value = s().locateLines((b as List).cast<HitLines>());
        case 'locatePairs':
          value = s().locatePairs((b as List).cast<String>(), (c as List).cast<String?>());
        case 'wordWindows':
          value = s().wordWindows(b as int, c as int);
        case 'windowWords':
          value = s().windowWords(b as int, c as int);
        case 'saveMatcher':
          value = s().saveMatcher();
        case 'windowTerms':
          value = s().windowTerms((b as List).cast<int>());
        case 'finishWindows':
          final (texts, next) = c as (List<String>, List<String?>?);
          value = s().finishWindows((b as List).cast<WordWindow>(), texts, next);
        case 'countNeedsText':
          value = s().countNeedsText;
        case 'countBatch':
          final session = s();
          value = (session.countBatch((b as List).cast<String>()), session.hitCount, session.isComplete);
        case 'countBatchPassing':
          final session = s();
          final (passed, flags) = session.countBatchPassing((b as List).cast<String>());
          value = (passed, flags, session.hitCount, session.isComplete);
        case 'countBatchPassingBytes':
          final session = s();
          final (passed, flags) = session.countBatchPassingBytes((b as List).cast<Uint8List>());
          value = (passed, flags, session.hitCount, session.isComplete);
        case 'countBatchPairs':
          final session = s();
          value = (session.countBatchPairs((b as List).cast<String>(), (c as List).cast<String?>()), session.hitCount,
              session.isComplete);
        case 'counts':
          value = s().counts();
        case 'info':
          value = s().info();
        case 'takeNewTerms':
          value = s().takeNewTerms();
        case 'groupTerms':
          value = s().groupTerms();
        case 'matchMode':
          s().matchMode = SnippetMatchMode.values[b as int];
        case 'openWriter':
          final wid = nextSession++;
          writers[wid] = index.openWriter(heapBytes: a as int, threads: b as int, lowPriority: c as bool);
          value = wid;
        case 'openSharedWriter':
          final (heap, threads) = b as (int, int);
          final w = sharedOf(a).openWriter(heapBytes: heap, threads: threads, lowPriority: c as bool);
          final wid = nextSession++;
          writers[wid] = w;
          value = wid;
        case 'shared':
          switch (a as String) {
            case 'open':
              final (dir, create, options, rules) = b as (String, bool, IndexOptions, IndexRules?);
              final x = create ? SeforimIndex.createShared(dir, options) : SeforimIndex.openShared(dir);
              try {
                if (rules != null) x.setRules(rules);
              } catch (_) {
                x.close();
                rethrow;
              }
              final xid = nextSession++;
              shared[xid] = x;
              value = xid;
            case 'attach':
              index.attachPeers([for (final x in (b as List).cast<int>()) sharedOf(x)]);
            case 'close':
              // the worker's own isolate: the waiting close (the folder may be
              // deleted or replaced right after)
              shared.remove(b as int)?.closeAndWait();
            case 'info':
              value = sharedOf(b).info();
            case 'reload':
              sharedOf(b).reload();
            case 'reloadIfChanged':
              value = sharedOf(b).reloadIfChanged();
            case 'buildFmSidecar':
              final (xid, cancel) = b as (int, int);
              value = sharedOf(xid).buildFmSidecar(cancel: _tokenAt(cancel));
            case 'storedTexts':
              final (xid, field, ids) = b as (int, String, List<int>);
              value = sharedOf(xid).storedTexts(field, ids);
            default:
              throw StateError('unknown shared op $a');
          }
        case 'writer':
          final wid = a as int;
          final w = writers[wid] ?? (throw StateError('IndexWriter is closed'));
          final (x, y) = c as (Object?, Object?);
          switch (b as String) {
            case 'memoryBudget':
              value = w.memoryBudgetPerThread;
            case 'addAll':
              w.addAll((x as List).cast<LineDocument>());
            case 'delete':
              w.delete(x as int);
            case 'addLinesWithValues':
              value = w.addLinesWithValues((x as List).cast<LineDocument>());
            case 'deleteBook':
              w.deleteBook(x as int);
            case 'commit':
              w.commit(x as String?);
            case 'rollback':
              w.rollback();
            case 'mergeAndClose':
              writers.remove(wid);
              w.mergeAndClose(cancel: _tokenAt(x as int));
            case 'resortAndClose':
              writers.remove(wid);
              final (cancel, progress) = y as (int, int);
              value = writerResortAndCloseAt(w, (x as List).cast<int>(), cancel, progress);
            case 'close':
              writers.remove(wid);
              w.close();
            default:
              throw StateError('unknown writer op $b');
          }
        case 'index':
          switch (a as String) {
            case 'buildFmSidecar':
              value = index.buildFmSidecar(cancel: _tokenAt(b as int));
            case 'reload':
              index.reload();
            case 'changed':
              value = index.changed;
            case 'reloadIfChanged':
              value = index.reloadIfChanged();
            case 'releaseMemory':
              index.releaseMemory();
            case 'numLines':
              value = index.numLines;
            case 'info':
              value = index.info();
            case 'startBackgroundMerge':
              value = index.startBackgroundMerge((b as List?)?.cast<int>());
            case 'recordBackgroundMerge':
              index.recordBackgroundMerge((b as List?)?.cast<int>());
            case 'waitBackgroundMerge':
              index.waitBackgroundMerge();
            case 'stopBackgroundMerge':
              index.stopBackgroundMerge();
            case 'backgroundMergeRunning':
              value = index.backgroundMergeRunning;
            case 'firstValues':
              final (field, ids) = b as (String, List<int>);
              value = index.firstValues(field, ids);
            default:
              throw StateError('unknown index op $a');
          }
        case 'run':
          value = (a as Object? Function(WorkerObjects))(workerObjects);
        case 'close':
          sessions.remove(a as int)?.close();
        case 'dispose':
          // combined sessions before the semantic engines they page on
          for (final o in objects.values.toList().reversed) {
            _closeObject(o);
          }
          objects.clear();
          for (final w in writers.values) {
            w.close();
          }
          writers.clear();
          for (final s in sessions.values) {
            s.close();
          }
          sessions.clear();
          // the worker's own isolate: the waiting closes (the folders may be
          // deleted or replaced right after)
          index.closeAndWait();
          for (final x in shared.values) {
            x.closeAndWait();
          }
          shared.clear();
          control.close();
        default:
          throw StateError('unknown worker op $op');
      }
      reply.send((id, true, value, null));
    } catch (e, st) {
      // engine exceptions and Dart errors cross as they are; anything else
      // (not sendable for sure) as its text
      Object err = e;
      if (e is! SeforimEngineException && e is! Error) {
        err = SeforimEngineException(e.toString());
      }
      reply.send((id, false, err, st.toString()));
    }
  });
}

/// Keeps [o] reachable up to the call.
@pragma('vm:never-inline')
void _reachable(Object? o) {}

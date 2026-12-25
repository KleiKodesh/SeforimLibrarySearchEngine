import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

import 'models.dart';
import 'native.dart';
import 'scope_keys.dart';
import 'session.dart';

/// Runs [body] with the CALLING OS thread in the OS background mode (low CPU,
/// and where the OS supports it disk and memory priority), set natively by
/// the engine: for code that feeds an [IndexWriter] in the background (the
/// full build, [buildIndexFromDb], runs at normal priority).
/// [body] must be synchronous (an `await` may resume on another thread).
/// Nesting-safe; commits and the FM sidecar build leave the mode for their
/// duration by themselves.
T runInBackgroundPriority<T>(T Function() body) {
  final n = SeforimNative.instance;
  n.threadBackgroundBegin();
  try {
    return body();
  } finally {
    n.threadBackgroundEnd();
  }
}

/// Cancels a search (Otzaria's cancellation token), or a merge, a re-sort or a
/// sidecar build. One token per search or build;
/// it cannot be reset. [cancel] returns at once; the search notices at its
/// next check. From another isolate, pass [address] and call
/// [SearchCancelToken.cancelAt].
final class SearchCancelToken implements Finalizable {
  SearchCancelToken() : handle = SeforimNative.instance.cancelTokenNew() {
    SeforimNative.instance.cancelTokenFinalizer.attach(this, handle);
  }

  /// The token of another isolate by its [address]: that isolate keeps its
  /// object alive while this one is used.
  SearchCancelToken.at(int address) : handle = Pointer.fromAddress(address);

  /// The native token (kept alive by this object and by the sessions using it).
  final Pointer<Void> handle;

  /// The native address, for [cancelAt] on another isolate while this
  /// object is alive.
  int get address => handle.address;

  /// Asks the search holding this token to stop.
  void cancel() {
    _cancelled = true;
    if (!_whenCancelled.isCompleted) _whenCancelled.complete();
    SeforimNative.instance.cancelTokenCancel(handle);
  }

  bool _cancelled = false;

  /// Whether [cancel] was called on this object (a [cancelAt] from another
  /// isolate is not seen here): a host loop between engine calls checks it.
  bool get isCancelled => _cancelled;

  /// Completes when [cancel] is called on this object (a [cancelAt] from
  /// another isolate is not seen here).
  Future<void> get whenCancelled => _whenCancelled.future;
  final _whenCancelled = Completer<void>();

  /// Cancels the token at [address] (from [SearchCancelToken.address]).
  static void cancelAt(int address) => SeforimNative.instance.cancelTokenCancel(Pointer.fromAddress(address));
}

/// What a re-sort ([IndexWriter.resortAndClose]) is doing.
enum ResortStage { notStarted, plan, postings, store, fastFields, publish, fmSidecar, done }

/// A re-sort progress report: [done] of [total] in [stage] (terms while
/// writing postings, an upper bound; lines when done).
final class ResortProgress {
  const ResortProgress(this.stage, this.done, this.total);
  final ResortStage stage;
  final int done;
  final int total;
}

/// Shared progress of a re-sort, readable from any isolate while it runs.
final class ResortProgressCell implements Finalizable {
  ResortProgressCell() : handle = SeforimNative.instance.resortProgressNew() {
    SeforimNative.instance.resortProgressFinalizer.attach(this, handle);
  }

  /// The native object (kept alive by this object).
  final Pointer<Void> handle;

  /// The native address, for [readAt] on another isolate while this object
  /// is alive.
  int get address => handle.address;

  /// The current progress.
  ResortProgress read() => readAt(address);

  /// Reads the cell at [address] (from [ResortProgressCell.address]).
  static ResortProgress readAt(int address) => using((a) {
        final stage = a<Uint32>();
        final done = a<Uint64>();
        final total = a<Uint64>();
        SeforimNative.instance.resortProgressGet(Pointer.fromAddress(address), stage, done, total);
        final s = stage.value < ResortStage.values.length ? ResortStage.values[stage.value] : ResortStage.notStarted;
        return ResortProgress(s, done.value, total.value);
      });
}

/// A line index on disk. Searches may run concurrently on separate isolates
/// only through separate [SeforimIndex.open] calls; one writer at a time.
///
/// Native memory is released by [close], or by a finalizer if the object is
/// garbage-collected first. Never both: [close] detaches the finalizer.
final class SeforimIndex implements Finalizable {
  SeforimIndex._(this._handle) : _shared = nullptr {
    _n.indexCloseFinalizer.attach(this, _handle, detach: this);
  }

  SeforimIndex._ofShared(Pointer<Void> shared)
      : _shared = shared,
        _handle = _n.sharedIndexHandle(shared) {
    _n.sharedIndexCloseFinalizer.attach(this, shared, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  Pointer<Void> _handle;

  /// A shareable index's own handle (nullptr otherwise).
  Pointer<Void> _shared;

  /// True for a shareable index ([createShared] / [openShared]): one that can
  /// be attached to other indexes as a peer ([attachPeers]).
  bool get isShared => _shared != nullptr;

  /// Creates a fresh SHAREABLE index in [directory], WIPING it: an index other
  /// indexes can search with them as one ([attachPeers]). Otherwise as [create].
  static SeforimIndex createShared(String directory, [IndexOptions options = const IndexOptions()]) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      final (o, ol) = utf8Native(jsonEncode(options.toJson()), a);
      return SeforimIndex._ofShared(_n.checkPtr(_n.sharedIndexCreate(d, dl, o, ol)));
    });
  }

  /// Opens an existing index as a SHAREABLE one ([createShared]).
  /// [noMerge] and [warm] as in [open].
  static SeforimIndex openShared(String directory, {bool noMerge = false, bool warm = false}) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      if (noMerge) {
        return SeforimIndex._ofShared(_n.checkPtr(_n.sharedIndexOpenEx(d, dl, _openNoMerge | (warm ? _openWarm : 0))));
      }
      return SeforimIndex._ofShared(_n.checkPtr(_n.sharedIndexOpen(d, dl)));
    });
  }

  /// Attaches [peers] (shareable indexes, [createShared]) to this index,
  /// replacing the earlier set (empty detaches): a search with
  /// [SearchSources.all] (the default) reads this index and its peers as ONE
  /// index (one expansion cap, global counts and statistics), this index's
  /// hits first; [SearchSources.own] and [SearchSources.peers] read one side.
  /// The peers must have this index's schema and allow it ([IndexRules.peer]);
  /// they stay open while attached, even after [close] on their objects.
  void attachPeers(List<SeforimIndex> peers) {
    for (final p in peers) {
      if (!p.isShared) throw ArgumentError('not a shareable index (createShared / openShared)');
      p.handle; // throws when closed
    }
    using((a) {
      final arr = a<Pointer<Void>>(peers.isEmpty ? 1 : peers.length);
      for (var i = 0; i < peers.length; i++) {
        arr[i] = peers[i]._shared;
      }
      _n.checkStatus(_n.indexAttachPeers(handle, arr, peers.length));
    });
  }

  /// Sets this index's write rules (fields left null keep their value).
  void setRules(IndexRules rules) {
    using((a) {
      final (j, jl) = utf8Native(jsonEncode(rules.toJson()), a);
      _n.checkStatus(_n.indexSetRules(handle, j, jl));
    });
  }

  /// The stored text of the column [field] ([IndexField.stored]) of each line
  /// of this index; null for a line without one or not in this index.
  List<String?> storedTexts(String field, List<int> lineIds) {
    final json = using((a) {
      final (f, fl) = utf8Native(field, a);
      final p = a<Uint64>(lineIds.isEmpty ? 1 : lineIds.length);
      p.asTypedList(lineIds.length).setAll(0, lineIds);
      return _n.takeString(_n.indexStoredTexts(handle, f, fl, p, lineIds.length));
    });
    return [for (final o in jsonDecode(json) as List) o as String?];
  }

  /// Each key's first value of the u64 column [field] (e.g. a section or
  /// identical-text key per hit, for grouping), aligned with [lineIds]: 0
  /// when the line is not in the index, has no value, or the schema has no
  /// such column. The attached peers are read too, as searches see them.
  List<int> firstValues(String field, List<int> lineIds) {
    return using((a) {
      final n = lineIds.length;
      final (f, fl) = utf8Native(field, a);
      final keys = a<Uint64>(n == 0 ? 1 : n);
      keys.asTypedList(n).setAll(0, lineIds);
      final out = a<Uint64>(n == 0 ? 1 : n);
      _n.checkStatus(_n.indexFirstValues(handle, f, fl, keys, n, out));
      return List<int>.of(out.asTypedList(n));
    });
  }

  /// Whether [close] has run.
  bool get isClosed => _handle == nullptr;

  Pointer<Void> get handle {
    if (_handle == nullptr) throw StateError('SeforimIndex is closed');
    return _handle;
  }

  /// The native library's version.
  static String get nativeVersion => _n.nativeVersion;

  /// The native library's build information (see [SeforimNative.nativeBuildInfo]).
  static Map<String, Object?> get nativeBuildInfo => _n.nativeBuildInfo;

  /// Otzaria's query sanitizer step: every paired reading `(X) [Y]` becomes
  /// ` Y `, as the engine's query parser does. A host that numbers the
  /// query's words itself (per-word options, per-pair spacing) runs it first.
  static String reducePairedReadings(String query) {
    return using((a) {
      final (q, ql) = utf8Native(query, a);
      final n = a<Size>();
      final r = _n.reducePairedReadings(q, ql, n);
      return _n.takeBytes(r, n.value);
    });
  }

  /// Creates a fresh index in [directory], WIPING it.
  static SeforimIndex create(String directory, [IndexOptions options = const IndexOptions()]) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      final (o, ol) = utf8Native(jsonEncode(options.toJson()), a);
      return SeforimIndex._(_n.checkPtr(_n.indexCreate(d, dl, o, ol)));
    });
  }

  /// Opens an existing index.
  ///
  /// [noMerge] (C ABI 83, `SE_OPEN_NO_MERGE`): the host decides every merge.
  /// No unfinished background merge restarts at the open (its record stays
  /// for [startBackgroundMerge]), this handle's writers never merge segments
  /// on their own (only [IndexWriter.mergeAndClose], [startBackgroundMerge]
  /// and a full build's own merges do), and no page warmer runs after opens
  /// and reloads unless [warm] (C ABI 94, `SE_OPEN_WARM`: a search handle
  /// that leaves merges to the host yet keeps its first searches warm).
  /// Default off (the engine merges and warms as before).
  static SeforimIndex open(String directory, {bool noMerge = false, bool warm = false}) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      if (noMerge) return SeforimIndex._(_n.checkPtr(_n.indexOpenEx(d, dl, _openNoMerge | (warm ? _openWarm : 0))));
      return SeforimIndex._(_n.checkPtr(_n.indexOpen(d, dl)));
    });
  }

  /// `SE_OPEN_NO_MERGE` (engine/src/ffi.rs).
  static const int _openNoMerge = 2;

  /// `SE_OPEN_WARM` (engine/src/ffi.rs).
  static const int _openWarm = 4;

  /// The engine's index format number (C ABI 83, `se_index_format`): the
  /// version of what it writes into an index (the tokenizer's terms, the
  /// columns). A host that keeps a built index stores the value it was built
  /// with and rebuilds when this differs (`indexSchemaVersion`, in
  /// index_format.dart, is `tantivy<this number>`).
  static int get engineIndexFormat => _n.indexFormat();

  /// Limits the search's worker threads to [threads] (0 = one per core, the
  /// default; more than the cores = the cores), e.g. on a phone. Process-wide
  /// (C ABI 83, `se_set_search_threads`). Call it before the first search:
  /// the threads start then, and a later different count throws.
  static void setSearchThreads(int threads) {
    if (threads < 0) throw ArgumentError.value(threads, 'threads', 'must be 0 or more');
    if (_n.setSearchThreads(threads) != 0) throw _n.error();
  }

  /// Opens an existing index READ-ONLY (C ABI 70), for a directory that
  /// belongs to another program: no writer (it throws), no background merge,
  /// no sidecar build, nothing written. Searches and reloads work.
  static SeforimIndex openReadOnly(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return SeforimIndex._(_n.checkPtr(_n.indexOpenEx(d, dl, 1)));
    });
  }

  /// [openShared] READ-ONLY (as [openReadOnly]).
  static SeforimIndex openSharedReadOnly(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return SeforimIndex._ofShared(_n.checkPtr(_n.sharedIndexOpenEx(d, dl, 1)));
    });
  }

  /// True when [directory] holds an index.
  static bool exists(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return _n.indexExists(d, dl) == 1;
    });
  }

  /// Line count, build options and the last committed payload.
  IndexInfo info() => IndexInfo.fromJson(jsonDecode(_n.takeString(_n.indexInfo(handle))) as Map<String, dynamic>);

  /// Builds the FM-index sidecar over the term dictionary (FtsLib's FM sidecar):
  /// leading-`*` wildcards and fuzzy words then run through it instead of
  /// walking the whole dictionary, with identical results. Needs a single
  /// segment: call after [IndexWriter.mergeAndClose]. Idempotent. Returns
  /// false (nothing built; searches use the walk) when the index has several
  /// segments or no terms. Throws (with the engine's reason) when the sidecar
  /// cannot be built: a failure is never silent. [cancel] stops it
  /// ([SearchCancelledException]): nothing is written, searches use the walk
  /// until the next call or the engine's automatic rebuild.
  bool buildFmSidecar({SearchCancelToken? cancel}) {
    final r = _n.indexBuildFmSidecar(handle, cancel?.handle ?? nullptr);
    if (r < 0) throw _n.error();
    return r == 1;
  }

  /// True when a sidecar matching the current single segment exists.
  bool get hasFmSidecar => _n.indexHasFmSidecar(handle) == 1;

  /// The engine's automatic FM sidecar rebuild (default on): a search that
  /// finds the sidecar of a one-segment index missing or unusable starts one
  /// background rebuild.
  set fmAutoRepair(bool on) {
    if (_n.indexSetFmAutoRepair(handle, on ? 1 : 0) < 0) throw _n.error();
  }

  /// True while the engine's background FM sidecar rebuild runs.
  bool get fmSidecarRebuilding => _n.indexFmSidecarRebuilding(handle) == 1;

  /// Why the FM sidecar file cannot be used (the reason behind the search
  /// notice [SearchInfo.fmSidecarUnusable]), `rebuilding: ...` while the
  /// engine's background rebuild runs, `FM sidecar rebuild failed: ...` after
  /// it failed, or null when it is usable or absent with nothing tried.
  /// Rebuild it with [buildFmSidecar].
  String? get fmSidecarProblem {
    final s = _n.takeString(_n.indexFmSidecarProblem(handle));
    return s.isEmpty ? null : s;
  }

  /// The scope key (same-section search) stored for the line [lineId], as
  /// searches see the index; null when the index holds no such line.
  int? scopeOf(int lineId) => _found((out) => _n.indexScopeOf(handle, lineId, out));

  /// The scope key of the line of the book [bookId] with the greatest
  /// catalog position below [position]; null when there is none.
  int? scopeBefore(int bookId, int position) =>
      _found((out) => _n.indexScopeBefore(handle, bookId, position, out));

  /// Number of lines in the index (a cheap count: no JSON, no payload), as of
  /// the last commit through this index's writers or the last [reload].
  int get numLines {
    final n = _n.indexNumLines(handle);
    if (n < 0) throw _n.error();
    return n;
  }

  /// Reloads the index's shared reader to the last commit on disk. Needed
  /// only when ANOTHER process (or another [SeforimIndex] on the same
  /// directory) wrote the index; this index's own writers reload it
  /// themselves. Running searches keep their snapshot.
  void reload() {
    if (_n.indexReload(handle) != 0) throw _n.error();
  }

  /// True when the last commit on disk is not this index's snapshot
  /// (another process or handle committed, merged or deleted since;
  /// attached peers included). Cheap; reloads nothing (C ABI 70).
  bool get changed {
    final r = _n.indexChanged(handle);
    if (r < 0) throw _n.error();
    return r == 1;
  }

  /// Reloads (this index and its peers) only when [changed]; true when it
  /// did. The way to follow another process's updates: call it before a
  /// search (throttled).
  bool reloadIfChanged() {
    final r = _n.indexReloadIfChanged(handle);
    if (r < 0) throw _n.error();
    return r == 1;
  }

  /// Drops the index's rebuildable caches without closing it (issue #40):
  /// the FM sidecar mapping, compiled user-regex words, the line-search
  /// cache and the reader's segment readers, each reopened lazily by the
  /// next search. Safe while searches run (they keep what they hold); open
  /// sessions stay valid. Call it when idle or under
  /// memory pressure.
  void releaseMemory() {
    if (_n.indexReleaseMemory(handle) != 0) throw _n.error();
  }

  /// Starts the background full merge after an update (issue #29): its own
  /// thread at background priority merges every segment into one and
  /// rebuilds the FM sidecar; searches go on and switch to the merged
  /// segment when it is published. [bookOrder] null = a plain merge
  /// (positions kept; nothing to do on one segment); not null = a REPACK in
  /// that book order (every position renumbered densely, the re-sort's
  /// rules), needed after an update that changed a book's line count or
  /// added / removed a book. The request is recorded beside the index and
  /// restarted by [SeforimIndex.open] when it did not finish. Opening a
  /// writer stops it first. Returns false when there is nothing to do.
  bool startBackgroundMerge([List<int>? bookOrder]) => _backgroundMerge(bookOrder, 0) == 1;

  /// Records a background merge WITHOUT starting it: a host about to write
  /// an update that needs a repack records it first, so a process that ends
  /// mid-update still repacks at the next open or [startBackgroundMerge].
  /// null keeps a recorded order.
  void recordBackgroundMerge(List<int>? bookOrder) => _backgroundMerge(bookOrder, 1);

  int _backgroundMerge(List<int>? bookOrder, int flags) {
    final int r;
    if (bookOrder == null) {
      r = _n.indexStartBackgroundMerge(handle, nullptr, 0, flags);
    } else {
      r = using((a) {
        final ids = a<Uint64>(bookOrder.isEmpty ? 1 : bookOrder.length);
        ids.asTypedList(bookOrder.length).setAll(0, bookOrder);
        return _n.indexStartBackgroundMerge(handle, ids, bookOrder.length, flags);
      });
    }
    if (r < 0) throw _n.error();
    return r;
  }

  int _backgroundMergeState() {
    final s = _n.indexBackgroundMergeState(handle);
    if (s < 0) throw _n.error();
    return s;
  }

  /// True while the background merge runs.
  bool get backgroundMergeRunning => _backgroundMergeState() & 1 != 0;

  /// True while a background merge is recorded and not finished (running,
  /// stopped, failed or interrupted).
  bool get backgroundMergePending => _backgroundMergeState() & 2 != 0;

  /// Waits for the background merge (blocking: run it on a worker isolate);
  /// throws its error when it failed.
  void waitBackgroundMerge() {
    if (_n.indexWaitBackgroundMerge(handle) != 0) throw _n.error();
  }

  /// Stops the background merge at its next check; its record stays, so the
  /// next open or start restarts it.
  void stopBackgroundMerge() {
    if (_n.indexStopBackgroundMerge(handle) != 0) throw _n.error();
  }

  /// Starts a writer. With no arguments (the default): the AUTO mode
  /// (issue #19), one indexing thread at normal priority and a memory
  /// budget that follows the machine (large while idle; the minimum under
  /// memory pressure or while the user is active, the workers flushing their
  /// segments to free the buffer).
  ///
  /// FIXED resources: [heapBytes] is the total indexing memory (≥15 MB per
  /// thread); 0 gives 50 MB per thread, so [threads] (0 = cores, at most 4)
  /// are always granted. With [lowPriority], the indexing threads and the
  /// background merges run in the OS background mode.
  IndexWriter openWriter({int heapBytes = 0, int threads = 0, bool lowPriority = false}) {
    if (heapBytes <= 0 && threads <= 0 && !lowPriority) {
      return IndexWriter._(this, _n.checkPtr(_n.writerOpenEx(handle, 0, 0, 2 /* SE_WRITER_AUTO */)));
    }
    if (threads <= 0) threads = Platform.numberOfProcessors.clamp(1, 4);
    if (heapBytes <= 0) heapBytes = threads * 50000000;
    return IndexWriter._(
        this, _n.checkPtr(_n.writerOpenEx(handle, heapBytes, threads, lowPriority ? 1 : 0)));
  }

  /// Runs a search (the public API): the query string is parsed by FtsLib's
  /// rules and each word becomes one walk with its options. Every matching
  /// line in the search's order (catalog by default), plus the snippet session.
  ///
  /// With [cancel], [SearchCancelToken.cancel] stops the search (checked
  /// before the walks, per segment and every 4096 collected docs) and every
  /// later `locateBatch` / `countBatch` of the session (per chunk of work):
  /// they throw [SearchCancelledException].
  SearchSession search(SearchOptions options, {SearchCancelToken? cancel}) =>
      _search(options.toJson(), options.contextWords, cancel);

  /// [search] that returns as soon as the first hits are decided (issue
  /// #21): on an index with positions the rest stream in, in the search's
  /// order; take them in with [SearchSession.pull] (or page through
  /// [SearchSession.allHits], which waits for each page). Every session call
  /// works on the hits taken in so far; the counts are exact once
  /// [SearchSession.isComplete]. [cancel] stops the stream. On an index
  /// without positions the session is complete at once.
  SearchSession searchStreaming(SearchOptions options, {SearchCancelToken? cancel}) {
    return using((a) {
      final (j, jl) = utf8Native(jsonEncode(options.toJson()), a);
      final h = _n.checkPtr(_n.searchStream(handle, j, jl, cancel?.handle ?? nullptr));
      return SearchSession.internal(this, h, options.contextWords, cancel, true);
    });
  }

  /// The totals of [options] (Otzaria's count / countByBook) without its
  /// hits: counted as the query yields its lines when nothing else decides
  /// them, else after the search ran to its end in catalog order. The order,
  /// scores and word windows asked for are ignored. [SearchCount.exact] false:
  /// the totals are every candidate (count through [search] then). [cancel]
  /// stops it ([SearchCancelledException]).
  ///
  /// A poor feature, kept for Otzaria's API only: counting is the same work
  /// as producing the hits, so a count beside a search runs the search twice.
  /// A host that runs the search takes its totals from it
  /// ([SearchSession.counts]: progressive as the hits stream in, exact once
  /// complete).
  SearchCount count(SearchOptions options, {SearchCancelToken? cancel}) {
    return using((a) {
      final (j, jl) = utf8Native(jsonEncode(options.toJson()), a);
      final s = _n.takeString(_n.searchCount(handle, j, jl, cancel?.handle ?? nullptr));
      return SearchCount.fromJson(jsonDecode(s) as Map<String, dynamic>);
    });
  }

  /// The low-level form: slots built by the caller ([SearchRequest]).
  SearchSession searchRequest(SearchRequest request) => _search(request.toJson(), request.contextWords);

  SearchSession _search(Map<String, Object?> json, int contextWords, [SearchCancelToken? cancel]) {
    return using((a) {
      final (j, jl) = utf8Native(jsonEncode(json), a);
      final h = _n.checkPtr(cancel == null
          ? _n.search(handle, j, jl)
          : _n.searchCancellable(handle, j, jl, cancel.handle));
      return SearchSession.internal(this, h, contextWords, cancel);
    });
  }

  /// Frees the index. Close writers and sessions first. Never blocks: the
  /// index's background threads (FM sidecar repair, background merge, page
  /// warmer, search streams) are cancelled and end on their own, so a
  /// sidecar repair may still write to the folder for a moment. Use
  /// [closeAndWait] before deleting or replacing the folder.
  void close() => _close(false);

  /// [close] that WAITS until nothing of the index runs on (C ABI 89,
  /// `se_index_close_wait` / `se_shared_index_close_wait`): its FM sidecar
  /// repair, background merge, page warmer and search streams are cancelled
  /// and joined, so no file in its folder changes after it returns (a
  /// shareable index waits only when this was its last holder: an index it
  /// is attached to keeps it). Use it before deleting or replacing the
  /// folder. Blocking (a plain merge already running finishes first): run it
  /// off the UI isolate. Close writers and sessions first (a session still
  /// open ends as cancelled).
  void closeAndWait() => _close(true);

  void _close(bool wait) {
    if (_handle == nullptr) return;
    if (_shared != nullptr) {
      _n.sharedIndexCloseFinalizer.detach(this);
      (wait ? _n.sharedIndexCloseWait : _n.sharedIndexClose)(_shared);
      _shared = nullptr;
    } else {
      _n.indexCloseFinalizer.detach(this);
      (wait ? _n.indexCloseWait : _n.indexClose)(_handle);
    }
    _handle = nullptr;
  }
}

/// Adds, deletes and commits lines. Not thread-safe.
final class IndexWriter implements Finalizable {
  IndexWriter._(this._index, this._handle) {
    _n.writerCloseFinalizer.attach(this, _handle, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;

  // Held so the index outlives the writer (the native writer borrows it).
  // ignore: unused_field
  final SeforimIndex _index;
  Pointer<Void> _handle;

  Pointer<Void> get _h {
    if (_handle == nullptr) throw StateError('IndexWriter is closed');
    return _handle;
  }

  /// The current memory budget per indexing thread, in bytes (it moves in
  /// the auto mode).
  int get memoryBudgetPerThread => _n.writerMemoryBudget(_h);

  // The scope key of every added line (the engine computes none): one rule
  // per writer, fed in feed order, over the writer's last commit.
  late final ScopeKeyRule _scopes = ScopeKeyRule(
      committedScopeOf: (id) => _found((out) => _n.writerScopeOf(_h, id, out)),
      committedScopeBefore: (group, sort) => _found((out) => _n.writerScopeBefore(_h, group, sort, out)));

  int _scopeKey(LineDocument l) =>
      _scopes.next(l.lineId, l.bookId, l.position, l.text, anchor: l.sectionOf, given: l.scopeKey);

  /// Queues a line. Not visible to searches until [commit]. Its scope key
  /// (same-section search) is [LineDocument.scopeKey] when given, else
  /// computed here by Otzaria's section rule from the lines added before it.
  void add(LineDocument line) {
    using((a) {
      final (t, tl) = utf8Native(line.indexedText, a);
      final h = _h;
      _scopes.begin();
      try {
        final key = _scopeKey(line);
        final flags = (line.noCross ? 1 : 0) | 2 /* SE_LINE_HAS_SCOPE_KEY */;
        _n.checkStatus(_n.writerAddLine(h, line.lineId, line.position, line.bookId, key, flags, t, tl));
        _scopes.end();
      } catch (_) {
        _scopes.undoFrom(0); // a refused line leaves no trace in the rule
        rethrow;
      }
    });
  }

  /// Queues many lines in one native call (`se_writer_add_lines`): far
  /// fewer FFI crossings than [add] per line when indexing a whole library.
  /// On an error the lines before the failing one stay queued.
  void addAll(List<LineDocument> lines) {
    if (lines.isEmpty) return;
    final texts = [for (final l in lines) utf8.encode(l.indexedText)];
    var total = 0;
    for (final t in texts) {
      total += t.length;
    }
    using((a) {
      final recs = a<Uint64>(lines.length * 6);
      final words = recs.asTypedList(lines.length * 6);
      final p = a<Uint8>(total == 0 ? 1 : total);
      final bytes = p.asTypedList(total);
      var at = 0;
      final h = _h;
      _scopes.begin();
      try {
        for (var i = 0; i < lines.length; i++) {
          final l = lines[i];
          final t = texts[i];
          bytes.setRange(at, at + t.length, t);
          at += t.length;
          final w = i * 6;
          words[w] = l.lineId;
          words[w + 1] = l.position;
          words[w + 2] = l.bookId;
          words[w + 3] = _scopeKey(l);
          words[w + 4] = t.length;
          // flags in the low half (little-endian), reserved = 0
          words[w + 5] = (l.noCross ? 1 : 0) | 2 /* SE_LINE_HAS_SCOPE_KEY */;
        }
        if (_n.writerAddLines(h, recs, lines.length, p, total) < 0) _n.checkStatus(-1);
        _scopes.end();
      } on SeforimEngineException catch (e) {
        // the lines before the failing record stay queued, so they stay in
        // the rule too; the error names the record ("record N: ...")
        final m = RegExp(r'^record (\d+):').firstMatch(e.message);
        _scopes.undoFrom(m == null ? 0 : int.parse(m.group(1)!));
        rethrow;
      } catch (_) {
        _scopes.undoFrom(0);
        rethrow;
      }
    });
  }

  /// Queues deletion of a line. An update is delete + add.
  void delete(int lineId) => _n.checkStatus(_n.writerDelete(_h, lineId));

  /// Queues deletion of every line of a book (issue #29, a per-book update:
  /// delete the book, add its new lines, then ONE commit). Lines added after
  /// this call are kept.
  void deleteBook(int bookId) {
    _n.checkStatus(_n.writerDeleteBook(_h, bookId));
    _scopes.groupDeleted(bookId);
  }

  /// Queues [lines] with values of the index's own columns
  /// ([LineDocument.values], [IndexOptions.extraFields]) in one call. The
  /// lines are checked whole first: an unknown column or a wrong value adds
  /// none. [LineDocument.scopeKey] is stored as given (no section rule; null =
  /// the line's own scope). Returns how many were added.
  int addLinesWithValues(List<LineDocument> lines) {
    final json = jsonEncode([
      for (final l in lines)
        {
          'line_id': l.lineId,
          'position': l.position,
          'book_id': l.bookId,
          'text': l.indexedText,
          if (l.scopeKey != null) 'scope_key': l.scopeKey,
          if (l.noCross) 'no_cross': true,
          if (l.values != null && l.values!.isNotEmpty) 'values': l.values,
        }
    ]);
    return using((a) {
      final (j, jl) = utf8Native(json, a);
      final r = _n.writerAddLinesValues(_h, j, jl);
      if (r < 0) _n.checkStatus(-1);
      return r;
    });
  }

  /// Commits; [payload] is stored atomically with the lines.
  void commit([String? payload]) {
    if (payload == null) {
      _n.checkStatus(_n.writerCommit(_h, nullptr, 0));
      return;
    }
    using((a) {
      final (p, pl) = utf8Native(payload, a);
      _n.checkStatus(_n.writerCommit(_h, p, pl));
    });
  }

  /// Drops everything queued since the last commit.
  void rollback() {
    // also when it failed: the queued lines are gone either way
    try {
      _n.checkStatus(_n.writerRollback(_h));
    } finally {
      _scopes.reset();
    }
  }

  /// Commits pending adds and deletes (keeping the last payload), merges all
  /// segments into one and closes the writer. [cancel] stops the merge
  /// ([SearchCancelledException]): the commit is kept, the index keeps its
  /// segments, and the next open's background merge or merge call does it.
  void mergeAndClose({SearchCancelToken? cancel}) {
    final h = _h;
    _n.writerCloseFinalizer.detach(this);
    _handle = nullptr; // native side frees it whatever the outcome
    _n.checkStatus(_n.writerMergeAndClose(h, cancel?.handle ?? nullptr));
  }

  /// Re-sorts the index into a new catalog order and closes the writer
  /// (optional; a build never needs it). [bookOrder] = every indexed book id
  /// in the new catalog order (books without lines may appear; indexed books
  /// not listed go last in their old order; a book listed twice throws). Each book keeps its lines in
  /// their order and spacing; books are packed from position 0 in the new
  /// order. One reordering merge, published atomically (a resume from a page
  /// of the old order then fails as stale); the FM sidecar is rebuilt.
  /// [cancel] stops it before the publish, leaving the old index (throws
  /// [SearchCancelledException]); [progress] is updated as it runs (read it
  /// from another isolate through [ResortProgressCell.address]). Blocking:
  /// run it on a worker isolate. Background priority when the writer has it.
  /// Disk: about twice the index size at the peak. Returns the line count.
  int resortAndClose(List<int> bookOrder, {SearchCancelToken? cancel, ResortProgressCell? progress}) =>
      _resortAndClose(bookOrder, cancel?.handle ?? nullptr, progress?.handle ?? nullptr);

  int _resortAndClose(List<int> bookOrder, Pointer<Void> cancel, Pointer<Void> progress) {
    final h = _h;
    _n.writerCloseFinalizer.detach(this);
    _handle = nullptr; // native side frees it whatever the outcome
    return using((a) {
      final ids = a<Uint64>(bookOrder.isEmpty ? 1 : bookOrder.length);
      ids.asTypedList(bookOrder.length).setAll(0, bookOrder);
      final lines = _n.writerResortAndClose(h, ids, bookOrder.length, cancel, progress);
      if (lines < 0) throw _n.error();
      return lines;
    });
  }

  /// Closes the writer, discarding anything uncommitted.
  void close() {
    if (_handle == nullptr) return;
    _n.writerCloseFinalizer.detach(this);
    _n.writerClose(_handle);
    _handle = nullptr;
  }

  /// [close] that WAITS for the writer's merges still running (C ABI 83,
  /// `se_writer_close_wait`), so their files are released when it returns
  /// (on Windows a file a merge holds cannot be deleted or replaced).
  /// Anything uncommitted is discarded. Blocking: run it off the UI isolate.
  /// Throws when a merge failed, e.g. disk full (every commit is kept, its
  /// segments stay unmerged; the writer is closed either way).
  void closeAndWait() {
    if (_handle == nullptr) return;
    final h = _handle;
    _n.writerCloseFinalizer.detach(this);
    _handle = nullptr; // native side frees it whatever the outcome
    if (_n.writerCloseWait(h) != 0) throw _n.error();
  }
}

/// [IndexWriter.resortAndClose] with the cancel token and progress cell
/// given by their native addresses (0 = none): the [SearchWorker] uses it,
/// the caller's isolate keeping both objects alive. Not exported.
int writerResortAndCloseAt(IndexWriter writer, List<int> bookOrder, int cancelAddress, int progressAddress) =>
    writer._resortAndClose(bookOrder, cancelAddress == 0 ? nullptr : Pointer.fromAddress(cancelAddress),
        progressAddress == 0 ? nullptr : Pointer.fromAddress(progressAddress));

// A native lookup's answer: 1 = found (the value is in the out pointer),
// 0 = none, below 0 = an engine error.
int? _found(int Function(Pointer<Uint64> out) call) => using((a) {
      final out = a<Uint64>();
      final r = call(out);
      if (r < 0) throw SeforimNative.instance.error();
      return r == 0 ? null : out.value;
    });

import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'models.dart';
import 'native.dart';
import 'scope_keys.dart';
import 'semantic.dart';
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

/// Cancels a search (Otzaria's cancellation token). One token per search;
/// it cannot be reset. [cancel] returns at once; the search notices at its
/// next check. From another isolate, pass [address] and call
/// [SearchCancelToken.cancelAt].
final class SearchCancelToken implements Finalizable {
  SearchCancelToken() : handle = SeforimNative.instance.cancelTokenNew() {
    SeforimNative.instance.cancelTokenFinalizer.attach(this, handle);
  }

  /// The native token (kept alive by this object and by the sessions using it).
  final Pointer<Void> handle;

  /// The native address, for [cancelAt] on another isolate while this
  /// object is alive.
  int get address => handle.address;

  /// Asks the search holding this token to stop.
  void cancel() {
    _cancelled = true;
    SeforimNative.instance.cancelTokenCancel(handle);
  }

  bool _cancelled = false;

  /// Whether [cancel] was called on this object (a [cancelAt] from another
  /// isolate is not seen here): a host loop between engine calls checks it.
  bool get isCancelled => _cancelled;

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
  SeforimIndex._(this._handle) : _user = nullptr {
    _n.indexCloseFinalizer.attach(this, _handle, detach: this);
  }

  SeforimIndex._ofUser(Pointer<Void> user)
      : _user = user,
        _handle = _n.userIndexHandle(user) {
    _n.userIndexCloseFinalizer.attach(this, user, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  Pointer<Void> _handle;

  /// A user index's own handle (nullptr for a library index).
  Pointer<Void> _user;

  /// The first id of the user range (2^62): a line id from here is
  /// a user document's line (issue #44).
  static int get userIdBase => _n.userIdBase();

  /// True for an id of the user range.
  static bool isUserId(int id) => id >= userIdBase && id < 2 * userIdBase;

  /// True for a user index ([createUser]).
  bool get isUserIndex => _user != nullptr;

  /// Creates a fresh USER index in [directory], WIPING it (issue #44): host
  /// documents that are not in the library (text files, PDFs, attached
  /// libraries), each with a key, a stamp and per-line locators, written
  /// with [IndexWriter.putDocument]. [options] must equal the library's.
  /// Attach it with [attachUserIndex].
  static SeforimIndex createUser(String directory, [IndexOptions options = const IndexOptions()]) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      final (o, ol) = utf8Native(jsonEncode(options.toJson()), a);
      return SeforimIndex._ofUser(_n.checkPtr(_n.userIndexCreate(d, dl, o, ol)));
    });
  }

  /// Opens an existing user index (throws for a library index).
  /// [openUser], or, when the index has an older layout the engine no
  /// longer reads ([isIndexNeedsRebuild]), [createUser] with [options] (the
  /// library's) in its place. `rebuilt` true: the index is new and empty, so
  /// [documents] is empty and the host feeds every document again (a
  /// stamp-based sync re-puts them all).
  ///
  /// An index whose stored schema (`schema_spec.json` beside it) does not start
  /// with the fields [options] declares now (built before a column such as
  /// `window_keys` was added: it would open, but could not be searched
  /// together with an index built now) is rebuilt too.
  static (SeforimIndex, bool rebuilt) openUserOrRebuild(String directory, IndexOptions options) {
    if (!_hasFieldsOf(directory, options)) return (createUser(directory, options), true);
    try {
      return (openUser(directory), false);
    } catch (e) {
      if (!isIndexNeedsRebuild(e)) rethrow;
      return (createUser(directory, options), true);
    }
  }

  /// The stored schema's field names start with those [options] declares, in
  /// order; an index without the file is left to [openUser] to judge.
  static bool _hasFieldsOf(String directory, IndexOptions options) {
    final file = File('$directory${Platform.pathSeparator}schema_spec.json');
    if (!file.existsSync()) return true;
    List<String> names(Object? schema) => [
          for (final f in ((schema as Map)['fields'] as List)) (f as Map)['name'] as String,
        ];
    final stored = names(jsonDecode(file.readAsStringSync()));
    final wanted = names(options.toJson()['schema']);
    if (stored.length < wanted.length) return false;
    for (var i = 0; i < wanted.length; i++) {
      if (stored[i] != wanted[i]) return false;
    }
    return true;
  }

  static SeforimIndex openUser(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return SeforimIndex._ofUser(_n.checkPtr(_n.userIndexOpen(d, dl)));
    });
  }

  /// Attaches a user index to this library index (null detaches): a search
  /// with [SearchSources.all] (the default) reads both, library hits first,
  /// as one search (one expansion cap, exact counts); [SearchSources.library]
  /// and [SearchSources.user] read one. The library keeps the user index
  /// open until detached or closed.
  void attachUserIndex(SeforimIndex? user) {
    if (user != null && !user.isUserIndex) throw ArgumentError('not a user index (createUser / openUser)');
    if (user != null) user.handle; // throws when closed
    _n.checkStatus(_n.indexAttachUser(handle, user?._user ?? nullptr));
  }

  /// The user documents (of this user index, or of the attached one), by book id.
  List<UserDocumentInfo> documents() => [
        for (final d in jsonDecode(_n.takeString(_n.indexDocuments(handle))) as List)
          UserDocumentInfo.fromJson(d as Map<String, dynamic>)
      ];

  /// Where each line comes from: the user document key, locator and line
  /// number, or null for a library line / unknown id.
  List<UserLineSource?> lineSources(List<int> lineIds) {
    final json = using((a) {
      final p = a<Uint64>(lineIds.isEmpty ? 1 : lineIds.length);
      p.asTypedList(lineIds.length).setAll(0, lineIds);
      return _n.takeString(_n.indexLineSources(handle, p, lineIds.length));
    });
    return [
      for (final o in jsonDecode(json) as List)
        o == null
            ? null
            : UserLineSource(
                key: o['path'] as String, stored: (o['stored'] as bool?) ?? true, locator: (o['locator'] as num).toInt(), line: (o['line'] as num).toInt())
    ];
  }

  /// Each line's `lineHash` (Otzaria's signature of its text, stored at build;
  /// 0 = none or not in the index), the user index included: what
  /// identical-text grouping keys on (the u64 read as a signed int).
  List<int> lineHashes(List<int> lineIds) {
    final json = using((a) {
      final p = a<Uint64>(lineIds.isEmpty ? 1 : lineIds.length);
      p.asTypedList(lineIds.length).setAll(0, lineIds);
      return _n.takeString(_n.indexLineHashes(handle, p, lineIds.length));
    });
    return [for (final o in jsonDecode(json) as List) o as int];
  }

  /// The stored texts of user lines (the user index keeps them); null for a
  /// line the user index does not hold (library texts come from seforim.db).
  List<String?> lineTexts(List<int> lineIds) {
    final json = using((a) {
      final p = a<Uint64>(lineIds.isEmpty ? 1 : lineIds.length);
      p.asTypedList(lineIds.length).setAll(0, lineIds);
      return _n.takeString(_n.indexLineTexts(handle, p, lineIds.length));
    });
    return [for (final o in jsonDecode(json) as List) o as String?];
  }

  /// Whether [close] has run.
  bool get isClosed => _handle == nullptr;

  Pointer<Void> get handle {
    if (_handle == nullptr) throw StateError('SeforimIndex is closed');
    return _handle;
  }

  /// The native library's version.
  static String get nativeVersion => _n.nativeVersion;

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
  static SeforimIndex open(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return SeforimIndex._(_n.checkPtr(_n.indexOpen(d, dl)));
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
  /// cannot be built: a failure is never silent.
  bool buildFmSidecar() {
    final r = _n.indexBuildFmSidecar(handle);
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

  /// The index's order stamp: the value a search reports as
  /// [SearchInfo.orderStamp]. It changes when the index's catalog order
  /// changes (a commit, a re-sort, user indexes attached); apps can keep it
  /// beside their own caches and drop them when it differs.
  String get orderStamp => _n.takeString(_n.indexOrderStamp(handle));

  /// Reloads the index's shared reader to the last commit on disk. Needed
  /// only when ANOTHER process (or another [SeforimIndex] on the same
  /// directory) wrote the index; this index's own writers reload it
  /// themselves. Running searches keep their snapshot.
  void reload() {
    if (_n.indexReload(handle) != 0) throw _n.error();
  }

  /// Drops the index's rebuildable caches without closing it (issue #40):
  /// the FM sidecar mapping, compiled user-regex words, the line-search
  /// cache, the vector store mapping and the reader's segment readers, each
  /// reopened lazily by the next search. Safe while searches run (they keep
  /// what they hold); open sessions stay valid. Call it when idle or under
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

  /// Stops the background merge (a repack at once, a plain merge already
  /// running is waited for); its record stays, so the next open or start
  /// restarts it.
  void stopBackgroundMerge() {
    if (_n.indexStopBackgroundMerge(handle) != 0) throw _n.error();
  }

  /// Starts a writer. With no arguments (the default): the AUTO mode
  /// (issue #19), one thread per core in the OS background mode and a memory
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

  /// Frees the index. Close writers and sessions first.
  void close() {
    if (_handle == nullptr) return;
    if (_user != nullptr) {
      _n.userIndexCloseFinalizer.detach(this);
      _n.userIndexClose(_user);
      _user = nullptr;
    } else {
      _n.indexCloseFinalizer.detach(this);
      _n.indexClose(_handle);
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
      final (t, tl) = utf8Native(line.text, a);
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
    final texts = [for (final l in lines) utf8.encode(l.text)];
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

  /// One book's semantic chunk keys (Otzaria's `chunkKey` column): its raw
  /// rows ([rowLineIds] their line ids, `lineIndex, id` order, content as
  /// stored) and its `line_note` rows ([VectorBookNote.lineIndex] = the
  /// line's `lineIndex`). Call before the book's lines are added (build and
  /// per-book update); the engine keys each line as Otzaria indexes it.
  void setBookChunkKeys(List<int> rowLineIds, List<Uint8List> rows, [List<VectorBookNote> notes = const []]) {
    if (rows.length != rowLineIds.length) throw ArgumentError('rows and rowLineIds differ in length');
    _n.checkStatus(using((al) => packRows(al, rowLineIds, rows, [for (final n in notes) n.toJson()],
        (ids, count, content, total, offsets, j, jl) => _n.writerBookChunkKeys(_h, ids, count, content, total, offsets, j, jl))));
  }

  /// Adds or replaces the user document [key] (a user index's writer only;
  /// issue #44). Visible after [commit], which writes the documents list
  /// atomically with the lines. Returns the document's book id (kept on a
  /// replace).
  int putDocument(String key, String stamp, List<UserDocumentLine> lines) {
    final json = jsonEncode({
      'path': key,
      'stamp': stamp,
      'lines': documentLinesJson(lines),
    });
    return using((a) {
      final (j, jl) = utf8Native(json, a);
      final r = _n.writerPutDocument(_h, j, jl);
      if (r < 0) _n.checkStatus(-1);
      return r;
    });
  }

  DocumentLinesEncoder? _openDocument;

  /// Begins a STREAMED put of the user document [key] (C ABI 55): the same
  /// result as [putDocument], its lines fed by [addDocumentLines] in batches
  /// and closed by [endDocument]. One open document per writer: a begin,
  /// put, delete or commit while one is open throws. Returns the book id.
  int beginDocument(String key, String stamp) {
    final json = jsonEncode({'path': key, 'stamp': stamp});
    final r = using((a) {
      final (j, jl) = utf8Native(json, a);
      return _n.writerDocBegin(_h, j, jl);
    });
    if (r < 0) _n.checkStatus(-1);
    _openDocument = DocumentLinesEncoder();
    return r;
  }

  /// Adds the next lines of the open document (scope keys carry on from
  /// the previous batch); returns the document's line count so far. A
  /// refused batch adds no line, but the scope state has moved on: [rollback].
  int addDocumentLines(List<UserDocumentLine> lines) {
    final enc = _openDocument;
    if (enc == null) throw StateError('no open document: beginDocument first');
    final json = jsonEncode(enc.add(lines));
    final r = using((a) {
      final (j, jl) = utf8Native(json, a);
      return _n.writerDocLines(_h, j, jl);
    });
    if (r < 0) _n.checkStatus(-1);
    return r;
  }

  /// Ends the open document (visible after [commit]); returns its line count.
  int endDocument() {
    final r = _n.writerDocEnd(_h);
    if (r < 0) _n.checkStatus(-1);
    _openDocument = null;
    return r;
  }

  /// Deletes the user documents with these keys (unknown keys skipped);
  /// returns how many were indexed. Visible after [commit].
  int deleteDocuments(List<String> keys) {
    return using((a) {
      final (j, jl) = utf8Native(jsonEncode(keys), a);
      final r = _n.writerDeleteDocuments(_h, j, jl);
      if (r < 0) _n.checkStatus(-1);
      return r;
    });
  }

  /// Commits; [payload] is stored atomically with the documents.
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

  /// Makes the lines added so far searchable on this index handle without
  /// committing them (search during a build). Nothing becomes durable: the
  /// payload and the resume point stay those of the last [commit], and a
  /// rollback, a crash or closing the writer without a commit leaves exactly
  /// that commit. Each call cuts a segment: call it at a pace, not per line.
  /// Not for a user index.
  void refresh() => _n.checkStatus(_n.writerRefresh(_h));

  /// Drops everything queued since the last commit.
  void rollback() {
    // also when it failed: the queued lines are gone either way
    try {
      _n.checkStatus(_n.writerRollback(_h));
    } finally {
      _scopes.reset();
      _openDocument = null;
    }
  }

  /// Commits pending adds and deletes (keeping the last payload), merges all
  /// segments into one and closes the writer.
  void mergeAndClose() {
    final h = _h;
    _n.writerCloseFinalizer.detach(this);
    _handle = nullptr; // native side frees it whatever the outcome
    _n.checkStatus(_n.writerMergeAndClose(h));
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

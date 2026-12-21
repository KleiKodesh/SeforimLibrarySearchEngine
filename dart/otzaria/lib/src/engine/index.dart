// Otzaria's line index, writer and search session over the engine's thin
// API (package:seforim_search): typed requests and results for the app.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart' as se;

import 'errors.dart';
import '../semantic/semantic.dart' show VectorBookNote;
import 'models.dart';
import 'scope_keys.dart';

/// Runs [body] with the calling thread in the OS background mode (engine op
/// `thread_background`, on then off on this same thread).
T runInBackgroundPriority<T>(T Function() body) {
  guard(() => se.Engine.call({'op': 'thread_background', 'on': true}));
  try {
    return body();
  } finally {
    guard(() => se.Engine.call({'op': 'thread_background', 'on': false}));
  }
}

/// Cancels a search. One token per search; [cancel] returns at once.
final class SearchCancelToken {
  SearchCancelToken() : token = se.Cancel();

  /// Wraps the token of handle [address] (from another isolate's token).
  SearchCancelToken._of(this.token);

  /// The engine's token.
  final se.Cancel token;

  /// The process-wide handle, for [cancelAt] on another isolate.
  int get address => token.handle;

  void cancel() {
    _cancelled = true;
    token.cancel();
  }

  bool _cancelled = false;
  bool get isCancelled => _cancelled;

  /// Cancels the token of handle [address].
  static void cancelAt(int address) => guard(() => se.Engine.cancelHandle(address));

  /// A token object for a handle another isolate created (not owned: never closed here).
  static SearchCancelToken? ofAddress(int address) =>
      address == 0 ? null : SearchCancelToken._of(se.Cancel.borrow(address));
}

enum ResortStage { notStarted, plan, postings, store, fastFields, publish, fmSidecar, done }

final class ResortProgress {
  const ResortProgress(this.stage, this.done, this.total);
  final ResortStage stage;
  final int done;
  final int total;
}

/// Shared progress of a re-sort, readable from any isolate while it runs.
final class ResortProgressCell {
  ResortProgressCell()
      : object = se.EngineObject(((guard(() => se.Engine.call({'op': 'progress_new'})) as Map)['handle'] as int));

  ResortProgressCell._borrow(int address) : object = se.EngineObject(address, owned: false);

  /// Another isolate's cell by its [address] (0 = none).
  static ResortProgressCell? ofAddress(int address) => address == 0 ? null : ResortProgressCell._borrow(address);
  final se.EngineObject object;
  int get address => object.handle;
  ResortProgress read() => readAt(address);

  static ResortProgress readAt(int address) {
    final m = guard(() => se.Engine.callOn(address, {'op': 'get'})) as Map;
    final s = m['stage'] as int;
    return ResortProgress(s < ResortStage.values.length ? ResortStage.values[s] : ResortStage.notStarted,
        m['done'] as int, m['total'] as int);
  }
}

Uint32List _u32(Uint8List b) => b.buffer.asUint32List(b.offsetInBytes, b.length ~/ 4);

/// A line index (or a user index) on disk.
final class SeforimIndex {
  SeforimIndex._(this._index, {this.isUserIndex = false});

  se.Index? _index;

  /// True for a user index ([createUser]).
  final bool isUserIndex;

  /// Per-index state of other layers (the semantic vector set).
  final Map<Object, Object> extensions = {};

  static int? _userIdBase;

  /// The first id of the user range (2^62).
  static int get userIdBase =>
      _userIdBase ??= (guard(() => se.Engine.call({'op': 'user_id_base'})) as Map)['value'] as int;

  static bool isUserId(int id) => id >= userIdBase && id < 2 * userIdBase;

  /// The engine index (throws when closed).
  se.Index get index => _index ?? (throw StateError('SeforimIndex is closed'));

  /// The engine's handle (usable on any isolate).
  int get handle => index.handle;

  bool get isClosed => _index == null;

  Object? call(Map<String, Object?> op) => guard(() => index.call(op));

  static SeforimIndex createUser(String directory, [IndexOptions options = const IndexOptions()]) => SeforimIndex._(
      guard(() => se.Index.open(directory, kind: 'user', create: true, schema: options.toJson()['schema'] as Map<String, Object?>)),
      isUserIndex: true);

  /// [openUser], or a fresh [createUser] when the index needs a rebuild
  /// (`rebuilt` true: empty, the host feeds every document again).
  static (SeforimIndex, bool rebuilt) openUserOrRebuild(String directory, IndexOptions options) {
    if (!_hasFieldsOf(directory, options)) return (createUser(directory, options), true);
    try {
      return (openUser(directory), false);
    } catch (e) {
      if (!isIndexNeedsRebuild(e)) rethrow;
      return (createUser(directory, options), true);
    }
  }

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

  static SeforimIndex openUser(String directory) =>
      SeforimIndex._(guard(() => se.Index.open(directory, kind: 'user')), isUserIndex: true);

  /// Attaches a user index (null detaches): searches read both.
  void attachUserIndex(SeforimIndex? user) {
    if (user != null && !user.isUserIndex) throw ArgumentError('not a user index (createUser / openUser)');
    call({
      'op': 'attach_users',
      'users': [if (user != null) user.handle]
    });
  }

  List<UserDocumentInfo> documents() => [
        for (final d in call({'op': 'documents'}) as List) UserDocumentInfo.fromJson(d as Map<String, dynamic>)
      ];

  List<UserLineSource?> lineSources(List<int> lineIds) => [
        for (final o in call({'op': 'line_sources', 'ids': lineIds}) as List)
          o == null
              ? null
              : UserLineSource(
                  key: o['path'] as String,
                  stored: (o['stored'] as bool?) ?? true,
                  locator: (o['locator'] as num).toInt(),
                  line: (o['line'] as num).toInt())
      ];

  /// Each line's `lineHash` (0 = none), read as a signed int.
  List<int> lineHashes(List<int> lineIds) {
    final b = guard(() => index.callBinary({'op': 'line_hashes', 'ids': lineIds}));
    return b.isEmpty ? <int>[] : b.buffer.asInt64List(b.offsetInBytes, b.length ~/ 8).toList();
  }

  List<String?> lineTexts(List<int> lineIds) =>
      [for (final o in call({'op': 'line_texts', 'ids': lineIds}) as List) o as String?];

  static String get nativeVersion => guard(() => se.Engine.about())['engine'] as String;

  /// Otzaria's query sanitizer step: `(X) [Y]` becomes ` Y `.
  static String reducePairedReadings(String query) =>
      (guard(() => se.Engine.call({'op': 'reduce_paired_readings', 'query': query})) as Map)['query'] as String;

  static SeforimIndex create(String directory, [IndexOptions options = const IndexOptions()]) => SeforimIndex._(
      guard(() => se.Index.open(directory, create: true, schema: options.toJson()['schema'] as Map<String, Object?>)));

  static SeforimIndex open(String directory) => SeforimIndex._(guard(() => se.Index.open(directory)));

  static bool exists(String directory) =>
      (guard(() => se.Engine.call({'op': 'exists', 'path': directory})) as Map)['exists'] as bool;

  IndexInfo info() => IndexInfo.fromJson((call({'op': 'info'}) as Map).cast<String, dynamic>());

  /// Builds the FM-index sidecar (one segment needed; false = nothing built).
  bool buildFmSidecar() => (call({'op': 'fm_build'}) as Map)['built'] as bool;

  Map _fm() => call({'op': 'fm_status'}) as Map;
  bool get hasFmSidecar => _fm()['has'] as bool;
  set fmAutoRepair(bool on) => call({'op': 'fm_auto_repair', 'on': on});
  bool get fmSidecarRebuilding => _fm()['rebuilding'] as bool;
  String? get fmSidecarProblem {
    final p = _fm()['problem'] as String?;
    return p == null || p.isEmpty ? null : p;
  }

  int? scopeOf(int lineId) => (call({'op': 'scope_of', 'key': lineId}) as Map)['value'] as int?;
  int? scopeBefore(int bookId, int position) =>
      (call({'op': 'scope_before', 'group': bookId, 'sort': position}) as Map)['value'] as int?;

  int get numLines => (call({'op': 'num_lines'}) as Map)['num_lines'] as int;
  String get orderStamp => (call({'op': 'order_stamp'}) as Map)['stamp'] as String;
  void reload() => call({'op': 'reload'});
  void releaseMemory() => call({'op': 'release_memory'});

  /// Starts the background full merge ([bookOrder] not null = a repack).
  bool startBackgroundMerge([List<int>? bookOrder]) =>
      (call({'op': 'merge_start', if (bookOrder != null) 'books': bookOrder}) as Map)['started'] as bool;

  /// Records a background merge without starting it.
  void recordBackgroundMerge(List<int>? bookOrder) =>
      call({'op': 'merge_start', 'record': true, if (bookOrder != null) 'books': bookOrder});

  Map _merge() => call({'op': 'merge_state'}) as Map;
  bool get backgroundMergeRunning => _merge()['running'] as bool;
  bool get backgroundMergePending => _merge()['pending'] as bool;
  void waitBackgroundMerge() => call({'op': 'merge_wait'});
  void stopBackgroundMerge() => call({'op': 'merge_stop'});

  /// A writer: AUTO with no arguments, else fixed resources.
  IndexWriter openWriter({int heapBytes = 0, int threads = 0, bool lowPriority = false}) {
    if (heapBytes <= 0 && threads <= 0 && !lowPriority) {
      return IndexWriter._(this, guard(() => index.writer({'auto': true})));
    }
    if (threads <= 0) threads = Platform.numberOfProcessors.clamp(1, 4);
    if (heapBytes <= 0) heapBytes = threads * 50000000;
    return IndexWriter._(this,
        guard(() => index.writer({'heap_bytes': heapBytes, 'threads': threads, 'low_priority': lowPriority})));
  }

  /// Runs a search to completion (every hit taken in); [cancel] stops it.
  SearchSession search(SearchOptions options, {SearchCancelToken? cancel}) {
    final s = searchStreaming(options, cancel: cancel);
    s.pull(-1 >>> 1);
    return s;
  }

  /// A search that returns once its first hits are decided; the rest stream
  /// in ([SearchSession.pull]). Searches on one index run side by side (the
  /// app cancels the ones it no longer wants).
  SearchSession searchStreaming(SearchOptions options, {SearchCancelToken? cancel}) =>
      searchJson(options.toJson(), options.contextWords, cancel: cancel);

  /// The low-level groups form, run to completion.
  SearchSession searchRequest(SearchRequest request, {SearchCancelToken? cancel}) {
    final s = searchJson(request.toJson(), request.contextWords, cancel: cancel);
    s.pull(-1 >>> 1);
    return s;
  }

  /// [searchStreaming] from the options' JSON (a worker's form).
  SearchSession searchJson(Map<String, Object?> json, int contextWords, {SearchCancelToken? cancel}) {
    final s = guard(() => index.search(json,
        fields: se.HitFields.standard | se.HitFields.nextLine, cancel: cancel?.token, cancelPrevious: false));
    return SearchSession._(this, s, contextWords, cancel);
  }

  void close() {
    final i = _index;
    if (i == null) return;
    for (final e in extensions.values) {
      if (e is se.Handle) e.close();
    }
    extensions.clear();
    _index = null;
    i.close();
  }
}

/// Adds, deletes and commits lines. Not thread-safe.
final class IndexWriter {
  IndexWriter._(this._index, this._w);

  // ignore: unused_field
  final SeforimIndex _index;
  se.Writer? _w;

  se.Writer get _h => _w ?? (throw StateError('IndexWriter is closed'));

  /// The engine handle (for a worker isolate).
  int get handle => _h.handle;

  Object? _op(Map<String, Object?> op) => guard(() => _h.op(op));

  int get memoryBudgetPerThread => (_op({'op': 'memory_budget'}) as Map)['bytes'] as int;

  late final ScopeKeyRule _scopes = ScopeKeyRule(
      committedScopeOf: (id) => (_op({'op': 'scope_of', 'key': id}) as Map)['value'] as int?,
      committedScopeBefore: (group, sort) =>
          (_op({'op': 'scope_before', 'group': group, 'sort': sort}) as Map)['value'] as int?);

  int _scopeKey(LineDocument l) =>
      _scopes.next(l.lineId, l.bookId, l.position, l.text, anchor: l.sectionOf, given: l.scopeKey);

  void add(LineDocument line) => addAll([line]);

  /// Adds lines (one packed binary call).
  void addAll(List<LineDocument> lines) {
    if (lines.isEmpty) return;
    final texts = [for (final l in lines) utf8.encode(l.text)];
    var total = 0;
    for (final t in texts) {
      total += t.length;
    }
    final out = Uint8List(8 + lines.length * 48 + total);
    final d = ByteData.sublistView(out);
    d.setUint64(0, lines.length, Endian.little);
    var at = 8 + lines.length * 48;
    _scopes.begin();
    try {
      for (var i = 0; i < lines.length; i++) {
        final l = lines[i];
        final t = texts[i];
        final r = 8 + i * 48;
        d.setUint64(r, l.lineId, Endian.little);
        d.setUint64(r + 8, l.position, Endian.little);
        d.setUint64(r + 16, l.bookId, Endian.little);
        d.setUint64(r + 24, _scopeKey(l), Endian.little);
        d.setUint64(r + 32, t.length, Endian.little);
        d.setUint32(r + 40, (l.noCross ? 1 : 0) | 2 /* has scope key */, Endian.little);
        out.setRange(at, at + t.length, t);
        at += t.length;
      }
      guard(() => _h.feed(se.Writer.feedPackedLines, bytes: out));
      _scopes.end();
    } on SeforimEngineException catch (e) {
      final m = RegExp(r'record (\d+):').firstMatch(e.message);
      _scopes.undoFrom(m == null ? 0 : int.parse(m.group(1)!));
      rethrow;
    } catch (_) {
      _scopes.undoFrom(0);
      rethrow;
    }
  }

  void delete(int lineId) => _op({'op': 'delete', 'line_id': lineId});

  void deleteBook(int bookId) {
    _op({'op': 'delete_book', 'book_id': bookId});
    _scopes.groupDeleted(bookId);
  }

  /// Otzaria's chunk keys of one book's rows (raw content as stored).
  void setBookChunkKeys(List<int> rowLineIds, List<Uint8List> rows, [List<VectorBookNote> notes = const []]) {
    if (rows.length != rowLineIds.length) throw ArgumentError('rows and rowLineIds differ in length');
    _op({
      'op': 'chunk_keys',
      'line_ids': rowLineIds,
      'rows': [for (final r in rows) rawRow(r)],
      'notes': [for (final n in notes) n.toJson()],
    });
  }

  int putDocument(String key, String stamp, List<UserDocumentLine> lines) =>
      (_op({
        'op': 'put_document',
        'document': {'path': key, 'stamp': stamp, 'lines': documentLinesJson(lines)}
      }) as Map)['book_id'] as int;

  DocumentLinesEncoder? _openDocument;

  int beginDocument(String key, String stamp) {
    final r = (_op({
      'op': 'doc_begin',
      'document': {'path': key, 'stamp': stamp}
    }) as Map)['book_id'] as int;
    _openDocument = DocumentLinesEncoder();
    return r;
  }

  int addDocumentLines(List<UserDocumentLine> lines) {
    final enc = _openDocument;
    if (enc == null) throw StateError('no open document: beginDocument first');
    return (_op({'op': 'doc_lines', 'lines': enc.add(lines)}) as Map)['lines'] as int;
  }

  int endDocument() {
    final r = (_op({'op': 'doc_end'}) as Map)['lines'] as int;
    _openDocument = null;
    return r;
  }

  int deleteDocuments(List<String> keys) => (_op({'op': 'delete_documents', 'paths': keys}) as Map)['deleted'] as int;

  void commit([String? payload]) => guard(() => _h.commit(payload));

  void refresh() => _op({'op': 'refresh'});

  void rollback() {
    try {
      _op({'op': 'rollback'});
    } finally {
      _scopes.reset();
      _openDocument = null;
    }
  }

  void mergeAndClose() {
    final w = _h;
    _w = null;
    guard(w.mergeAndClose);
  }

  int resortAndClose(List<int> bookOrder, {SearchCancelToken? cancel, ResortProgressCell? progress}) {
    final w = _h;
    _w = null;
    return guard(() => w.resortAndClose(bookOrder, cancel: cancel?.token, progress: progress?.object));
  }

  void close() {
    final w = _w;
    if (w == null) return;
    _w = null;
    w.close();
  }
}

/// Raw row bytes as the string the engine reads back as the same bytes (a
/// leading BOM kept).
/// A raw row for the engine: its text when valid UTF-8 (a leading BOM kept),
/// else `{"base64": ...}` of the bytes as stored.
Object rawRow(Uint8List raw) {
  try {
    return rawText(raw);
  } on FormatException {
    return {'base64': base64.encode(raw)};
  }
}

String rawText(Uint8List raw) {
  final s = utf8.decode(raw);
  final bom = raw.length >= 3 && raw[0] == 0xEF && raw[1] == 0xBB && raw[2] == 0xBF;
  return bom && !s.startsWith('\uFEFF') ? '\uFEFF$s' : s;
}

/// One search: hits in the search's order, snippets, counts.
final class SearchSession {
  SearchSession._(this._index, this._s, this.contextWords, [this._cancel]) {
    _refresh(_s.info());
  }

  // ignore: unused_field
  final SeforimIndex _index;
  // ignore: unused_field
  final SearchCancelToken? _cancel;
  final se.SearchSession _s;
  final int contextWords;

  /// Hits taken in so far.
  late int hitCount;

  /// Every hit taken in (the counts are exact).
  late bool isComplete;

  void _refresh(Map<String, Object?> info) {
    hitCount = info['hits_in'] as int;
    isComplete = info['complete'] as bool;
  }

  T _g<T>(T Function() f) => guard(f);

  /// The engine session (for a worker isolate).
  int get handle => _s.handle;

  /// Takes in hits until [minHits] or complete; [timeoutMs] -1 = wait.
  bool pull(int minHits, {int timeoutMs = -1}) {
    if (isComplete) return true;
    _g(() => _s.call({'op': 'pull', 'min_hits': minHits < 0 ? 0 : minHits, 'timeout_ms': timeoutMs}));
    _refresh(_g(_s.info));
    return isComplete;
  }

  List<PlacedHit> hits(int offset, int count) {
    if (offset < 0) throw RangeError.range(offset, 0, null, 'offset');
    if (count < 0) throw RangeError.range(count, 0, null, 'count');
    if (count == 0 || offset >= hitCount) return const [];
    final b = _g(() => _s.page(offset, count));
    final p = b.positions, l = b.lineIds, k = b.bookIds, n = b.nextLineIds;
    return [for (var i = 0; i < b.length; i++) PlacedHit(p[i], l[i], k[i], n[i] == -1 ? null : n[i])];
  }

  Iterable<PlacedHit> allHits({int pageSize = 4096}) {
    if (pageSize <= 0) throw RangeError.range(pageSize, 1, null, 'pageSize');
    return _allHits(pageSize);
  }

  Iterable<PlacedHit> _allHits(int pageSize) sync* {
    for (var o = 0;; o += pageSize) {
      if (o + pageSize > hitCount) pull(o + pageSize);
      if (o >= hitCount) return;
      yield* hits(o, pageSize);
    }
  }

  SnippetMatchMode _matchMode = SnippetMatchMode.bestWindow;
  SnippetMatchMode get matchMode => _matchMode;
  set matchMode(SnippetMatchMode mode) {
    _g(() => _s.call({'op': 'set_match_mode', 'mode': mode.index}));
    _matchMode = mode;
  }

  Uint32List _bin(Map<String, Object?> op) => _u32(_g(() => _s.callBinary(op)));

  static List<Snippet?> _read(Uint32List data, int n, {bool pairs = false}) {
    final out = List<Snippet?>.filled(n, null);
    var at = 0;
    for (var i = 0; i < n; i++) {
      final kind = data[at++];
      if (kind == 0) continue;
      final brk = pairs && kind == 2 ? data[at++] : null;
      final (s, next) = Snippet.read(data, at, brk);
      out[i] = s;
      at = next;
    }
    return out;
  }

  List<Snippet?> locateBatch(List<String> texts) =>
      texts.isEmpty ? const [] : _read(_bin({'op': 'locate', 'texts': texts}), texts.length);

  List<Snippet?> locateLines(List<HitLines> hits) => hits.isEmpty
      ? const []
      : _read(
          _bin({
            'op': 'locate_lines',
            'hits': [
              for (final h in hits)
                {
                  'hit': h.hitIndex,
                  'lines': [for (final l in h.lines) [l.$1, l.$2]]
                }
            ]
          }),
          hits.length);

  List<Snippet?> locatePairs(List<String> texts, List<String?> nextTexts) {
    if (nextTexts.length != texts.length) throw ArgumentError('one next text (or null) per text');
    if (texts.isEmpty) return const [];
    return _read(
        _bin({
          'op': 'locate_pairs',
          'items': [for (var i = 0; i < texts.length; i++) [texts[i], nextTexts[i]]]
        }),
        texts.length,
        pairs: true);
  }

  List<WordWindow> wordWindows(int offset, int count) {
    if (count <= 0 || offset < 0 || offset >= hitCount) return const [];
    final v = _bin({'op': 'windows', 'offset': offset, 'count': count});
    return [for (var i = 0; i + 2 < v.length; i += 3) WordWindow(v[i], v[i + 1], v[i + 2])];
  }

  List<Snippet?> finishWindows(List<WordWindow> windows, List<String> texts, [List<String?>? nextTexts]) {
    final n = texts.length;
    if (windows.length != n) throw ArgumentError('one window per text');
    if (n == 0) return const [];
    final next = nextTexts ?? List<String?>.filled(n, null);
    return _read(
        _bin({
          'op': 'finish_windows',
          'items': [
            for (var i = 0; i < n; i++)
              [
                [windows[i].matcher, windows[i].left, windows[i].right],
                texts[i],
                next[i]
              ]
          ]
        }),
        n,
        pairs: true);
  }

  int countBatchPairs(List<String> texts, List<String?> nextTexts) {
    if (nextTexts.length != texts.length) throw ArgumentError('one next text (or null) per text');
    return (_g(() => _s.call({
          'op': 'count_batch_pairs',
          'items': [for (var i = 0; i < texts.length; i++) [texts[i], nextTexts[i]]]
        })) as Map)['passed'] as int;
  }

  bool get countNeedsText => (_g(() => _s.call({'op': 'count_needs_text'})) as Map)['needs_text'] as bool;

  int countBatch(List<String> texts) =>
      (_g(() => _s.call({'op': 'count_batch', 'texts': texts})) as Map)['passed'] as int;

  HitCounts counts() => HitCounts.fromJson((_g(() => _s.call({'op': 'counts'})) as Map).cast<String, dynamic>());

  SearchInfo info() => SearchInfo.fromJson((_g(() => _s.call({'op': 'info'})) as Map).cast<String, dynamic>());

  Snippet? locate(String text) => locateBatch([text])[0];

  List<String> takeNewTerms() => (_g(() => _s.call({'op': 'take_new_terms'})) as List).cast<String>();

  List<List<String>> groupTerms() =>
      [for (final g in _g(() => _s.call({'op': 'group_terms'})) as List) (g as List).cast<String>()];

  List<List<int>?> hitPositions(List<int> lineIds) {
    final n = lineIds.length;
    final out = List<List<int>?>.filled(n, null);
    if (n == 0) return out;
    final data = _bin({'op': 'hit_positions', 'line_ids': lineIds});
    var at = 0;
    for (var i = 0; i < n; i++) {
      final count = data[at++];
      if (count == 0xFFFFFFFF) continue;
      out[i] = List<int>.unmodifiable(data.sublist(at, at + count));
      at += count;
    }
    return out;
  }

  /// Cancels this search.
  void cancel() => _s.cancel();

  void close() => _s.close();
}



/// How a search was served ([SearchSession.info]).
class SearchInfo {
  const SearchInfo(this.notices, {this.truncated = false, this.declined = false, this.orderStamp = ''});

  /// Notice: relevance order was asked for a phrase / proximity / multi-word
  /// fuzzy query on an index without positions; the hits are in catalog order.
  static const relevanceNeedsPositions = 'relevance_needs_positions';

  /// Notice: the index's FM sidecar file is corrupt, truncated or built over
  /// another dictionary; leading-`*` and fuzzy words ran as walks (same hits,
  /// slower). Rebuild it with `SeforimIndex.buildFmSidecar`.
  static const fmSidecarUnusable = 'fm_sidecar_unusable';

  /// Notices about the search (not errors), e.g. [relevanceNeedsPositions].
  final List<String> notices;

  /// A walk (any word, alternative or negative word) hit its expansion cap
  /// (2000 per segment): terms beyond it were not searched.
  final bool truncated;

  /// The index could not answer exactly and gave no hit (issue G-K1):
  /// [SearchOptions.declineOverCap] with a word over its cap, or a
  /// [SearchOptions.substring] word with no indexable term / no FM sidecar.
  /// The host reads the lines itself.
  final bool declined;

  /// The identity of the catalog order the hits' positions belong to (the
  /// index snapshot searched). Pass it as [SearchOptions.resumeStamp] with
  /// [SearchOptions.afterPosition] to resume safely (issue #12).
  final String orderStamp;

  static SearchInfo fromJson(Map<String, dynamic> j) => SearchInfo((j['notices'] as List).cast<String>(),
      truncated: j['truncated'] as bool, declined: (j['declined'] as bool?) ?? false, orderStamp: (j['order_stamp'] as String?) ?? '');
}

/// What a session's locate calls return for a passing hit (issues #14 / #23;
/// FtsLib `SnippetMatchMode`). The index is the engine's code.
enum SnippetMatchMode {
  /// The best window and its occurrences' marks (the default).
  bestWindow,

  /// The whole text (start 0, end its length) and the marks of EVERY full
  /// occurrence in it (the best window's occurrence rule).
  allMatches,
}

/// One occurrence found by [findAllMatches]: UTF-16 [start] and [length] in
/// the text, and the [term] ordinal (first-seen distinct query word).
final class TextMatch {
  const TextMatch(this.start, this.length, this.term);
  final int start;
  final int length;
  final int term;

  @override
  bool operator ==(Object other) =>
      other is TextMatch && other.start == start && other.length == length && other.term == term;

  @override
  int get hashCode => Object.hash(start, length, term);

  @override
  String toString() => '[$start+$length] #$term';
}

/// Find in an open text, no index or session (issues #14 / #23): every
/// occurrence of [words] (each normalized by the line scanner, its words in
/// order) in [text], with the engine's own word rules (HTML, entities, marks,
/// quotes). [phrase]: only runs of the words in order at consecutive
/// positions; [ignoreQuotes]: geresh / gershayim ignored; [matchMarks]: nikud
/// / te'amim must match as typed (by default both sides drop them).
List<TextMatch> findAllMatches(String text, List<String> words,
    {bool phrase = false, bool ignoreQuotes = false, bool matchMarks = false}) {
  if (text.isEmpty || words.isEmpty) return const [];
  final flags = (phrase ? 1 : 0) | (ignoreQuotes ? 2 : 0) | (matchMarks ? 4 : 0);
  final data = _u32(guard(() => se.Engine.callBinary({'op': 'find_all_matches', 'text': text, 'words': words, 'flags': flags})));
  return [for (var i = 0; i + 2 < data.length; i += 3) TextMatch(data[i], data[i + 1], data[i + 2])];
}

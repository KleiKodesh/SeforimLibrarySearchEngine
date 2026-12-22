/// Semantic search: SeforimSemanticSearch (Otzaria's semantic library, submodule
/// engine/SeforimSemanticSearch) through its C ABI (se_sss_*, engine/src/ffi.rs), in the same
/// native library as the full-text engine: open an installed set, search, similar lines,
/// nearest, highlights, embeddings, updates, compaction, verification. Results are the API's
/// own JSON. Import `package:otzaria_search/semantic_search.dart`.
library;

import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'models.dart';
import 'native.dart';

/// An error of a se_sss_* call, with the API's error kind.
class SemanticSearchException extends SeforimEngineException {
  SemanticSearchException(super.message, this.kind, this.detail);

  /// invalid, not_found, engine, update, io, network, rate_limited, insufficient_space,
  /// busy, onnx_runtime_unavailable, model_missing or cancelled.
  final String kind;

  /// The whole error object (`reset_at_unix` for rate_limited; `needed` / `available`
  /// for insufficient_space).
  final Map<String, Object?> detail;

  @override
  String toString() => 'SemanticSearchException($kind): $message';
}

typedef _P = Pointer<Void>;
typedef _S = Pointer<Utf8>;

final class _Sss {
  _Sss(this.n)
      : lastError = n.lib.lookupFunction<_S Function(), _S Function()>('se_sss_last_error'),
        cancelNew = n.lib.lookupFunction<_P Function(), _P Function()>('se_sss_cancel_new'),
        cancel = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_cancel'),
        cancelFree = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_cancel_free'),
        open = n.lib.lookupFunction<_P Function(Pointer<Uint8>, Size), _P Function(Pointer<Uint8>, int)>('se_sss_open'),
        close = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_close'),
        vectorsInfo = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size), _S Function(Pointer<Uint8>, int)>(
            'se_sss_vectors_info'),
        coverage = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size, _P), _S Function(Pointer<Uint8>, int, _P)>(
            'se_sss_coverage'),
        coveredBooks = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size, _P),
            _S Function(Pointer<Uint8>, int, _P)>('se_sss_covered_books'),
        coveredBooksStamp = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size), _S Function(Pointer<Uint8>, int)>(
            'se_sss_covered_books_stamp'),
        windowSpan = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size, Uint8), _S Function(Pointer<Uint8>, int, int)>(
            'se_sss_window_span'),
        libraryVersion = n.lib.lookupFunction<Int64 Function(_P), int Function(_P)>('se_sss_library_version'),
        info = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_info'),
        modelInfo = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_model_info'),
        reload = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_reload'),
        search = _req(n, 'se_sss_search'),
        similar = _req(n, 'se_sss_similar'),
        nearest = _req(n, 'se_sss_nearest'),
        embed = _req(n, 'se_sss_embed'),
        highlights = _req(n, 'se_sss_highlights'),
        compact = _req(n, 'se_sss_compact'),
        queryTokens = n.lib.lookupFunction<_S Function(_P, Pointer<Uint8>, Size), _S Function(_P, Pointer<Uint8>, int)>(
            'se_sss_query_tokens'),
        highlightsNow = n.lib.lookupFunction<_S Function(_P, Pointer<Uint8>, Size),
            _S Function(_P, Pointer<Uint8>, int)>('se_sss_highlights_now'),
        verify = n.lib.lookupFunction<_S Function(_P, _P), _S Function(_P, _P)>('se_sss_verify'),
        retirePrevious = n.lib.lookupFunction<_S Function(_P, _P), _S Function(_P, _P)>('se_sss_retire_previous'),
        updateStart = n.lib.lookupFunction<_P Function(Pointer<Uint8>, Size), _P Function(Pointer<Uint8>, int)>(
            'se_sss_update_start'),
        updateProgress = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_update_progress'),
        updateCancel = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_update_cancel'),
        updateWait = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_update_wait'),
        updateFree = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_update_free');

  static _S Function(_P, Pointer<Uint8>, int, _P) _req(SeforimNative n, String name) =>
      n.lib.lookupFunction<_S Function(_P, Pointer<Uint8>, Size, _P), _S Function(_P, Pointer<Uint8>, int, _P)>(name);

  final SeforimNative n;
  final _S Function() lastError;
  final _P Function() cancelNew;
  final void Function(_P) cancel, cancelFree, close, updateCancel, updateFree;
  final _P Function(Pointer<Uint8>, int) open, updateStart;
  final _S Function(Pointer<Uint8>, int) vectorsInfo, coveredBooksStamp;
  final _S Function(Pointer<Uint8>, int, _P) coverage, coveredBooks;
  final _S Function(Pointer<Uint8>, int, int) windowSpan;
  final int Function(_P) libraryVersion;
  final _S Function(_P) info, modelInfo, reload, updateProgress, updateWait;
  final _S Function(_P, Pointer<Uint8>, int, _P) search, similar, nearest, embed, highlights, compact;
  final _S Function(_P, Pointer<Uint8>, int) queryTokens, highlightsNow;
  final _S Function(_P, _P) verify, retirePrevious;

  static _Sss? _instance;
  static _Sss get instance => _instance ??= _Sss(SeforimNative.instance);

  SeforimEngineException error() {
    final p = lastError();
    if (p == nullptr) return n.error();
    final detail = (jsonDecode(p.toDartString()) as Map).cast<String, Object?>();
    return SemanticSearchException('${detail['message']}', '${detail['kind']}', detail);
  }

  Object? take(_S s) {
    if (s == nullptr) throw error();
    try {
      return jsonDecode(s.toDartString());
    } finally {
      n.stringFree(s.cast());
    }
  }

  /// Runs [f] with [s]'s UTF-8 bytes in native memory.
  T withBytes<T>(String s, T Function(Pointer<Uint8>, int) f) {
    final arena = Arena();
    try {
      final (p, len) = utf8Native(s, arena);
      return f(p, len);
    } finally {
      arena.releaseAll();
    }
  }

  T withJson<T>(Object? v, T Function(Pointer<Uint8>, int) f) => withBytes(jsonEncode(v), f);
}

Map<String, Object?> _map(Object? v) => (v as Map).cast<String, Object?>();

/// Cancels the calls it is passed to, from any isolate's thread; [dispose] when done.
final class SemanticCancelToken {
  SemanticCancelToken() : _p = _Sss.instance.cancelNew();
  _P _p;
  void cancel() => _Sss.instance.cancel(_p);
  void dispose() {
    _Sss.instance.cancelFree(_p);
    _p = nullptr;
  }
}

_P _tok(SemanticCancelToken? t) => t?._p ?? nullptr;

/// One line a search found: the host reads its text by ([bookId], [lineIndex]).
class SemanticHit {
  SemanticHit.fromJson(Map<String, Object?> j)
      : bookId = (j['book_id'] as num).toInt(),
        lineIndex = (j['line_index'] as num).toInt(),
        window = (j['window'] as num).toInt(),
        score = (j['score'] as num).toDouble();
  final int bookId, lineIndex, window;
  final double score;
}

/// A search's hits and how it ran.
class SemanticResult {
  SemanticResult.fromJson(Map<String, Object?> j)
      : hits = [for (final h in j['hits'] as List) SemanticHit.fromJson(_map(h))],
        generation = (j['generation'] as num).toInt(),
        semanticAvailable = j['semantic_available'] as bool,
        fallbackReason = j['fallback_reason'] as String?,
        latencyMs = (j['latency_ms'] as num).toInt();
  final List<SemanticHit> hits;
  final int generation, latencyMs;
  final bool semanticAvailable;
  final String? fallbackReason;
}

/// A span to mark, in UTF-16 units ([String] indices).
class SemanticHighlight {
  SemanticHighlight.fromJson(Map<String, Object?> j)
      : start = (j['start'] as num).toInt(),
        end = (j['end'] as num).toInt(),
        score = (j['score'] as num?)?.toDouble();
  final int start, end;
  final double? score;
}

/// The highlights ready now and the indexes still pending.
class QuickHighlights {
  QuickHighlights.fromJson(Map<String, Object?> j)
      : highlights = [for (final h in j['highlights'] as List) h == null ? null : SemanticHighlight.fromJson(_map(h))],
        pending = [for (final i in j['pending'] as List) (i as num).toInt()];
  final List<SemanticHighlight?> highlights;
  final List<int> pending;
}

/// An update check's progress.
class SemanticUpdateProgress {
  SemanticUpdateProgress.fromJson(Map<String, Object?> j)
      : state = j['state'] as String,
        phase = j['phase'] as String,
        currentVersion = (j['current_version'] as num?)?.toInt(),
        latestVersion = (j['latest_version'] as num?)?.toInt(),
        packagesTotal = (j['packages_total'] as num).toInt(),
        packagesDone = (j['packages_done'] as num).toInt(),
        bytesTotal = (j['bytes_total'] as num).toInt(),
        bytesDone = (j['bytes_done'] as num).toInt(),
        error = j['error'] as String?;

  /// running, done, failed or cancelled.
  final String state;

  /// index, download, install or finished.
  final String phase;
  final int? currentVersion, latestVersion;
  final int packagesTotal, packagesDone, bytesTotal, bytesDone;
  final String? error;
}

/// An update check running on its own native thread (`Engine::check_for_updates`).
final class SemanticUpdate {
  SemanticUpdate._(this._p);

  /// Starts a check: [libraryVersion] (and [libraryTag]) is the host's library, [catalogUrl]
  /// Otzaria's model catalogue, [apiBase] / [webBase] where the vectors releases are.
  factory SemanticUpdate.start({
    required String vectorsDir,
    required int libraryVersion,
    String? libraryTag,
    required String catalogUrl,
    required String apiBase,
    String? webBase,
    String? cachedReleases,
    List<Duration>? networkRetryDelays,
    Duration? busyRetryDelay,
    bool failWhenBusy = false,
  }) {
    final s = _Sss.instance;
    final p = s.withJson({
      'vectors_dir': vectorsDir,
      'library_version': libraryVersion,
      'library_tag': libraryTag,
      'catalog_url': catalogUrl,
      'api_base': apiBase,
      'web_base': webBase,
      'cached_releases': cachedReleases,
      if (networkRetryDelays != null) 'network_retry_delays_ms': [for (final d in networkRetryDelays) d.inMilliseconds],
      if (failWhenBusy) 'busy_retry_delay_ms': -1 else if (busyRetryDelay != null) 'busy_retry_delay_ms': busyRetryDelay.inMilliseconds,
    }, s.updateStart);
    if (p == nullptr) throw s.error();
    return SemanticUpdate._(p);
  }

  _P _p;

  SemanticUpdateProgress get progress => SemanticUpdateProgress.fromJson(_map(_Sss.instance.take(_Sss.instance.updateProgress(_p))));
  void cancel() => _Sss.instance.updateCancel(_p);

  /// Blocks until the check ends: its outcome (`UpdateOutcome` JSON), once.
  Map<String, Object?> wait() => _map(_Sss.instance.take(_Sss.instance.updateWait(_p)));

  /// Cancels a running check, waits for it, frees it.
  void dispose() {
    if (_p == nullptr) return;
    _Sss.instance.updateFree(_p);
    _p = nullptr;
  }
}

/// An installed SeforimSemanticSearch set, opened. [close] when done; calls block (run
/// them on a background isolate in an app).
final class SemanticEngine {
  SemanticEngine._(this._p);

  /// Opens the set installed in [vectorsDir]; [onnxRuntime] is the host's ONNX Runtime
  /// library (null: the engine's own lookup).
  factory SemanticEngine.open(String vectorsDir, {String? onnxRuntime, int? scanThreads}) {
    final s = _Sss.instance;
    final p = s.withJson({'vectors_dir': vectorsDir, 'onnx_runtime': onnxRuntime, 'scan_threads': scanThreads}, s.open);
    if (p == nullptr) throw s.error();
    return SemanticEngine._(p);
  }

  _P _p;
  _Sss get _s => _Sss.instance;

  _P get _handle => _p != nullptr ? _p : throw StateError('the semantic engine is closed');

  /// What [vectorsDir] holds without opening it (`VectorsInfo`), or null when nothing is.
  static Map<String, Object?>? vectorsInfo(String vectorsDir) {
    final s = _Sss.instance;
    final v = s.take(s.withBytes(vectorsDir, s.vectorsInfo));
    return v == null ? null : _map(v);
  }

  /// How much of the library the set at [vectorsDir] covers (`Coverage`).
  static Map<String, Object?> coverage(String vectorsDir, {SemanticCancelToken? cancel}) {
    final s = _Sss.instance;
    return _map(s.take(s.withBytes(vectorsDir, (p, l) => s.coverage(p, l, _tok(cancel)))));
  }

  /// The books the set at [vectorsDir] covers (`CoveredBooks`).
  static Map<String, Object?> coveredBooks(String vectorsDir, {SemanticCancelToken? cancel}) {
    final s = _Sss.instance;
    return _map(s.take(s.withBytes(vectorsDir, (p, l) => s.coveredBooks(p, l, _tok(cancel)))));
  }

  /// A cheap stamp of [coveredBooks]'s answer, or null.
  static String? coveredBooksStamp(String vectorsDir) {
    final s = _Sss.instance;
    return s.take(s.withBytes(vectorsDir, s.coveredBooksStamp)) as String?;
  }

  /// The span of [window] in [text] (UTF-16 units), or null.
  static (int, int)? windowSpan(String text, int window) {
    final s = _Sss.instance;
    final v = s.take(s.withBytes(text, (p, l) => s.windowSpan(p, l, window)));
    if (v == null) return null;
    final m = _map(v);
    return ((m['start'] as num).toInt(), (m['end'] as num).toInt());
  }

  int get libraryVersion {
    final v = _s.libraryVersion(_p);
    if (v < 0) throw _s.error();
    return v;
  }

  /// `Info` of the open set.
  Map<String, Object?> get info => _map(_s.take(_s.info(_p)));

  /// `ModelInfo` of the query model.
  Map<String, Object?> get modelInfo => _map(_s.take(_s.modelInfo(_p)));

  /// Takes up a newer installed generation (`ReloadResult`).
  Map<String, Object?> reload() => _map(_s.take(_s.reload(_p)));

  SemanticResult search(String query, {int k = 20, int offset = 0, List<int>? books, SemanticCancelToken? cancel}) =>
      SemanticResult.fromJson(_map(_s.take(_s.withJson(
          {'query': query, 'k': k, 'offset': offset, 'books': books}, (p, l) => _s.search(_p, p, l, _tok(cancel))))));

  SemanticResult similar(int bookId, int lineIndex, {int k = 20, List<int>? books, SemanticCancelToken? cancel}) =>
      SemanticResult.fromJson(_map(_s.take(_s.withJson({'book_id': bookId, 'line_index': lineIndex, 'k': k, 'books': books},
          (p, l) => _s.similar(_p, p, l, _tok(cancel))))));

  /// Nearest lines to points: [request] is a `NearestRequest` (`points`, `top_k`, `books`,
  /// `exclude`, `min_score`, `pool` "Best" / "PerPoint", `max_candidates`, `rescore`);
  /// returns its `NearestResponse`.
  Map<String, Object?> nearest(Map<String, Object?> request, {SemanticCancelToken? cancel}) =>
      _map(_s.take(_s.withJson(request, (p, l) => _s.nearest(_p, p, l, _tok(cancel)))));

  List<List<double>> embed(List<String> texts, {bool asPassage = false, SemanticCancelToken? cancel}) => [
        for (final v in _s.take(_s.withJson({'texts': texts, 'as_passage': asPassage},
            (p, l) => _s.embed(_p, p, l, _tok(cancel)))) as List)
          [for (final x in v as List) (x as num).toDouble()]
      ];

  /// Each text's length as a query, in model tokens (`QueryTokens`).
  Map<String, Object?> queryTokens(List<String> texts) =>
      _map(_s.take(_s.withJson({'texts': texts}, (p, l) => _s.queryTokens(_p, p, l))));

  List<SemanticHighlight?> highlights(String query, List<String> texts, {SemanticCancelToken? cancel}) => [
        for (final h in _s.take(_s.withJson({'query': query, 'texts': texts},
            (p, l) => _s.highlights(_p, p, l, _tok(cancel)))) as List)
          h == null ? null : SemanticHighlight.fromJson(_map(h))
      ];

  QuickHighlights highlightsNow(String query, List<String> texts) => QuickHighlights.fromJson(
      _map(_s.take(_s.withJson({'query': query, 'texts': texts}, (p, l) => _s.highlightsNow(_p, p, l)))));

  /// Compacts when [policy] (a `CompactPolicy`, empty = defaults) says so (`CompactResult`).
  Map<String, Object?> compact({Map<String, Object?> policy = const {}, SemanticCancelToken? cancel}) =>
      _map(_s.take(_s.withJson(policy, (p, l) => _s.compact(_p, p, l, _tok(cancel)))));

  /// Checks every byte of the set (`VerifyResult`).
  Map<String, Object?> verify({SemanticCancelToken? cancel}) => _map(_s.take(_s.verify(_p, _tok(cancel))));

  /// Removes the generation before the open one (`RetireResult`).
  Map<String, Object?> retirePrevious({SemanticCancelToken? cancel}) =>
      _map(_s.take(_s.retirePrevious(_p, _tok(cancel))));

  void close() {
    if (_p == nullptr) return;
    _s.close(_p);
    _p = nullptr;
  }
}


// ── Hybrid search ───────────────────────────────────────────────────────

/// Which sides a hybrid search takes its lines from.
enum HybridMode { hybrid, lexical, semantic }

/// Grouping of a hybrid list: the lines of one section, or of the same text, as one hit.
enum HybridGrouping { none, sameSection, identicalText }

/// The order of a hybrid list: by the fused score, or by book ([HybridSearchRequest.bookOrder]) then line.
enum HybridOrder { relevance, books }

/// Which side found a line.
enum HybridSource { both, lexical, semantic }

/// A user's mark on a result line: the semantic side's query moves toward the lines marked
/// relevant and away from the others (Otzaria's votes).
class HybridVote {
  const HybridVote(this.text, {required this.relevant});

  /// The marked line's text.
  final String text;
  final bool relevant;
}

/// One hybrid search ([SeforimIndexHybrid.hybridSearch]): the full-text search, the semantic
/// query, and how the one list is ranked and paged.
class HybridSearchRequest {
  const HybridSearchRequest({
    this.fullText,
    required this.query,
    this.k = 20,
    this.offset = 0,
    this.books,
    this.mode = HybridMode.hybrid,
    this.grouping = HybridGrouping.none,
    this.profile,
    this.ranking,
    this.votes = const [],
    this.lineIndexColumn,
    this.sectionColumn,
    this.lineHashColumn,
    this.textColumn,
    this.lexicalPool,
    this.order = HybridOrder.relevance,
    this.bookOrder,
  });

  /// The full-text side, as for [SeforimIndex.search] (exact or fuzzy words, books). Null:
  /// semantic mode only.
  final SearchOptions? fullText;

  /// The text the semantic side embeds.
  final String query;

  /// Hits in the page (1..1000) and hits skipped (the next page).
  final int k, offset;

  /// Books the semantic side may answer from; null = [fullText]'s books.
  final List<int>? books;
  final HybridMode mode;
  final HybridGrouping grouping;

  /// The ranking preset: `Fast`, `Balanced` (null) or `Best`.
  final String? profile;

  /// Every ranking parameter (a RankingProfile object), in place of [profile].
  final Map<String, Object?>? ranking;
  final List<HybridVote> votes;

  /// Optional number column holding each line's index in its book. Null: the line's catalog
  /// position less its book's first position (positions are dense per book in line order, as
  /// the library build and per-book updates write them).
  final String? lineIndexColumn;

  /// Optional number columns: the line's section (section bonus, same-section grouping) and a
  /// hash of its text (duplicates, identical-text grouping).
  final String? sectionColumn, lineHashColumn;

  /// Optional stored text column: the line's text (phrase and rare-word bonuses).
  final String? textColumn;

  /// Full-text lines handed to the ranking; null = offset + 2k (10,000 at most).
  final int? lexicalPool;
  final HybridOrder order;

  /// Book ids in the order [HybridOrder.books] shows them (the catalogue or generation
  /// order); books not listed come after.
  final List<int>? bookOrder;

  Map<String, Object?> toJson() => {
        if (fullText != null) 'full_text': fullText!.toJson(),
        'semantic': {
          'query': query,
          'k': k,
          'offset': offset,
          if (books != null) 'books': books,
          'mode': mode.name,
          if (grouping != HybridGrouping.none)
            'grouping': grouping == HybridGrouping.sameSection ? 'same_section' : 'identical_text',
          if (profile != null) 'profile': profile,
          if (ranking != null) 'ranking': ranking,
          'votes': [for (final v in votes) {'text': v.text, 'relevant': v.relevant}],
        },
        'columns': {
          if (lineIndexColumn != null) 'line_index': lineIndexColumn,
          if (sectionColumn != null) 'section': sectionColumn,
          if (lineHashColumn != null) 'line_hash': lineHashColumn,
          if (textColumn != null) 'text': textColumn,
        },
        if (lexicalPool != null) 'lexical_pool': lexicalPool,
        if (order == HybridOrder.books) 'order': 'books',
        if (bookOrder != null) 'book_order': bookOrder,
      };
}

/// A line of a hybrid list: the host reads its text by ([bookId], [lineIndex]).
class HybridHit {
  HybridHit.fromJson(Map<String, Object?> j)
      : bookId = (j['book_id'] as num).toInt(),
        lineIndex = (j['line_index'] as num).toInt(),
        lineId = (j['line_id'] as num?)?.toInt(),
        source = HybridSource.values.byName(j['source'] as String),
        score = (j['score'] as num).toDouble(),
        lexicalScore = (j['lexical_score'] as num?)?.toDouble(),
        semanticScore = (j['semantic_score'] as num?)?.toDouble(),
        window = (j['window'] as num?)?.toInt(),
        mergedCount = (j['merged_count'] as num).toInt(),
        merged = [
          for (final m in j['merged'] as List)
            (bookId: ((m as Map)['book_id'] as num).toInt(), lineIndex: (m['line_index'] as num).toInt())
        ];
  final int bookId, lineIndex;

  /// The full-text side's line id, when it found the line.
  final int? lineId;
  final HybridSource source;

  /// The fused score the list is ranked by.
  final double score;
  final double? lexicalScore, semanticScore;

  /// The window whose vector matched, when the semantic side found the line.
  final int? window;

  /// Lines this hit stands for under grouping, itself included.
  final int mergedCount;

  /// The other lines grouped under it.
  final List<({int bookId, int lineIndex})> merged;
}

/// What a hybrid search found: one page of the ranked list and its counts.
class HybridSearchResult {
  HybridSearchResult.fromJson(Map<String, Object?> j)
      : hits = [for (final h in j['hits'] as List) HybridHit.fromJson(_map(h))],
        total = (j['total'] as num).toInt(),
        groupCount = (j['group_count'] as num?)?.toInt(),
        mode = HybridMode.values.byName(j['mode'] as String),
        semanticAvailable = j['semantic_available'] as bool,
        fallbackReason = j['fallback_reason'] as String?,
        generation = (j['generation'] as num).toInt(),
        fullTextTotal = (j['fulltext_total'] as num).toInt(),
        fullTextCandidates = (j['fulltext_candidates'] as num).toInt(),
        orderTruncated = j['order_truncated'] as bool,
        latencyMs = (j['latency_ms'] as num).toInt();
  final List<HybridHit> hits;

  /// Lines in the whole ranked list (under grouping, the grouped lines).
  final int total;

  /// Groups in the whole list, under grouping.
  final int? groupCount;

  /// The mode that ran: lexical when the semantic side could not serve a hybrid search.
  final HybridMode mode;
  final bool semanticAvailable;
  final String? fallbackReason;
  final int generation;

  /// Every line the full-text search matched, and those handed to the ranking.
  final int fullTextTotal, fullTextCandidates;

  /// [HybridOrder.books]: the list was longer than the part ordered (1000 lines).
  final bool orderTruncated;
  final int latencyMs;

  /// More hits after this page, which started at [offset].
  bool hasMore(int offset) => offset + hits.length < (groupCount ?? total);
}

typedef _HybridC = Pointer<Utf8> Function(_P, _P, Pointer<Uint8>, Size, _P);
typedef _HybridDart = Pointer<Utf8> Function(_P, _P, Pointer<Uint8>, int, _P);
final _HybridDart _hybridSearch = SeforimNative.instance.lib.lookupFunction<_HybridC, _HybridDart>('se_hybrid_search');

/// Hybrid search on a line index.
extension SeforimIndexHybrid on SeforimIndex {
  /// The full-text search on this index and the semantic search on [vectors] (null = none:
  /// the full-text lines alone, ranked the same way), one ranked page of both. [cancel] stops
  /// both sides ([SearchCancelledException]). Blocks: run it on a background isolate in an app.
  HybridSearchResult hybridSearch(HybridSearchRequest request, {SemanticEngine? vectors, SearchCancelToken? cancel}) {
    final engine = vectors == null ? nullptr : vectors._handle;
    final json = using((a) {
      final (p, len) = utf8Native(jsonEncode(request.toJson()), a);
      return SeforimNative.instance.takeString(_hybridSearch(handle, engine, p, len, cancel?.handle ?? nullptr));
    });
    return HybridSearchResult.fromJson(_map(jsonDecode(json)));
  }
}

// Thin Dart API over SeforimSemanticSearch's C ABI (se_sss_*, engine/semantic-ffi), in the
// same native library as the full-text engine. Kept in its own folder; import it with
// `package:seforim_search/seforim_semantic_search.dart`. Results are the API's own JSON.

import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import '../index.dart' show SeforimIndex, SearchCancelToken;
import '../models.dart' show SearchOptions;
import '../native.dart';

part 'combined.dart';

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
        updateFree = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_update_free'),
        combinedSearch = n.lib.lookupFunction<
            _P Function(_P, Pointer<Uint8>, Size, _P, Pointer<Uint8>, Size, _P, _P),
            _P Function(_P, Pointer<Uint8>, int, _P, Pointer<Uint8>, int, _P, _P)>('se_sss_combined_search'),
        combinedNeedLines = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_combined_need_lines'),
        combinedAddLines = n.lib.lookupFunction<Int32 Function(_P, Pointer<Uint8>, Size), int Function(_P, Pointer<Uint8>, int)>(
            'se_sss_combined_add_lines'),
        combinedPage = n.lib.lookupFunction<_S Function(_P, Uint64, Uint64), _S Function(_P, int, int)>('se_sss_combined_page'),
        combinedFree = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_combined_free');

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
  final _P Function(_P, Pointer<Uint8>, int, _P, Pointer<Uint8>, int, _P, _P) combinedSearch;
  final _S Function(_P) combinedNeedLines;
  final int Function(_P, Pointer<Uint8>, int) combinedAddLines;
  final _S Function(_P, int, int) combinedPage;
  final void Function(_P) combinedFree;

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

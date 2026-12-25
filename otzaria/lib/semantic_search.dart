/// Semantic search: SeforimSemanticSearch (Otzaria's semantic library, submodule
/// engine/SeforimSemanticSearch) through its C ABI (se_sss_*, engine/src/ffi.rs), in the same
/// native library as the full-text engine: open an installed set, search, similar lines,
/// nearest, highlights, embeddings, updates (through the host's own HTTP, check-only, from a
/// mirror folder or a folder of release files), the query model with no set, compaction,
/// verification. Results are typed (the rarer maintenance results stay the API's JSON).
/// Import `package:otzaria_search/semantic_search.dart`.
library;

import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'models.dart';
import 'native.dart';

/// An error of a se_sss_* call, with the API's error kind.
class SemanticSearchException extends SeforimEngineException {
  SemanticSearchException(super.message, this.kind, this.detail)
      : super(
            errorKind: switch (kind) {
              'busy' => EngineErrorKind.busy,
              'cancelled' => EngineErrorKind.cancelled,
              _ => EngineErrorKind.other,
            });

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
        windowPassages = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size), _S Function(Pointer<Uint8>, int)>(
            'se_sss_window_passages'),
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
        relocate = n.lib.lookupFunction<_S Function(_P, Pointer<Uint8>, Size),
            _S Function(_P, Pointer<Uint8>, int)>('se_sss_relocate'),
        verify = n.lib.lookupFunction<_S Function(_P, _P), _S Function(_P, _P)>('se_sss_verify'),
        retirePrevious = n.lib.lookupFunction<_S Function(_P, _P), _S Function(_P, _P)>('se_sss_retire_previous'),
        updateStart = n.lib.lookupFunction<_P Function(Pointer<Uint8>, Size), _P Function(Pointer<Uint8>, int)>(
            'se_sss_update_start'),
        updateProgress = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_update_progress'),
        updateCancel = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_update_cancel'),
        updateWait = n.lib.lookupFunction<_S Function(_P), _S Function(_P)>('se_sss_update_wait'),
        updateFree = n.lib.lookupFunction<Void Function(_P), void Function(_P)>('se_sss_update_free'),
        httpNext = n.lib.lookupFunction<_S Function(_P, Uint32), _S Function(_P, int)>('se_sss_http_next'),
        httpHead = n.lib.lookupFunction<Int32 Function(_P, Uint64, Uint16, Pointer<Uint8>, Size),
            int Function(_P, int, int, Pointer<Uint8>, int)>('se_sss_http_head'),
        httpBody = n.lib.lookupFunction<Int32 Function(_P, Uint64, Pointer<Uint8>, Size, Uint32),
            int Function(_P, int, Pointer<Uint8>, int, int)>('se_sss_http_body'),
        httpEnd = n.lib.lookupFunction<Int32 Function(_P, Uint64, Pointer<Uint8>, Size),
            int Function(_P, int, Pointer<Uint8>, int)>('se_sss_http_end'),
        vectorsFormat = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size), _S Function(Pointer<Uint8>, int)>(
            'se_sss_vectors_format'),
        modelCheck = n.lib.lookupFunction<_S Function(Pointer<Uint8>, Size, _P), _S Function(Pointer<Uint8>, int, _P)>(
            'se_sss_model_check');

  static _S Function(_P, Pointer<Uint8>, int, _P) _req(SeforimNative n, String name) =>
      n.lib.lookupFunction<_S Function(_P, Pointer<Uint8>, Size, _P), _S Function(_P, Pointer<Uint8>, int, _P)>(name);

  final SeforimNative n;
  final _S Function() lastError;
  final _P Function() cancelNew;
  final void Function(_P) cancel, cancelFree, close, updateCancel, updateFree;
  final _P Function(Pointer<Uint8>, int) open, updateStart;
  final _S Function(Pointer<Uint8>, int) vectorsInfo, coveredBooksStamp, vectorsFormat, windowPassages;
  final _S Function(Pointer<Uint8>, int, _P) coverage, coveredBooks, modelCheck;
  final _S Function(_P, int) httpNext;
  final int Function(_P, int, int, Pointer<Uint8>, int) httpHead;
  final int Function(_P, int, Pointer<Uint8>, int, int) httpBody;
  final int Function(_P, int, Pointer<Uint8>, int) httpEnd;
  final _S Function(Pointer<Uint8>, int, int) windowSpan;
  final int Function(_P) libraryVersion;
  final _S Function(_P) info, modelInfo, reload, updateProgress, updateWait;
  final _S Function(_P, Pointer<Uint8>, int, _P) search, similar, nearest, embed, highlights, compact;
  final _S Function(_P, Pointer<Uint8>, int) queryTokens, highlightsNow, relocate;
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
  SemanticCancelToken()
      : _p = _Sss.instance.cancelNew(),
        _owned = true;

  /// The token at [address] (another isolate's [SemanticCancelToken.address]), not owned: the
  /// owner keeps it alive while it is used here, and [dispose] of this one frees nothing.
  SemanticCancelToken.borrowed(int address)
      : _p = Pointer.fromAddress(address),
        _owned = false;

  _P _p;
  final bool _owned;

  /// The native address, for [SemanticCancelToken.borrowed] on another isolate (a worker)
  /// while this token is alive.
  int get address => _p.address;

  void cancel() => _Sss.instance.cancel(_p);
  void dispose() {
    if (_owned && _p != nullptr) _Sss.instance.cancelFree(_p);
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

int? _optInt(Object? v) => (v as num?)?.toInt();
int _int(Object? v) => (v as num).toInt();

/// A licence or notice file of the query model, as its authors wrote it.
class SemanticLicenseText {
  SemanticLicenseText.fromJson(Map<String, Object?> j)
      : file = j['file'] as String,
        text = j['text'] as String;
  final String file, text;
}

/// What an open engine holds (`Info`).
class SemanticInfo {
  SemanticInfo.fromJson(Map<String, Object?> j)
      : vectorsDir = j['vectors_dir'] as String,
        generation = _int(j['generation']),
        libraryVersion = _int(j['library_version']),
        libraryReleaseTag = j['library_release_tag'] as String,
        setBooks = _int(j['set_books']),
        segments = _int(j['segments']),
        slotsLive = _int(j['slots_live']),
        slotsDead = _int(j['slots_dead']),
        bytesOnDisk = _int(j['bytes_on_disk']),
        needsCompaction = j['needs_compaction'] as bool,
        recoveredFromPrevious = j['recovered_from_previous'] as bool,
        identityDigest = j['identity_digest'] as String,
        modelFamily = j['model_family'] as String,
        embeddingDim = _int(j['embedding_dim']),
        modelLoaded = j['model_loaded'] as bool,
        embeddingBackend = j['embedding_backend'] as String?;
  final String vectorsDir, libraryReleaseTag, identityDigest;

  /// The model family, as `repository@revision`.
  final String modelFamily;
  final int generation, libraryVersion, segments, slotsLive, slotsDead, bytesOnDisk, embeddingDim;

  /// Books the key file of the open generation holds.
  final int setBooks;
  final bool needsCompaction, recoveredFromPrevious, modelLoaded;
  final String? embeddingBackend;
}

/// The query model an engine opened, with its licence (`ModelInfo`).
class SemanticModelInfo {
  SemanticModelInfo.fromJson(Map<String, Object?> j)
      : familyId = j['family_id'] as String,
        tokenizerChecksum = j['tokenizer_checksum'] as String,
        checksum = j['checksum'] as String,
        quantization = j['quantization'] as String,
        embeddingDim = _int(j['embedding_dim']),
        graph = j['graph'] as String,
        license = [for (final l in (j['license'] as List?) ?? const []) SemanticLicenseText.fromJson(_map(l))];
  final String familyId, tokenizerChecksum;

  /// The package checksum (`otzaria-onnx-package-v1`).
  final String checksum;

  /// `int8` or `fp32`.
  final String quantization;
  final int embeddingDim;

  /// The ONNX graph the engine runs.
  final String graph;
  final List<SemanticLicenseText> license;
}

/// What a set directory holds, read without opening it (`VectorsInfo`).
class SemanticVectorsInfo {
  SemanticVectorsInfo.fromJson(Map<String, Object?> j)
      : format = j['format'] as String,
        generation = _int(j['generation']),
        libraryVersion = _int(j['library_version']),
        libraryReleaseTag = j['library_release_tag'] as String,
        segments = _int(j['segments']),
        slotsLive = _int(j['slots_live']),
        bytesOnDisk = _int(j['bytes_on_disk']),
        needsCompaction = j['needs_compaction'] as bool,
        modelFamily = j['model_family'] as String,
        modelsInstalled = [for (final m in j['models_installed'] as List) m as String];

  /// `keyed`: the set this engine opens; `oxv`: Otzaria's earlier format, which it does not
  /// open (an update replaces it).
  final String format;
  final int generation, libraryVersion, segments, slotsLive, bytesOnDisk;
  final String libraryReleaseTag, modelFamily;
  final bool needsCompaction;

  /// The precisions of the installed models the set accepts; empty when it needs a model.
  final List<String> modelsInstalled;
}

/// How much of the library a set covers (`Coverage`).
class SemanticCoverage {
  SemanticCoverage.fromJson(Map<String, Object?> j)
      : liveKeyedLines = _int(j['live_keyed_lines']),
        coveredLines = _int(j['covered_lines']),
        booksLive = _int(j['books_live']),
        booksCovered = _int(j['books_covered']),
        vectorsLibraryVersion = _int(j['vectors_library_version']),
        ratio = (j['ratio'] as num).toDouble();

  /// Lines the recipe embeds.
  final int liveKeyedLines;
  final int coveredLines, booksLive, booksCovered, vectorsLibraryVersion;

  /// `coveredLines / liveKeyedLines`, or 0.
  final double ratio;
}

/// The books a set covers, and the state of the set the answer is for (`CoveredBooks`).
class SemanticCoveredBooks {
  SemanticCoveredBooks.fromJson(Map<String, Object?> j)
      : bookIds = [for (final id in j['book_ids'] as List) _int(id)],
        setKey = j['set_key'] as String,
        generation = _int(j['generation']),
        vectorsLibraryVersion = _int(j['vectors_library_version']),
        recoveredFromPrevious = j['recovered_from_previous'] as bool;
  final List<int> bookIds;

  /// Compare for equality only.
  final String setKey;
  final int generation, vectorsLibraryVersion;
  final bool recoveredFromPrevious;
}

/// A release an update installed (or a check-only update would install).
class SemanticPlannedRelease {
  SemanticPlannedRelease.fromJson(Map<String, Object?> j)
      : releaseTag = j['release_tag'] as String,
        from = _optInt(j['from']),
        to = _int(j['to']),
        bytes = _int(j['bytes']),
        retrain = j['retrain'] as String?;
  final String releaseTag;

  /// The library version a delta starts from; null for a base.
  final int? from;
  final int to, bytes;
  final String? retrain;
}

/// The query model an update left installed.
class SemanticModelOutcome {
  SemanticModelOutcome.fromJson(Map<String, Object?> j)
      : label = j['label'] as String,
        familyId = j['family_id'] as String,
        quantization = j['quantization'] as String,
        checksum = j['checksum'] as String,
        downloaded = j['downloaded'] as bool;

  /// The catalogue's name for it, to show the user.
  final String label;
  final String familyId, quantization, checksum;

  /// Downloaded by this update: an open engine opens again to use it.
  final bool downloaded;
}

/// What a check-only update would download, for a consent step ("update available, N MB").
class SemanticUpdatePlan {
  SemanticUpdatePlan.fromJson(Map<String, Object?> j)
      : releases = [for (final r in j['releases'] as List) SemanticPlannedRelease.fromJson(_map(r))],
        bytes = _int(j['bytes']),
        modelBytes = _int(j['model_bytes']),
        modelLabel = j['model_label'] as String;

  /// The releases the update would install, in order (a base, or a chain of deltas).
  final List<SemanticPlannedRelease> releases;

  /// Bytes the update would download: the model's missing files and the releases'.
  final int bytes;

  /// Of those, the model's (0 when the model it needs is installed).
  final int modelBytes;

  /// The catalogue's name of the model the vectors need, to show the user.
  final String modelLabel;
}

/// What an update did (`UpdateOutcome`).
class SemanticUpdateOutcome {
  SemanticUpdateOutcome.fromJson(Map<String, Object?> j)
      : updated = j['updated'] as bool,
        from = _optInt(j['from']),
        to = _optInt(j['to']),
        packages = [for (final p in j['packages'] as List) SemanticPlannedRelease.fromJson(_map(p))],
        downloadedBytes = _int(j['downloaded_bytes']),
        unpublishedVersion = _optInt(j['unpublished_version']),
        model = j['model'] == null ? null : SemanticModelOutcome.fromJson(_map(j['model'])),
        plan = j['plan'] == null ? null : SemanticUpdatePlan.fromJson(_map(j['plan']));

  /// Whether a release was installed.
  final bool updated;
  final int? from, to;
  final List<SemanticPlannedRelease> packages;
  final int downloadedBytes;

  /// The host's version, when no vectors are published for it yet.
  final int? unpublishedVersion;
  final SemanticModelOutcome? model;

  /// A check-only update's plan, when it would download anything; null when up to date or
  /// nothing is published for the host's version.
  final SemanticUpdatePlan? plan;
}

/// A query model loaded and run with no vector set ([SemanticEngine.modelCheck]).
class SemanticModelCheck {
  SemanticModelCheck.fromJson(Map<String, Object?> j)
      : familyId = j['family_id'] as String,
        checksum = j['checksum'] as String,
        quantization = j['quantization'] as String,
        tokenizerChecksum = j['tokenizer_checksum'] as String,
        embeddingDim = _int(j['embedding_dim']),
        graph = j['graph'] as String,
        backend = j['backend'] as String?,
        norm = (j['norm'] as num).toDouble(),
        loadMs = _int(j['load_ms']),
        embedMs = _int(j['embed_ms']);
  final String familyId, checksum, quantization, tokenizerChecksum, graph;
  final int embeddingDim, loadMs, embedMs;

  /// The embedding backend that ran (`onnx` in a release build).
  final String? backend;

  /// The query vector's norm: 1 for a good vector.
  final double norm;
}

/// One `line_note` row of a book, for [SemanticEngine.relocate] and [SemanticEngine.windowPassages].
class SemanticBookNote {
  const SemanticBookNote(this.lineIndex, this.charPos, this.hasMarker, this.body);
  final int lineIndex;

  /// `line_note.charPos`; null when NULL.
  final int? charPos;
  final bool hasMarker;

  /// The body, decoded.
  final String body;

  Map<String, Object?> toJson() =>
      {'line_index': lineIndex, 'char_pos': charPos, 'has_marker': hasMarker, 'body': body};
}

/// A hit's line for [SemanticEngine.windowPassages]: its stored row (`line.content`, decoded), its
/// `line_note` rows (`noteIndex` order; their `lineIndex` is not read) and the hit's window.
typedef SemanticWindowLine = ({String row, List<SemanticBookNote> notes, int window});

/// A request an update asks the host to send (`hostHttp`).
class SemanticHttpRequest {
  SemanticHttpRequest.fromJson(Map<String, Object?> j)
      : id = _int(j['id']),
        method = j['method'] as String,
        url = j['url'] as String,
        headers = [for (final h in j['headers'] as List) ((h as List)[0] as String, h[1] as String)],
        followRedirects = j['follow_redirects'] as bool,
        timeout = j['timeout_ms'] == null ? null : Duration(milliseconds: _int(j['timeout_ms']));
  final int id;

  /// `GET` or `HEAD`.
  final String method;
  final String url;
  final List<(String, String)> headers;
  final bool followRedirects;

  /// The whole call's ceiling; null for a download (it runs as long as bytes come).
  final Duration? timeout;
}

/// What the update did with body bytes the host sent.
enum SemanticBodyResult {
  /// Taken.
  taken,

  /// The update no longer wants this response: stop sending it.
  gone,

  /// The update's buffer stayed full for the wait: send the same bytes again.
  full,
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

/// An update running on its own native thread (`Engine::check_for_updates`): poll [progress],
/// [cancel], then [wait]. With `hostHttp`, [serveHttp] sends its requests first.
final class SemanticUpdate {
  SemanticUpdate._(this._p);

  /// Starts an update: [libraryVersion] (and [libraryTag]) is the host's library, [catalogUrl]
  /// Otzaria's model catalogue, [apiBase] / [webBase] where the vectors releases are.
  /// [hostHttp]: the host sends every request ([serveHttp], or [nextHttpRequest] and the rest):
  /// its own HTTP stack, proxy, certificates. [localSource] (with [hostHttp]): the host answers
  /// from a local source: no page probe, no timeouts, no retries. [checkOnly]: stop before the
  /// first download; [wait]'s outcome has the [SemanticUpdateOutcome.plan] (releases, bytes),
  /// nothing downloaded or installed. [mirrorDir]: install from a mirror folder the user has
  /// (Otzaria's update mirror, `otzaria-mirror-api.json` at its root), never the network; not
  /// with [hostHttp].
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
    bool hostHttp = false,
    bool localSource = false,
    bool checkOnly = false,
    String? mirrorDir,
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
      'host_http': hostHttp,
      'local_source': localSource,
      'check_only': checkOnly,
      'mirror_dir': mirrorDir,
    }, s.updateStart);
    if (p == nullptr) throw s.error();
    return SemanticUpdate._(p);
  }

  _P _p;

  SemanticUpdateProgress get progress => SemanticUpdateProgress.fromJson(_map(_Sss.instance.take(_Sss.instance.updateProgress(_p))));
  void cancel() => _Sss.instance.updateCancel(_p);

  /// Blocks until the update ends: its outcome (with `checkOnly`, its plan), once.
  SemanticUpdateOutcome wait() =>
      SemanticUpdateOutcome.fromJson(_map(_Sss.instance.take(_Sss.instance.updateWait(_p))));

  static int _ms(Duration d) => d.inMilliseconds.clamp(0, 0xFFFFFFFF);

  /// The next request the update needs sent (`hostHttp`), waiting up to [wait] (blocking);
  /// null when none came.
  SemanticHttpRequest? nextHttpRequest({Duration wait = Duration.zero}) {
    final s = _Sss.instance;
    final v = s.take(s.httpNext(_p, _ms(wait)));
    return v == null ? null : SemanticHttpRequest.fromJson(_map(v));
  }

  /// The response to request [id]: its status and headers. False: the update no longer wants
  /// it (send nothing more).
  bool respondHttp(int id, int status, List<(String, String)> headers) {
    final s = _Sss.instance;
    final code = s.withJson([for (final (n, v) in headers) [n, v]], (p, l) => s.httpHead(_p, id, status, p, l));
    if (code < 0) throw s.error();
    return code == 0;
  }

  /// The next bytes of request [id]'s body, in order; waits (blocking) up to [wait] while the
  /// update's buffer is full.
  SemanticBodyResult sendHttpBody(int id, Uint8List bytes, {Duration wait = Duration.zero}) {
    final s = _Sss.instance;
    final buffer = calloc<Uint8>(bytes.isEmpty ? 1 : bytes.length);
    try {
      buffer.asTypedList(bytes.length).setAll(0, bytes);
      final code = s.httpBody(_p, id, buffer, bytes.length, _ms(wait));
      if (code < 0) throw s.error();
      return switch (code) { 0 => SemanticBodyResult.taken, 1 => SemanticBodyResult.gone, _ => SemanticBodyResult.full };
    } finally {
      calloc.free(buffer);
    }
  }

  /// Ends request [id]: [error] null when the body is complete, else why the call failed
  /// (before the response or within the body). False: the update no longer wanted it.
  bool endHttp(int id, [String? error]) {
    final s = _Sss.instance;
    final code = s.withBytes(error ?? '', (p, l) => s.httpEnd(_p, id, p, l));
    if (code < 0) throw s.error();
    return code == 0;
  }

  /// Sends the update's requests through [client] (the host's own HTTP stack) until the update
  /// ends; then call [wait]. [mapUrl] rewrites each URL before it is sent (a mirror's or a
  /// stand-in's address). Requests go one at a time, as the update sends them.
  Future<void> serveHttp(HttpClient client, {Uri Function(Uri url)? mapUrl}) async {
    while (true) {
      final request = nextHttpRequest();
      if (request == null) {
        if (progress.state != 'running') return;
        await Future<void>.delayed(const Duration(milliseconds: 20));
        continue;
      }
      await _send(client, request, mapUrl);
    }
  }

  Future<void> _send(HttpClient client, SemanticHttpRequest request, Uri Function(Uri url)? mapUrl) async {
    try {
      final url = Uri.parse(request.url);
      Future<void> call() async {
        final sent = await client.openUrl(request.method, mapUrl == null ? url : mapUrl(url));
        sent.followRedirects = request.followRedirects;
        for (final (name, value) in request.headers) {
          sent.headers.set(name, value);
        }
        final response = await sent.close();
        final headers = <(String, String)>[];
        response.headers.forEach((name, values) => headers.add((name, values.join(', '))));
        if (!respondHttp(request.id, response.statusCode, headers)) {
          await response.drain<void>();
          return;
        }
        await for (final chunk in response) {
          final bytes = chunk is Uint8List ? chunk : Uint8List.fromList(chunk);
          var sentBody = sendHttpBody(request.id, bytes);
          while (sentBody == SemanticBodyResult.full) {
            await Future<void>.delayed(const Duration(milliseconds: 5));
            sentBody = sendHttpBody(request.id, bytes);
          }
          if (sentBody == SemanticBodyResult.gone) return;
        }
        endHttp(request.id);
      }

      final timeout = request.timeout;
      await (timeout == null ? call() : call().timeout(timeout));
    } on SemanticSearchException {
      rethrow;
    } catch (e) {
      endHttp(request.id, '$e');
    }
  }

  /// Cancels a running update, waits for it, frees it. Not while [serveHttp] runs.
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

  /// What [vectorsDir] holds without opening it, or null when nothing is installed. Otzaria's
  /// earlier format reads as format `oxv` (not as damage); a damaged set throws.
  static SemanticVectorsInfo? vectorsInfo(String vectorsDir) {
    final s = _Sss.instance;
    final v = s.take(s.withBytes(vectorsDir, s.vectorsInfo));
    return v == null ? null : SemanticVectorsInfo.fromJson(_map(v));
  }

  /// The format of what [vectorsDir] holds: `keyed` (the set this engine opens), `oxv`
  /// (Otzaria's earlier format), `unknown` (damaged or newer), or null when nothing is installed.
  static String? vectorsFormat(String vectorsDir) {
    final s = _Sss.instance;
    return s.take(s.withBytes(vectorsDir, s.vectorsFormat)) as String?;
  }

  /// How much of the library the set at [vectorsDir] covers.
  static SemanticCoverage coverage(String vectorsDir, {SemanticCancelToken? cancel}) {
    final s = _Sss.instance;
    return SemanticCoverage.fromJson(_map(s.take(s.withBytes(vectorsDir, (p, l) => s.coverage(p, l, _tok(cancel))))));
  }

  /// The books the set at [vectorsDir] covers.
  static SemanticCoveredBooks coveredBooks(String vectorsDir, {SemanticCancelToken? cancel}) {
    final s = _Sss.instance;
    return SemanticCoveredBooks.fromJson(
        _map(s.take(s.withBytes(vectorsDir, (p, l) => s.coveredBooks(p, l, _tok(cancel))))));
  }

  /// Loads a query model with no vector set and embeds [text] as a query, as a search would:
  /// proves [onnxRuntime] (the host's ONNX Runtime library) against the model. [modelDir] holds
  /// the model's files and `model.json` (a catalogue download or an installed
  /// `models/<checksum>`); [graph] names the `.onnx` file when there are several. ONNX Runtime
  /// stays loaded in the process.
  static SemanticModelCheck modelCheck(String modelDir,
      {String? onnxRuntime, String? graph, String? text, SemanticCancelToken? cancel}) {
    final s = _Sss.instance;
    return SemanticModelCheck.fromJson(_map(s.take(s.withJson(
        {'model_dir': modelDir, 'onnx_runtime': onnxRuntime, 'graph': graph, 'text': text},
        (p, l) => s.modelCheck(p, l, _tok(cancel))))));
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

  /// What to show for hits: for each line the text of the window its hit was found in, with the
  /// footnotes in their places, no tags, points and accents kept; null for a window the line does
  /// not have (a line too short to be embedded has none).
  static List<String?> windowPassages(List<SemanticWindowLine> lines) {
    if (lines.isEmpty) return const [];
    final s = _Sss.instance;
    final v = s.take(s.withJson([
      for (final l in lines) {'row': l.row, 'notes': [for (final n in l.notes) n.toJson()], 'window': l.window},
    ], s.windowPassages));
    return [for (final text in v as List) text as String?];
  }

  int get libraryVersion {
    final v = _s.libraryVersion(_p);
    if (v < 0) throw _s.error();
    return v;
  }

  /// What the open set holds.
  SemanticInfo get info => SemanticInfo.fromJson(_map(_s.take(_s.info(_p))));

  /// The query model, with its licence.
  SemanticModelInfo get modelInfo => SemanticModelInfo.fromJson(_map(_s.take(_s.modelInfo(_p))));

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

  /// Where the set's [lines] of book [bookId] are in the host's library as it is now (at another
  /// version than the set): one current line index per line, null when its text is gone. [rows]
  /// is the book's `line.content` (decoded, `(lineIndex, id)` order, NULL as empty), [notes] its
  /// `line_note` rows (`(lineIndex, noteIndex)` order). The whole book is read: only while the set
  /// is behind the library.
  List<int?> relocate(int bookId, List<int> lines, List<String> rows, {List<SemanticBookNote> notes = const []}) => [
        for (final v in _s.take(_s.withJson({
          'book_id': bookId,
          'lines': lines,
          'rows': rows,
          'notes': [for (final n in notes) n.toJson()],
        }, (p, l) => _s.relocate(_p, p, l))) as List)
          (v as num?)?.toInt(),
      ];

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
/// [books] with [HybridMode.lexical] and no grouping fuses nothing: every full-text line in that
/// order, streamed (no 10000-line cap; no scores; no texts asked for).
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
    this.hostTexts = false,
    this.plainFusion = false,
    this.foundationalBooks = const [],
    this.relocateLines = false,
  });

  /// The full-text side, as for [SeforimIndex.search] (exact or fuzzy words, books). Null:
  /// semantic mode only.
  final SearchOptions? fullText;

  /// The text the semantic side embeds.
  final String query;

  /// Hits in the page (1..10000) and hits skipped (the next page; offset + k past 10000 is cut
  /// at it).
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

  /// Optional number columns, read for both sides' lines: the line's section (section bonus,
  /// same-section grouping; none named: the index's own section, [LineDocument.scopeKey]) and a
  /// hash of its text (duplicates, identical-text grouping; none named: the vector set's key,
  /// under which lines of 5 to 19 letters do not group). 0 is never grouped.
  final String? sectionColumn, lineHashColumn;

  /// Optional stored text column: the line's text (phrase and rare-word bonuses).
  final String? textColumn;

  /// Full-text lines handed to the ranking; null = offset + 2k (10,000 at most).
  final int? lexicalPool;
  final HybridOrder order;

  /// Book ids in the order [HybridOrder.books] shows them (the catalogue or generation
  /// order); books not listed come after.
  final List<int>? bookOrder;

  /// The host gives the full-text lines' texts (the library index stores none): the phrase and
  /// rare-word bonuses read them, and without a vector set the identical-text key. Only the
  /// texts of the lines a window ranks are asked for (its full-text pool), through the text
  /// source of [HybridSession.page] (or [SeforimIndexHybrid.hybridSearch]); `SeforimLibrary`
  /// reads them from its data source itself. Ignored with [textColumn].
  final bool hostTexts;

  /// Plain rank fusion, as Otzaria 7.6.2 ranks with no ranking options: rank fusion
  /// (1 / (60 + rank) from each side, no text bonuses) and the full-text lines in Otzaria's lexical
  /// order (each word counted once per line). An explicit [ranking] still wins.
  final bool plainFusion;

  /// The host's foundational books (Otzaria's `/base` facet): their lines (both sides) get the
  /// ranking's foundational bonus (0.002 with [plainFusion]), and the foundational-books query
  /// searches them. Empty: no bonus, and that query does not run.
  final List<int> foundationalBooks;

  /// An option (off by default; Otzaria asked for it): the vector set's lines are moved to where
  /// they are in the host's library now, before fusion, for a library at another version than its
  /// set. Rarely needed: a library update always comes together with its set's update (one atomic
  /// update), and a library updated without its set is a wrong update. The engine never turns
  /// semantic search off when the versions differ; the host decides and sets this while they
  /// differ. Sessions only: the session's book rows source ([HybridBookRowsSource]) gives each
  /// book's rows a page asks for ([HybridSearchResult.needBooks]).
  final bool relocateLines;

  /// This request with [hostTexts] on.
  HybridSearchRequest withHostTexts() => HybridSearchRequest(
        fullText: fullText,
        query: query,
        k: k,
        offset: offset,
        books: books,
        mode: mode,
        grouping: grouping,
        profile: profile,
        ranking: ranking,
        votes: votes,
        lineIndexColumn: lineIndexColumn,
        sectionColumn: sectionColumn,
        lineHashColumn: lineHashColumn,
        textColumn: textColumn,
        lexicalPool: lexicalPool,
        order: order,
        bookOrder: bookOrder,
        hostTexts: true,
        plainFusion: plainFusion,
        foundationalBooks: foundationalBooks,
        relocateLines: relocateLines,
      );

  /// This request with [relocateLines] set to [on].
  HybridSearchRequest withRelocateLines(bool on) => HybridSearchRequest(
        fullText: fullText,
        query: query,
        k: k,
        offset: offset,
        books: books,
        mode: mode,
        grouping: grouping,
        profile: profile,
        ranking: ranking,
        votes: votes,
        lineIndexColumn: lineIndexColumn,
        sectionColumn: sectionColumn,
        lineHashColumn: lineHashColumn,
        textColumn: textColumn,
        lexicalPool: lexicalPool,
        order: order,
        bookOrder: bookOrder,
        hostTexts: hostTexts,
        plainFusion: plainFusion,
        foundationalBooks: foundationalBooks,
        relocateLines: on,
      );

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
        if (hostTexts) 'host_texts': true,
        if (plainFusion) 'plain_fusion': true,
        if (foundationalBooks.isNotEmpty) 'foundational_books': foundationalBooks,
        if (relocateLines) 'relocate_lines': true,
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
            (
              bookId: ((m as Map)['book_id'] as num).toInt(),
              lineIndex: (m['line_index'] as num).toInt(),
              semanticScore: (m['semantic_score'] as num?)?.toDouble(),
              window: (m['window'] as num?)?.toInt(),
            )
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

  /// The other lines grouped under it; each with its own vector score and window when fusion
  /// took it from the semantic side.
  final List<({int bookId, int lineIndex, double? semanticScore, int? window})> merged;
}

/// What a hybrid search found: one page of the ranked list and its counts.
class HybridSearchResult {
  HybridSearchResult.fromJson(Map<String, Object?> j)
      : hits = [for (final h in j['hits'] as List) HybridHit.fromJson(_map(h))],
        total = (j['total'] as num).toInt(),
        groupCount = (j['group_count'] as num?)?.toInt(),
        mode = HybridMode.values.byName(j['mode'] as String),
        semanticAvailable = j['semantic_available'] as bool,
        semanticSkipped = j['semantic_skipped'] as bool,
        fallbackReason = j['fallback_reason'] as String?,
        generation = (j['generation'] as num).toInt(),
        fullTextTotal = (j['fulltext_total'] as num).toInt(),
        fullTextTotalExact = j['fulltext_total_exact'] as bool? ?? false,
        fullTextCandidates = (j['fulltext_candidates'] as num).toInt(),
        truncated = j['truncated'] as bool,
        hasMore = j['has_more'] as bool,
        latencyMs = (j['latency_ms'] as num).toInt(),
        needTexts = [for (final id in (j['need_texts'] as List?) ?? const []) (id as num).toInt()],
        needBooks = [for (final id in (j['need_books'] as List?) ?? const []) (id as num).toInt()];
  final List<HybridHit> hits;

  /// Lines in the whole ranked list (under grouping, the grouped lines).
  final int total;

  /// Groups in the whole list, under grouping.
  final int? groupCount;

  /// The mode that ran: lexical when the semantic side could not serve a hybrid search.
  final HybridMode mode;

  /// False when the semantic side did not serve the search: it could not ([fallbackReason] says
  /// why), or was not asked ([semanticSkipped]).
  final bool semanticAvailable;

  /// The semantic side was not asked, so nothing is wrong with it: a full-text-only search, or
  /// one whose query (a quoted phrase, by default) gives that side no weight.
  final bool semanticSkipped;
  final String? fallbackReason;
  final int generation;

  /// The lines the full-text search matched (all of them when [fullTextTotalExact], always for
  /// plain words; else the lines read so far: a phrase or distance whose list was cut at the 10,001
  /// lines a session holds), and those handed to the ranking.
  final int fullTextTotal, fullTextCandidates;

  /// [fullTextTotal] is the whole count.
  final bool fullTextTotalExact;

  /// The fused list passed the 10000-line cap: the lines past it cannot be paged to ([hasMore]
  /// is false at the cap). With [HybridOrder.books] and a vector set it is almost always true
  /// (the semantic side fills its window); it says nothing is wrong with the page.
  final bool truncated;
  final int latencyMs;

  /// More hits after this page (in a [HybridSession]: held, or a wider window may add some).
  final bool hasMore;

  /// [HybridSearchRequest.hostTexts]: the line ids whose texts the session needs before this
  /// page (nothing else in the result counts while it is not empty): give them with
  /// [HybridSession.addTexts] and ask for the page again. [HybridSession.page] with a text
  /// source does it itself.
  final List<int> needTexts;

  /// [HybridSearchRequest.relocateLines]: the books whose rows the session needs before this page
  /// (nothing else in the result counts while it is not empty): give them with
  /// [HybridSession.addBookRows] and ask for the page again. [HybridSession.page] with a book rows
  /// source does it itself.
  final List<int> needBooks;
}

/// One book as the host's library holds it now ([HybridSearchRequest.relocateLines]): its rows
/// (`line.content`, decoded, `(lineIndex, id)` order, NULL as empty) and its `line_note` rows
/// (`(lineIndex, noteIndex)` order).
typedef HybridBookRows = ({List<String> rows, List<SemanticBookNote> notes});

/// The rows of book [bookId] ([HybridSearchRequest.relocateLines]).
typedef HybridBookRowsSource = HybridBookRows Function(int bookId);

/// The texts of [lineIds], aligned (null for a line the host has none of).
typedef HybridTextSource = List<String?> Function(List<int> lineIds);

typedef _HybridC = Pointer<Utf8> Function(_P, _P, Pointer<Uint8>, Size, _P);
typedef _SessionNewC = _P Function(Pointer<Uint8>, Size);
typedef _SessionNewDart = _P Function(Pointer<Uint8>, int);
typedef _SessionPageC = Pointer<Utf8> Function(_P, _P, _P, Size, Size, _P);
typedef _SessionPageDart = Pointer<Utf8> Function(_P, _P, _P, int, int, _P);
typedef _SessionVotesC = Int32 Function(_P, Pointer<Uint8>, Size);
typedef _SessionVotesDart = int Function(_P, Pointer<Uint8>, int);
typedef _SessionBookRowsC = Int32 Function(_P, Pointer<Uint8>, Size);
typedef _SessionBookRowsDart = int Function(_P, Pointer<Uint8>, int);
final _SessionBookRowsDart _sessionBookRows = SeforimNative.instance.lib
    .lookupFunction<_SessionBookRowsC, _SessionBookRowsDart>('se_hybrid_session_add_book_rows');
typedef _SessionTextsC = Int32 Function(_P, Pointer<Uint64>, Pointer<Pointer<Uint8>>, Pointer<Size>, Size);
typedef _SessionTextsDart = int Function(_P, Pointer<Uint64>, Pointer<Pointer<Uint8>>, Pointer<Size>, int);
final _SessionTextsDart _sessionTexts =
    SeforimNative.instance.lib.lookupFunction<_SessionTextsC, _SessionTextsDart>('se_hybrid_session_add_texts');
final _SessionNewDart _sessionNew =
    SeforimNative.instance.lib.lookupFunction<_SessionNewC, _SessionNewDart>('se_hybrid_session_new');
final _SessionPageDart _sessionPage =
    SeforimNative.instance.lib.lookupFunction<_SessionPageC, _SessionPageDart>('se_hybrid_session_page');
final _SessionVotesDart _sessionVotes =
    SeforimNative.instance.lib.lookupFunction<_SessionVotesC, _SessionVotesDart>('se_hybrid_session_set_votes');
final Pointer<NativeFunction<Void Function(_P)>> _sessionFree =
    SeforimNative.instance.lib.lookup<NativeFunction<Void Function(_P)>>('se_hybrid_session_free');
final void Function(_P) _sessionFreeNow = _sessionFree.asFunction<void Function(_P)>();
final NativeFinalizer _sessionFinalizer = NativeFinalizer(_sessionFree);
typedef _HybridDart = Pointer<Utf8> Function(_P, _P, Pointer<Uint8>, int, _P);
final _HybridDart _hybridSearch = SeforimNative.instance.lib.lookupFunction<_HybridC, _HybridDart>('se_hybrid_search');

/// Hybrid search on a line index.
extension SeforimIndexHybrid on SeforimIndex {
  /// The full-text search on this index and the semantic search on [vectors] (null = none:
  /// the full-text lines alone, ranked the same way), one ranked page of both. [cancel] stops
  /// both sides ([SearchCancelledException]). Blocks: run it on a background isolate in an app
  /// (`SearchWorker.hybridSearch`, `SeforimLibrary.hybridSearch`). [texts]: the text source of
  /// [HybridSearchRequest.hostTexts] (required then).
  HybridSearchResult hybridSearch(HybridSearchRequest request,
      {SemanticEngine? vectors, SearchCancelToken? cancel, HybridTextSource? texts, HybridBookRowsSource? bookRows}) {
    final hostTexts = request.hostTexts && request.textColumn == null;
    if (hostTexts || request.relocateLines) {
      if (hostTexts && texts == null) throw ArgumentError('hostTexts needs a text source', 'texts');
      if (request.relocateLines && bookRows == null) {
        throw ArgumentError('relocateLines needs a book rows source', 'bookRows');
      }
      final session = HybridSession(request);
      try {
        return session.page(this, request.offset, request.k,
            vectors: vectors, cancel: cancel, texts: texts, bookRows: bookRows);
      } finally {
        session.close();
      }
    }
    final engine = vectors == null ? nullptr : vectors._handle;
    final json = using((a) {
      final (p, len) = utf8Native(jsonEncode(request.toJson()), a);
      return SeforimNative.instance.takeString(_hybridSearch(handle, engine, p, len, cancel?.handle ?? nullptr));
    });
    return HybridSearchResult.fromJson(_map(jsonDecode(json)));
  }
}

/// One combined result list paged in order, as Otzaria's pagination session: page 2 and on
/// continue the lines shown (no line repeats or is skipped although a wider window fuses into
/// another order; under grouping no line shows twice, as a hit or inside a group), and a page
/// already held costs nothing. A page past what it holds fuses a wider window (at least double,
/// up to 10000 lines). One per result list, one isolate at a time; [close] when the list closes:
/// the session holds its full-text search open (that view of the index, up to 10,001 lines) until
/// then (the finalizer frees a session never closed, later). A page's cancel stops only that page.
/// A page served from the lines held always comes; one that needs a wider window after the index
/// or the vector set changed (a reload, an update, another vector generation) fails with a
/// stale-session error: start a new session.
final class HybridSession implements Finalizable {
  /// A session of [request] (its `k` and `offset` are not used: each page names its own).
  HybridSession(HybridSearchRequest request) : _h = _open(request) {
    _sessionFinalizer.attach(this, _h, detach: this);
  }

  static _P _open(HybridSearchRequest request) => using((a) {
        final (p, len) = utf8Native(jsonEncode(request.toJson()), a);
        final h = _sessionNew(p, len);
        if (h == nullptr) throw SeforimNative.instance.error();
        return h;
      });

  _P _h;

  _P get _handle => _h != nullptr ? _h : throw StateError('the hybrid session is closed');

  /// The page [offset] .. offset + [k] on [index] and [vectors] (null = no vector set). [cancel]
  /// stops it ([SearchCancelledException]). [texts]: the text source of
  /// [HybridSearchRequest.hostTexts], called with only the lines a window ranks; without one a
  /// page that needs texts comes back with [HybridSearchResult.needTexts].
  HybridSearchResult page(SeforimIndex index, int offset, int k,
          {SemanticEngine? vectors, SearchCancelToken? cancel, HybridTextSource? texts, HybridBookRowsSource? bookRows}) =>
      pageWithToken(index, offset, k,
          vectors: vectors, cancelAddress: cancel?.address ?? 0, texts: texts, bookRows: bookRows);

  /// [page] with the cancel token given by its native address ([SearchCancelToken.address]; 0 =
  /// none): a worker isolate's call, the caller keeping the token alive.
  HybridSearchResult pageWithToken(SeforimIndex index, int offset, int k,
      {SemanticEngine? vectors, int cancelAddress = 0, HybridTextSource? texts, HybridBookRowsSource? bookRows}) {
    if (offset < 0) throw RangeError.value(offset, 'offset');
    if (k <= 0) throw RangeError.value(k, 'k');
    while (true) {
      final engine = vectors == null ? nullptr : vectors._handle;
      final json = SeforimNative.instance
          .takeString(_sessionPage(index.handle, engine, _handle, offset, k, Pointer.fromAddress(cancelAddress)));
      final result = HybridSearchResult.fromJson(_map(jsonDecode(json)));
      if (result.needBooks.isNotEmpty && bookRows != null) {
        // the set's lines are moved by the books' rows: given, the page runs again
        for (final b in result.needBooks) {
          final book = bookRows(b);
          addBookRows(b, book.rows, notes: book.notes);
        }
        continue;
      }
      if (result.needTexts.isEmpty || texts == null) return result;
      // the window's full-text lines first need their texts: given, the page goes on from the
      // open search (nothing runs again)
      final given = texts(result.needTexts);
      if (given.length != result.needTexts.length) {
        throw ArgumentError('the text source must give one text per line id', 'texts');
      }
      addTexts(result.needTexts, given);
    }
  }

  /// [HybridSearchRequest.hostTexts]: the texts of the lines a page asked for
  /// ([HybridSearchResult.needTexts]), aligned (null = empty).
  void addTexts(List<int> lineIds, List<String?> texts) {
    if (lineIds.length != texts.length) throw ArgumentError('one text per line id');
    final n = lineIds.length;
    if (n == 0) return;
    using((a) {
      final ids = a<Uint64>(n);
      final ptrs = a<Pointer<Uint8>>(n);
      final lens = a<Size>(n);
      for (var i = 0; i < n; i++) {
        ids[i] = lineIds[i];
        final (p, len) = utf8Native(texts[i] ?? '', a);
        ptrs[i] = p;
        lens[i] = len;
      }
      if (_sessionTexts(_handle, ids, ptrs, lens, n) != 0) throw SeforimNative.instance.error();
    });
  }

  /// [HybridSearchRequest.relocateLines]: book [bookId] as the host's library holds it now
  /// ([HybridSearchResult.needBooks]).
  void addBookRows(int bookId, List<String> rows, {List<SemanticBookNote> notes = const []}) => using((a) {
        final (p, len) = utf8Native(
            jsonEncode({
              'book_id': bookId,
              'rows': rows,
              'notes': [for (final n in notes) n.toJson()],
            }),
            a);
        if (_sessionBookRows(_handle, p, len) != 0) throw SeforimNative.instance.error();
      });

  /// Replaces the votes: the lines not yet shown are ranked again at the next page.
  void setVotes(List<HybridVote> votes) => using((a) {
        final (p, len) = utf8Native(jsonEncode([for (final v in votes) {'text': v.text, 'relevant': v.relevant}]), a);
        if (_sessionVotes(_handle, p, len) != 0) throw SeforimNative.instance.error();
      });

  void close() {
    if (_h == nullptr) return;
    _sessionFinalizer.detach(this);
    _sessionFreeNow(_h);
    _h = nullptr;
  }
}

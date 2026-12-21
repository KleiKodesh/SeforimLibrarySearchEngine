import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import '../seforim_search.dart' show seforimAbiVersion;
export '../seforim_search.dart' show seforimAbiVersion;

/// The kind of a native engine error (C ABI `se_last_error_code`).
enum SeforimErrorCode {
  /// No native error (thrown by the package itself).
  none,

  /// Any other error (IO, a lock, a damaged file, a bad request, ...).
  other,

  /// The search was cancelled.
  cancelled,

  /// A resume found the index changed since the first page.
  staleResume,

  /// The index on disk is of a format / schema this engine does not read
  /// (or has no schema spec): delete it and build it afresh.
  needsRebuild,

  /// The index was written by a newer engine (its version stamp is newer
  /// than this engine reads): do NOT rebuild or delete it; update the app or
  /// use another directory.
  newerEngine;

  /// The code for the C ABI value (unknown values read as [other]).
  static SeforimErrorCode fromNative(int code) =>
      code >= 0 && code < values.length ? values[code] : other;
}

/// Thrown when the native engine reports an error.
class SeforimEngineException implements Exception {
  SeforimEngineException(this.message, [this.code = SeforimErrorCode.other]);
  final String message;

  /// The error's kind, as the engine reported it.
  final SeforimErrorCode code;
  @override
  String toString() => 'SeforimEngineException: $message';
}

/// The fixed start of the engine's "index needs rebuild" message (for
/// display; branch on [SeforimEngineException.code], see [isIndexNeedsRebuild]).
const String indexNeedsRebuildPrefix = 'index needs rebuild: ';

/// True when [error] is the engine's "index from a newer engine" error
/// ([SeforimErrorCode.newerEngine]: the index's version stamp is newer than
/// this engine reads; never rebuild over it).
bool isIndexFromNewerEngine(Object error) =>
    error is SeforimEngineException && error.code == SeforimErrorCode.newerEngine;

/// True when [error] is the engine's "index needs rebuild" error
/// ([SeforimErrorCode.needsRebuild]: an index of a format / schema this
/// engine does not read).
bool isIndexNeedsRebuild(Object error) =>
    error is SeforimEngineException && error.code == SeforimErrorCode.needsRebuild;

/// Thrown when a search's [SearchCancelToken] was cancelled.
class SearchCancelledException extends SeforimEngineException {
  SearchCancelledException(String message) : super(message, SeforimErrorCode.cancelled);
  @override
  String toString() => 'SearchCancelledException: $message';
}

/// Thrown when a resume ([SearchOptions.afterPosition] with
/// [SearchOptions.resumeStamp]) found the index changed since the first
/// page: restart the search from the start (issue #12).
class StaleResumeException extends SeforimEngineException {
  StaleResumeException(String message) : super(message, SeforimErrorCode.staleResume);
  @override
  String toString() => 'StaleResumeException: $message';
}

/// The C ABI version this package was built for: the native library's
/// `se_abi_version()` must return exactly this (engine-ffi `SE_ABI_VERSION`;
/// `tools/release/check_sync.py` keeps the two in sync).

/// Thrown at load when the native library's C ABI version is not the one
/// this package was built for.
class NativeAbiMismatchException extends SeforimEngineException {
  NativeAbiMismatchException(this.expected, this.loaded, this.path)
      : super('seforim_search_native ABI mismatch: the Dart package needs ABI $expected, '
            'the library at "$path" has ABI ${loaded == 0 ? '0 (older than ABI versioning)' : loaded}. '
            'Use the native library built for this package version.');
  final int expected;
  final int loaded;
  final String path;
  @override
  String toString() => 'NativeAbiMismatchException: $message';
}

/// The library's own path; resolved through the Dart native asset the
/// package's build hook bundles (`hook/build.dart`). Throws when no asset is
/// bundled (e.g. a plain `dart compile` without hooks).
@Native<Pointer<Utf8> Function()>(
    symbol: 'se_native_library_path', assetId: 'package:seforim_search/seforim_search_native')
external Pointer<Utf8> _assetLibraryPath();

/// `SeBuffer {u32* data; usize len; usize cap}` — returned by value.
final class SeBuffer extends Struct {
  external Pointer<Uint32> data;
  @Size()
  external int len;
  @Size()
  external int cap;
}

typedef _CloseC = Void Function(Pointer<Void>);
typedef _CloseD = void Function(Pointer<Void>);

/// The loaded native library and its entry points.
///
/// Loading order: [SeforimNative.load] with an explicit path, else the
/// `SEFORIM_SEARCH_NATIVE` environment variable (dev override), else the
/// native asset bundled by the package's build hook (prebuilt download,
/// cargo build or local file: see dart/README.md), else the platform file name
/// (`seforim_search_native.dll` / `libseforim_search_native.so` /
/// `libseforim_search_native.dylib`) through the OS loader search path.
/// Every load checks the library's C ABI version ([seforimAbiVersion]).
final class SeforimNative {
  SeforimNative._(this.lib)
      : version = lib.lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>('se_version'),
        lastError = lib.lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>('se_last_error'),
        stringFree = lib.lookupFunction<_CloseC, _CloseD>('se_string_free'),
        bufferFree = lib.lookupFunction<Void Function(SeBuffer), void Function(SeBuffer)>('se_buffer_free'),
        indexCreate = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_index_create'),
        indexOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int)>('se_index_open'),
        indexExists = lib.lookupFunction<Int32 Function(Pointer<Uint8>, Size),
            int Function(Pointer<Uint8>, int)>('se_index_exists'),
        indexInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_index_info'),
        reducePairedReadings = lib.lookupFunction<Pointer<Uint8> Function(Pointer<Uint8>, Size, Pointer<Size>),
            Pointer<Uint8> Function(Pointer<Uint8>, int, Pointer<Size>)>('se_reduce_paired_readings'),
        bytesFree = lib.lookupFunction<Void Function(Pointer<Uint8>, Size), void Function(Pointer<Uint8>, int)>(
            'se_bytes_free'),
        indexBuildFmSidecar = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_build_fm_sidecar'),
        indexHasFmSidecar = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_has_fm_sidecar'),
        indexSetFmAutoRepair = lib.lookupFunction<Int32 Function(Pointer<Void>, Int32), int Function(Pointer<Void>, int)>(
            'se_index_set_fm_auto_repair'),
        indexFmSidecarRebuilding = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_fm_sidecar_rebuilding'),
        indexFmSidecarProblem = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_index_fm_sidecar_problem'),
        indexOrderStamp = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_index_order_stamp'),
        indexNumLines = lib.lookupFunction<Int64 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_num_lines'),
        indexReload = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_reload'),
        indexReleaseMemory = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_release_memory'),
        writerOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Void>, Size, Size),
            Pointer<Void> Function(Pointer<Void>, int, int)>('se_writer_open'),
        writerOpenEx = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Size, Size, Uint32),
            Pointer<Void> Function(Pointer<Void>, int, int, int)>('se_writer_open_ex'),
        writerMemoryBudget = lib.lookupFunction<Uint64 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_writer_memory_budget'),
        threadBackgroundBegin =
            lib.lookupFunction<Void Function(), void Function()>('se_thread_background_begin'),
        threadBackgroundEnd = lib.lookupFunction<Void Function(), void Function()>('se_thread_background_end'),
        writerAdd = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Uint64, Uint64, Uint64, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, int, int, int, Pointer<Uint8>, int)>('se_writer_add'),
        writerAddLine = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Uint64, Uint64, Uint64, Uint64, Uint32, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, int, int, int, int, int, Pointer<Uint8>, int)>('se_writer_add_line'),
        writerAddLines = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int)>('se_writer_add_lines'),
        searchCopyNextLines = lib.lookupFunction<Uint64 Function(Pointer<Void>, Uint64, Uint64, Pointer<Uint64>),
            int Function(Pointer<Void>, int, int, Pointer<Uint64>)>('se_search_copy_next_lines'),
        searchCopyWindows = lib.lookupFunction<Uint64 Function(Pointer<Void>, Uint64, Uint64, Pointer<Uint32>),
            int Function(Pointer<Void>, int, int, Pointer<Uint32>)>('se_search_copy_windows'),
        finishWindows = lib.lookupFunction<
            SeBuffer Function(Pointer<Void>, Pointer<Uint32>, Pointer<Pointer<Uint8>>, Pointer<Size>,
                Pointer<Pointer<Uint8>>, Pointer<Size>, Size),
            SeBuffer Function(Pointer<Void>, Pointer<Uint32>, Pointer<Pointer<Uint8>>, Pointer<Size>,
                Pointer<Pointer<Uint8>>, Pointer<Size>, int)>('se_search_finish_windows'),
        locatePairs = lib.lookupFunction<
            SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
                Pointer<Size>, Size),
            SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
                Pointer<Size>, int)>('se_search_locate_pairs'),
        countBatchPairs = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
                Pointer<Size>, Size),
            int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
                Pointer<Size>, int)>('se_search_count_batch_pairs'),
        writerDelete = lib.lookupFunction<Int32 Function(Pointer<Void>, Uint64),
            int Function(Pointer<Void>, int)>('se_writer_delete'),
        writerDeleteBook = lib.lookupFunction<Int32 Function(Pointer<Void>, Uint64),
            int Function(Pointer<Void>, int)>('se_writer_delete_book'),
        indexStartBackgroundMerge = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint64>, Size, Uint32),
            int Function(Pointer<Void>, Pointer<Uint64>, int, int)>('se_index_start_background_merge'),
        indexBackgroundMergeState = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_background_merge_state'),
        indexWaitBackgroundMerge = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_wait_background_merge'),
        indexStopBackgroundMerge = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_stop_background_merge'),
        writerCommit = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_commit'),
        writerRefresh = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_writer_refresh'),
        writerRollback = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_writer_rollback'),
        writerMergeAndClose = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_writer_merge_and_close'),
        writerResortAndClose = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Void>, Pointer<Void>),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Void>, Pointer<Void>)>(
            'se_writer_resort_and_close'),
        resortProgressNew =
            lib.lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>('se_resort_progress_new'),
        resortProgressGet = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Pointer<Uint32>, Pointer<Uint64>, Pointer<Uint64>),
            int Function(Pointer<Void>, Pointer<Uint32>, Pointer<Uint64>, Pointer<Uint64>)>(
            'se_resort_progress_get'),
        resortProgressFinalizer =
            NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_resort_progress_free').cast()),
        search = lib.lookupFunction<Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int)>('se_search'),
        searchHitCount = lib.lookupFunction<Uint64 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_search_hit_count'),
        searchCopyHits = lib.lookupFunction<Uint64 Function(Pointer<Void>, Uint64, Uint64, Pointer<Uint64>),
            int Function(Pointer<Void>, int, int, Pointer<Uint64>)>('se_search_copy_hits'),
        locateLines = lib.lookupFunction<
            SeBuffer Function(Pointer<Void>, Pointer<Int64>, Pointer<Size>, Size, Pointer<Uint64>,
                Pointer<Pointer<Uint8>>, Pointer<Size>),
            SeBuffer Function(Pointer<Void>, Pointer<Int64>, Pointer<Size>, int, Pointer<Uint64>,
                Pointer<Pointer<Uint8>>, Pointer<Size>)>('se_search_locate_lines'),
        locateBatch = lib.lookupFunction<
            SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Size),
            SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int)>('se_search_locate_batch'),
        searchSetMatchMode = lib.lookupFunction<Int32 Function(Pointer<Void>, Uint32),
            int Function(Pointer<Void>, int)>('se_search_set_match_mode'),
        findAllMatches = lib.lookupFunction<
            SeBuffer Function(Pointer<Uint8>, Size, Pointer<Pointer<Uint8>>, Pointer<Size>, Size, Uint32),
            SeBuffer Function(Pointer<Uint8>, int, Pointer<Pointer<Uint8>>, Pointer<Size>, int, int)>(
            'se_find_all_matches'),
        takeNewTerms = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_take_new_terms'),
        groupTerms = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_group_terms'),
        hitPositions = lib.lookupFunction<SeBuffer Function(Pointer<Void>, Pointer<Uint64>, Size),
            SeBuffer Function(Pointer<Void>, Pointer<Uint64>, int)>('se_search_hit_positions'),
        searchCancellable = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>)>('se_search_cancellable'),
        searchStream = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>)>('se_search_stream'),
        searchStreamPull = lib.lookupFunction<Int32 Function(Pointer<Void>, Uint64, Int64),
            int Function(Pointer<Void>, int, int)>('se_search_stream_pull'),
        vectorsOpen = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int)>('se_vectors_open'),
        vectorsClose = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_vectors_close'),
        semanticArtifactCheck = lib.lookupFunction<
            Int32 Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Uint8>, Size, Uint64),
            int Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int, int)>('se_semantic_artifact_check'),
        queryRuntimeInit = lib.lookupFunction<Int32 Function(Pointer<Uint8>, Size), int Function(Pointer<Uint8>, int)>(
            'se_query_runtime_init'),
        queryModelOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_query_model_open'),
        queryModelClose = lib.lookupFunction<_CloseC, _CloseD>('se_query_model_close'),
        queryModelFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_query_model_close').cast()),
        queryModelDims = lib.lookupFunction<Int64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_query_model_dims'),
        queryEmbed = lib.lookupFunction<Int64 Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Float>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Float>, int)>('se_query_embed'),
        queryTokens = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int)>('se_query_tokens'),
        queryEmbedBatch = lib.lookupFunction<Int64 Function(Pointer<Void>, Pointer<Uint8>, Size, Int32, Pointer<Float>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Float>, int)>('se_query_embed_batch'),
        queryTokensBatch = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size, Int32),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, int)>('se_query_tokens_batch'),
        queryTokenCounts = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int)>('se_query_token_counts'),
        vectorsLibraryChanged =
            lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_vectors_library_changed'),
        vectorsAddRows = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)>('se_vectors_add_rows'),
        writerBookChunkKeys = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)>('se_writer_book_chunk_keys'),
        oxvExpand = lib.lookupFunction<Int64 Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
            int Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_oxv_expand'),
        oxvInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_oxv_info'),
        passagePlan = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_passage_plan'),
        passageWindowTexts = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_passage_window_texts'),
        passageMark = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_passage_mark'),
        vectorsDirInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_vectors_dir_info'),
        coverageOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Void>)>('se_vectors_coverage_open'),
        coverageAddBook = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_vectors_coverage_add_book'),
        coverageAddBookRows = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)>(
            'se_vectors_coverage_add_book_rows'),
        vectorsBookLines = lib.lookupFunction<
            Pointer<Utf8> Function(Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)>('se_vectors_book_lines'),
        coverageResult = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_vectors_coverage_result'),
        coverageFree = lib.lookupFunction<Void Function(Pointer<Void>), void Function(Pointer<Void>)>(
            'se_vectors_coverage_free'),
        coverageAddNamedBookRows = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Pointer<Uint8>, Size, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>,
                int)>('se_vectors_coverage_add_named_book_rows'),
        coveredBooks = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_vectors_covered_books'),
        vectorsRetirePrevious = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size, Int64, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, int, Pointer<Void>)>('se_vectors_retire_previous'),
        vectorsVerify = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Void>)>('se_vectors_verify'),
        oxvVerify = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>)>('se_oxv_verify'),
        vectorsInstall = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Uint8>, Size,
                Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int,
                Pointer<Uint8>, int, Pointer<Void>)>('se_vectors_install'),
        vectorsCompact = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Void>, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>, Pointer<Void>)>('se_vectors_compact'),
        liveKeysOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size, Uint32),
            Pointer<Void> Function(Pointer<Uint8>, int, int)>('se_live_keys_open'),
        liveKeysAddBookRows = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Pointer<Uint8>, Size, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>,
                int)>('se_live_keys_add_book_rows'),
        liveKeysFree = lib.lookupFunction<Void Function(Pointer<Void>), void Function(Pointer<Void>)>('se_live_keys_free'),
        vectorsInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_vectors_info'),
        knnOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_knn_open'),
        knnClose = lib.lookupFunction<_CloseC, _CloseD>('se_knn_close'),
        knnFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_knn_close').cast()),
        knnPrefetch = lib.lookupFunction<Int64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_knn_prefetch'),
        knnInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>), Pointer<Utf8> Function(Pointer<Void>)>(
            'se_knn_info'),
        knnSearch = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, Size, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, Pointer<Uint8>, int)>('se_knn_search'),
        semanticSearch = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, Size, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, Pointer<Uint8>, int, Pointer<Void>)>(
            'se_semantic_search'),
        hybridOpen = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Float>, Size, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Float>, int, Pointer<Uint8>, int, Pointer<Void>)>(
            'se_hybrid_open'),
        hybridPage = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Uint32, Uint32, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>, int, int, Pointer<Void>)>('se_hybrid_page'),
        hybridWindow = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Uint32, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>, int, Pointer<Void>)>('se_hybrid_window'),
        hybridAddTexts = lib.lookupFunction<
            Int32 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Uint8>, Size, Pointer<Uint64>),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>)>('se_hybrid_add_texts'),
        hybridAddRows = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint64>, Size, Pointer<Uint8>, Size, Pointer<Uint64>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)>('se_hybrid_add_rows'),
        hybridClose = lib.lookupFunction<_CloseC, _CloseD>('se_hybrid_close'),
        hybridSetVector = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Float>, Size),
            int Function(Pointer<Void>, Pointer<Float>, int)>('se_hybrid_set_vector'),
        hybridSetLexicalCount = lib.lookupFunction<Int32 Function(Pointer<Void>, Int32), int Function(Pointer<Void>, int)>(
            'se_hybrid_set_lexical_count'),
        semanticMovedQuery = lib.lookupFunction<
            Int32 Function(Pointer<Float>, Size, Pointer<Float>, Size, Pointer<Float>, Size, Pointer<Float>),
            int Function(Pointer<Float>, int, Pointer<Float>, int, Pointer<Float>, int, Pointer<Float>)>(
            'se_semantic_moved_query'),
        semanticNearest = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, Size, Size, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, int, Pointer<Uint8>, int, Pointer<Void>)>(
            'se_semantic_nearest'),
        lastErrorCancelled = lib.lookupFunction<Int32 Function(), int Function()>('se_last_error_cancelled'),
        lastErrorCode = lib.lookupFunction<Int32 Function(), int Function()>('se_last_error_code'),
        cancelTokenNew = lib.lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>('se_cancel_token_new'),
        cancelTokenCancel = lib.lookupFunction<_CloseC, _CloseD>('se_cancel_token_cancel'),
        cancelTokenFinalizer =
            NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_cancel_token_free').cast()),
        textHelper = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_text_helper'),
        matcherOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Pointer<Utf8>>),
            Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Pointer<Utf8>>)>('se_matcher_open'),
        matcherFind = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size, Int32, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int)>('se_matcher_find'),
        matcherFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_matcher_free').cast()),
        bookContentFingerprint = lib.lookupFunction<
            Int32 Function(Pointer<Uint8>, Pointer<Uint64>, Size, Pointer<Uint8>, Size, Pointer<Uint64>),
            int Function(Pointer<Uint8>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>)>(
            'se_book_content_fingerprint'),
        countNeedsText = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_search_count_needs_text'),
        countBatch = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Size),
            int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int)>('se_search_count_batch'),
        searchCounts = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_counts'),
        searchInfo = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_info'),
        indexCloseFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_index_close').cast()),
        writerCloseFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_writer_close').cast()),
        searchCloseFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_search_close').cast()),
        indexClose = lib.lookupFunction<_CloseC, _CloseD>('se_index_close'),
        writerClose = lib.lookupFunction<_CloseC, _CloseD>('se_writer_close'),
        searchClose = lib.lookupFunction<_CloseC, _CloseD>('se_search_close');

  final DynamicLibrary lib;
  final Pointer<Utf8> Function() version;
  final Pointer<Utf8> Function() lastError;
  final void Function(Pointer<Void>) stringFree;
  final void Function(SeBuffer) bufferFree;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) indexCreate;
  final Pointer<Void> Function(Pointer<Uint8>, int) indexOpen;
  final int Function(Pointer<Uint8>, int) indexExists;
  final Pointer<Utf8> Function(Pointer<Void>) indexInfo;
  final Pointer<Uint8> Function(Pointer<Uint8>, int, Pointer<Size>) reducePairedReadings;
  final void Function(Pointer<Uint8>, int) bytesFree;
  final int Function(Pointer<Void>) indexBuildFmSidecar;
  final int Function(Pointer<Void>) indexHasFmSidecar;
  final int Function(Pointer<Void>, int) indexSetFmAutoRepair;
  final int Function(Pointer<Void>) indexFmSidecarRebuilding;
  final Pointer<Utf8> Function(Pointer<Void>) indexFmSidecarProblem;
  final int Function(Pointer<Void>) indexNumLines;
  final Pointer<Utf8> Function(Pointer<Void>) indexOrderStamp;
  final int Function(Pointer<Void>) indexReload;
  final int Function(Pointer<Void>) indexReleaseMemory;
  final Pointer<Void> Function(Pointer<Void>, int, int) writerOpen;
  final Pointer<Void> Function(Pointer<Void>, int, int, int) writerOpenEx;
  final int Function(Pointer<Void>) writerMemoryBudget;
  final void Function() threadBackgroundBegin;
  final void Function() threadBackgroundEnd;
  final int Function(Pointer<Void>, int, int, int, Pointer<Uint8>, int) writerAdd;
  final int Function(Pointer<Void>, int) writerDelete;
  final int Function(Pointer<Void>, int) writerDeleteBook;
  final int Function(Pointer<Void>, Pointer<Uint64>, int, int) indexStartBackgroundMerge;
  final int Function(Pointer<Void>) indexBackgroundMergeState;
  final int Function(Pointer<Void>) indexWaitBackgroundMerge;
  final int Function(Pointer<Void>) indexStopBackgroundMerge;
  final int Function(Pointer<Void>, int, int, int, int, int, Pointer<Uint8>, int) writerAddLine;

  /// `se_writer_add_lines`: records of 6 u64 words (line, position, book,
  /// scope_key, text length, flags | reserved << 32), texts concatenated.
  /// Flag 2 (`SE_LINE_HAS_SCOPE_KEY`): `scope_key` is the line's scope key
  /// (the host's value, [ScopeKeyRule]); without it a line is its own scope.
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int) writerAddLines;
  final int Function(Pointer<Void>, int, int, Pointer<Uint64>) searchCopyNextLines;
  final int Function(Pointer<Void>, int, int, Pointer<Uint32>) searchCopyWindows;
  final SeBuffer Function(Pointer<Void>, Pointer<Uint32>, Pointer<Pointer<Uint8>>, Pointer<Size>,
      Pointer<Pointer<Uint8>>, Pointer<Size>, int) finishWindows;
  final SeBuffer Function(
      Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) locatePairs;
  final int Function(
      Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) countBatchPairs;
  final int Function(Pointer<Void>, Pointer<Uint8>, int) writerCommit;
  final int Function(Pointer<Void>) writerRefresh;
  final int Function(Pointer<Void>) writerRollback;
  final int Function(Pointer<Void>) writerMergeAndClose;
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Void>, Pointer<Void>) writerResortAndClose;
  final Pointer<Void> Function() resortProgressNew;
  final int Function(Pointer<Void>, Pointer<Uint32>, Pointer<Uint64>, Pointer<Uint64>) resortProgressGet;
  final NativeFinalizer resortProgressFinalizer;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int) search;
  final int Function(Pointer<Void>) searchHitCount;
  final int Function(Pointer<Void>, int, int, Pointer<Uint64>) searchCopyHits;
  final SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) locateBatch;
  final int Function(Pointer<Void>, int) searchSetMatchMode;
  final SeBuffer Function(Pointer<Uint8>, int, Pointer<Pointer<Uint8>>, Pointer<Size>, int, int) findAllMatches;
  final SeBuffer Function(Pointer<Void>, Pointer<Int64>, Pointer<Size>, int, Pointer<Uint64>,
      Pointer<Pointer<Uint8>>, Pointer<Size>) locateLines;
  final Pointer<Utf8> Function(Pointer<Void>) takeNewTerms;
  final Pointer<Utf8> Function(Pointer<Void>) groupTerms;
  final SeBuffer Function(Pointer<Void>, Pointer<Uint64>, int) hitPositions;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>) searchCancellable;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>) searchStream;
  final int Function(Pointer<Void>, int, int) searchStreamPull;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int) vectorsOpen;
  final int Function(Pointer<Void>) vectorsClose;
  final int Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int, int) semanticArtifactCheck;
  final int Function(Pointer<Uint8>, int) queryRuntimeInit;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) queryModelOpen;
  final void Function(Pointer<Void>) queryModelClose;
  final NativeFinalizer queryModelFinalizer;
  final int Function(Pointer<Void>) queryModelDims;
  final int Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Float>, int) queryEmbed;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int) queryTokens;
  final int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Float>, int) queryEmbedBatch;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, int) queryTokensBatch;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int) queryTokenCounts;

  /// `se_vectors_library_changed`.
  final int Function(Pointer<Void>) vectorsLibraryChanged;
  /// `se_vectors_add_rows` (host rows for the semantic resolver, `need_rows`).
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int) vectorsAddRows;

  /// `se_writer_book_chunk_keys` (a book's raw rows + notes before its lines).
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int) writerBookChunkKeys;
  final int Function(Pointer<Uint8>, int, Pointer<Uint8>, int) oxvExpand;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) oxvInfo;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) passagePlan;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) passageWindowTexts;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) passageMark;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) vectorsDirInfo;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Void>) coverageOpen;
  final int Function(Pointer<Void>, Pointer<Uint8>, int) coverageAddBook;
  final int Function(Pointer<Void>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int) coverageAddBookRows;
  final Pointer<Utf8> Function(int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int) vectorsBookLines;
  final Pointer<Utf8> Function(Pointer<Void>) coverageResult;
  final void Function(Pointer<Void>) coverageFree;
  final int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)
      coverageAddNamedBookRows;
  final Pointer<Utf8> Function(Pointer<Void>) coveredBooks;
  final Pointer<Utf8> Function(Pointer<Uint8>, int, int, Pointer<Void>) vectorsRetirePrevious;
  final Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Void>) vectorsVerify;
  final Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>) oxvVerify;
  final Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Uint8>, int,
      Pointer<Uint8>, int, Pointer<Void>) vectorsInstall;
  final Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>, Pointer<Void>) vectorsCompact;
  final Pointer<Void> Function(Pointer<Uint8>, int, int) liveKeysOpen;
  final int Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int)
      liveKeysAddBookRows;
  final void Function(Pointer<Void>) liveKeysFree;
  final Pointer<Utf8> Function(Pointer<Void>) vectorsInfo;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) knnOpen;
  final void Function(Pointer<Void>) knnClose;
  final NativeFinalizer knnFinalizer;
  final int Function(Pointer<Void>) knnPrefetch;
  final Pointer<Utf8> Function(Pointer<Void>) knnInfo;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, Pointer<Uint8>, int) knnSearch;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, Pointer<Uint8>, int, Pointer<Void>) semanticSearch;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Float>, int, Pointer<Uint8>, int, Pointer<Void>)
      hybridOpen;
  final Pointer<Utf8> Function(Pointer<Void>, int, int, Pointer<Void>) hybridPage;
  final Pointer<Utf8> Function(Pointer<Void>, int, Pointer<Void>) hybridWindow;
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>) hybridAddTexts;
  final int Function(Pointer<Void>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>, Pointer<Uint8>, int) hybridAddRows;
  final void Function(Pointer<Void>) hybridClose;
  final int Function(Pointer<Void>, Pointer<Float>, int) hybridSetVector;
  final int Function(Pointer<Void>, int) hybridSetLexicalCount;
  final int Function(Pointer<Float>, int, Pointer<Float>, int, Pointer<Float>, int, Pointer<Float>) semanticMovedQuery;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Float>, int, int, Pointer<Uint8>, int, Pointer<Void>)
      semanticNearest;
  final int Function() lastErrorCancelled;
  final int Function() lastErrorCode;
  final Pointer<Void> Function() cancelTokenNew;
  final void Function(Pointer<Void>) cancelTokenCancel;
  final NativeFinalizer cancelTokenFinalizer;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) textHelper;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Pointer<Utf8>>) matcherOpen;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, int, Pointer<Uint8>, int) matcherFind;
  final NativeFinalizer matcherFinalizer;
  final int Function(Pointer<Uint8>, Pointer<Uint64>, int, Pointer<Uint8>, int, Pointer<Uint64>) bookContentFingerprint;
  final int Function(Pointer<Void>) countNeedsText;
  final int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) countBatch;
  final Pointer<Utf8> Function(Pointer<Void>) searchCounts;
  final Pointer<Utf8> Function(Pointer<Void>) searchInfo;
  final NativeFinalizer indexCloseFinalizer;

  // User index (issue #44).
  late final int Function() userIdBase =
      lib.lookupFunction<Uint64 Function(), int Function()>('se_user_id_base');
  late final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) userIndexCreate = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
      Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_user_index_create');
  late final Pointer<Void> Function(Pointer<Uint8>, int) userIndexOpen =
      lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size), Pointer<Void> Function(Pointer<Uint8>, int)>(
          'se_user_index_open');
  late final Pointer<Void> Function(Pointer<Void>) userIndexHandle =
      lib.lookupFunction<Pointer<Void> Function(Pointer<Void>), Pointer<Void> Function(Pointer<Void>)>(
          'se_user_index_handle');
  late final void Function(Pointer<Void>) userIndexClose = lib.lookupFunction<_CloseC, _CloseD>('se_user_index_close');
  late final NativeFinalizer userIndexCloseFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_user_index_close').cast());
  late final int Function(Pointer<Void>, Pointer<Void>) indexAttachUser =
      lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Void>), int Function(Pointer<Void>, Pointer<Void>)>(
          'se_index_attach_user');
  /// `se_index_scope_of` / `se_writer_scope_of` (the writer's: as of its last
  /// commit): 1 = found (written to the out pointer), 0 = none, < 0 = error.
  late final int Function(Pointer<Void>, int, Pointer<Uint64>) indexScopeOf = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Uint64, Pointer<Uint64>),
      int Function(Pointer<Void>, int, Pointer<Uint64>)>('se_index_scope_of');
  late final int Function(Pointer<Void>, int, Pointer<Uint64>) writerScopeOf = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Uint64, Pointer<Uint64>),
      int Function(Pointer<Void>, int, Pointer<Uint64>)>('se_writer_scope_of');

  /// `se_index_scope_before` / `se_writer_scope_before`: the scope value of
  /// the group's document with the greatest sort value below the given one.
  late final int Function(Pointer<Void>, int, int, Pointer<Uint64>) indexScopeBefore = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Uint64, Uint64, Pointer<Uint64>),
      int Function(Pointer<Void>, int, int, Pointer<Uint64>)>('se_index_scope_before');
  late final int Function(Pointer<Void>, int, int, Pointer<Uint64>) writerScopeBefore = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Uint64, Uint64, Pointer<Uint64>),
      int Function(Pointer<Void>, int, int, Pointer<Uint64>)>('se_writer_scope_before');

  late final int Function(Pointer<Void>, Pointer<Uint8>, int) writerPutDocument = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_put_document');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) writerDocBegin = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_doc_begin');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) writerDocLines = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_doc_lines');
  late final int Function(Pointer<Void>) writerDocEnd =
      lib.lookupFunction<Int64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_writer_doc_end');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) writerDeleteDocuments = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_delete_documents');
  late final Pointer<Utf8> Function(Pointer<Void>) indexDocuments =
      lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>), Pointer<Utf8> Function(Pointer<Void>)>(
          'se_index_documents');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int) indexLineSources = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, Size),
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int)>('se_index_line_sources');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int) indexLineHashes = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, Size),
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int)>('se_index_line_hashes');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int) indexLineTexts = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, Size),
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint64>, int)>('se_index_line_texts');

  // Generic documents index over a host-declared schema (ABI 42).
  late final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) docsCreate = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
      Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_docs_create');
  late final Pointer<Void> Function(Pointer<Uint8>, int) docsOpen =
      lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size), Pointer<Void> Function(Pointer<Uint8>, int)>(
          'se_docs_open');
  late final void Function(Pointer<Void>) docsClose = lib.lookupFunction<_CloseC, _CloseD>('se_docs_close');
  late final NativeFinalizer docsCloseFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_docs_close').cast());
  late final Pointer<Utf8> Function(Pointer<Void>) docsInfo =
      lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>), Pointer<Utf8> Function(Pointer<Void>)>('se_docs_info');
  late final int Function(Pointer<Void>) docsReload =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_reload');
  late final Pointer<Void> Function(Pointer<Void>, int, int) docsWriterOpen = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Void>, Uint64, Uint32),
      Pointer<Void> Function(Pointer<Void>, int, int)>('se_docs_writer_open');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) docsWriterAdd = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_docs_writer_add');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) docsWriterDelete = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_docs_writer_delete');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) docsWriterCommit = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_docs_writer_commit');
  late final int Function(Pointer<Void>) docsWriterRollback =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_writer_rollback');
  late final int Function(Pointer<Void>) docsWriterMerge =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_writer_merge');
  late final void Function(Pointer<Void>) docsWriterClose =
      lib.lookupFunction<_CloseC, _CloseD>('se_docs_writer_close');
  late final NativeFinalizer docsWriterCloseFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_docs_writer_close').cast());
  late final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>) docsSearch =
      lib.lookupFunction<
          Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Uint8>, Size, Pointer<Void>),
          Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint8>, int, Pointer<Void>)>('se_docs_search');
  late final void Function(Pointer<Void>) docsMatchesFree =
      lib.lookupFunction<_CloseC, _CloseD>('se_docs_matches_free');
  late final NativeFinalizer docsMatchesFreeFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_docs_matches_free').cast());
  late final int Function(Pointer<Void>) docsMatchesCount =
      lib.lookupFunction<Uint64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_matches_count');
  late final int Function(Pointer<Void>, Pointer<Uint64>) docsMatchesAddresses = lib.lookupFunction<
      Uint64 Function(Pointer<Void>, Pointer<Uint64>),
      int Function(Pointer<Void>, Pointer<Uint64>)>('se_docs_matches_addresses');
  late final int Function(Pointer<Void>, Pointer<Float>) docsMatchesScores = lib.lookupFunction<
      Uint64 Function(Pointer<Void>, Pointer<Float>),
      int Function(Pointer<Void>, Pointer<Float>)>('se_docs_matches_scores');
  late final int Function(Pointer<Void>, int, Pointer<Uint64>, Pointer<Uint64>) docsMatchesColumnSize =
      lib.lookupFunction<
          Int32 Function(Pointer<Void>, Uint32, Pointer<Uint64>, Pointer<Uint64>),
          int Function(Pointer<Void>, int, Pointer<Uint64>, Pointer<Uint64>)>('se_docs_matches_column_size');
  late final int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint64>) docsMatchesNumbers =
      lib.lookupFunction<
          Int32 Function(Pointer<Void>, Uint32, Pointer<Uint32>, Pointer<Uint64>),
          int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint64>)>('se_docs_matches_numbers');
  late final int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint32>, Pointer<Uint8>) docsMatchesBlobs =
      lib.lookupFunction<
          Int32 Function(Pointer<Void>, Uint32, Pointer<Uint32>, Pointer<Uint32>, Pointer<Uint8>),
          int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint32>, Pointer<Uint8>)>('se_docs_matches_blobs');
  late final int Function(Pointer<Void>, int) docsMatchesPositionsSize =
      lib.lookupFunction<Uint64 Function(Pointer<Void>, Uint32), int Function(Pointer<Void>, int)>(
          'se_docs_matches_positions_size');
  late final int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint32>) docsMatchesPositions =
      lib.lookupFunction<
          Int32 Function(Pointer<Void>, Uint32, Pointer<Uint32>, Pointer<Uint32>),
          int Function(Pointer<Void>, int, Pointer<Uint32>, Pointer<Uint32>)>('se_docs_matches_positions');
  late final int Function(Pointer<Void>) docsMatchesPresenceWords =
      lib.lookupFunction<Uint64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_matches_presence_words');
  late final int Function(Pointer<Void>, Pointer<Uint64>) docsMatchesPresence = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Uint64>), int Function(Pointer<Void>, Pointer<Uint64>)>('se_docs_matches_presence');
  late final int Function(Pointer<Void>) docsMatchesFlagWords =
      lib.lookupFunction<Uint64 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_matches_flag_words');
  late final int Function(Pointer<Void>, Pointer<Uint64>) docsMatchesFlags = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Uint64>), int Function(Pointer<Void>, Pointer<Uint64>)>('se_docs_matches_flags');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Void>, int) docsMatchesDocument = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Void>, Uint64),
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Void>, int)>('se_docs_matches_document');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint8>, int, int) docsTerms =
      lib.lookupFunction<
          Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Uint8>, Size, Uint64),
          Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint8>, int, int)>('se_docs_terms');
  final NativeFinalizer writerCloseFinalizer;
  final NativeFinalizer searchCloseFinalizer;
  final void Function(Pointer<Void>) indexClose;
  final void Function(Pointer<Void>) writerClose;
  final void Function(Pointer<Void>) searchClose;

  static SeforimNative? _instance;

  /// The platform file name of the library.
  static String get defaultFileName {
    if (Platform.isWindows) return 'seforim_search_native.dll';
    if (Platform.isMacOS || Platform.isIOS) return 'libseforim_search_native.dylib';
    return 'libseforim_search_native.so';
  }

  /// Loads the library once. Call before any other API to choose the path;
  /// otherwise the first use loads it with the default resolution.
  static SeforimNative load([String? path]) {
    final existing = _instance;
    if (existing != null) return existing;
    path ??= Platform.environment['SEFORIM_SEARCH_NATIVE'];
    path ??= _bundledAssetPath();
    final DynamicLibrary lib;
    if (Platform.isIOS && path == null) {
      lib = DynamicLibrary.process(); // statically linked into the app
    } else {
      lib = DynamicLibrary.open(path ?? defaultFileName);
    }
    checkAbi(lib, path ?? defaultFileName);
    return _instance = SeforimNative._(lib);
  }

  static String? _bundledAssetPath() {
    try {
      final p = _assetLibraryPath().toDartString();
      return p.isEmpty ? null : p;
    } on Object {
      return null; // no native asset bundled
    }
  }

  /// The C ABI version of [lib] (0 for a library older than ABI versioning).
  static int abiVersionOf(DynamicLibrary lib) {
    if (!lib.providesSymbol('se_abi_version')) return 0;
    return lib.lookupFunction<Uint32 Function(), int Function()>('se_abi_version')();
  }

  /// Throws [NativeAbiMismatchException] unless [lib]'s ABI version is
  /// [expected]; [requested] names the library when the OS cannot tell its path.
  static void checkAbi(DynamicLibrary lib, String requested, {int expected = seforimAbiVersion}) {
    final loaded = abiVersionOf(lib);
    if (loaded == expected) return;
    var where = requested;
    if (lib.providesSymbol('se_native_library_path')) {
      final p = lib.lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>('se_native_library_path')()
          .toDartString();
      if (p.isNotEmpty) where = p;
    }
    throw NativeAbiMismatchException(expected, loaded, where);
  }

  static SeforimNative get instance => _instance ?? load();

  /// The native library's version.
  String get nativeVersion => version().toDartString();

  // ── helpers ──

  SeforimEngineException error([String fallback = 'native call failed']) {
    final msg = lastError().toDartString();
    final text = msg.isEmpty ? fallback : msg;
    if (lastErrorCancelled() != 0) return SearchCancelledException(text);
    final code = SeforimErrorCode.fromNative(lastErrorCode());
    return code == SeforimErrorCode.staleResume ? StaleResumeException(text) : SeforimEngineException(text, code);
  }

  Pointer<Void> checkPtr(Pointer<Void> p) {
    if (p == nullptr) throw error();
    return p;
  }

  void checkStatus(int status) {
    if (status != 0) throw error();
  }

  /// Copies and frees engine-owned UTF-8 bytes given as pointer + length
  /// (an embedded NUL is kept).
  String takeBytes(Pointer<Uint8> p, int len) {
    if (p == nullptr) throw error();
    try {
      return utf8.decode(p.asTypedList(len));
    } finally {
      bytesFree(p, len);
    }
  }

  /// Takes an engine-owned JSON string and frees it.
  String takeString(Pointer<Utf8> s) {
    if (s == nullptr) throw error();
    try {
      return s.toDartString();
    } finally {
      stringFree(s.cast());
    }
  }

  /// Copies an engine-owned u32 buffer and frees it.
  Uint32List takeBuffer(SeBuffer b) {
    try {
      if (b.data == nullptr) {
        final msg = lastError().toDartString();
        if (msg.isNotEmpty) throw error();
        return Uint32List(0);
      }
      return Uint32List.fromList(b.data.asTypedList(b.len));
    } finally {
      bufferFree(b);
    }
  }
}

/// UTF-8 bytes of [s] in native memory (at least 1 byte, so never null).
/// Returns pointer and byte length.
(Pointer<Uint8>, int) utf8Native(String s, Allocator alloc) {
  final bytes = utf8.encode(s);
  final p = alloc<Uint8>(bytes.isEmpty ? 1 : bytes.length);
  p.asTypedList(bytes.length).setAll(0, bytes);
  return (p, bytes.length);
}

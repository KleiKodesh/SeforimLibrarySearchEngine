import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

/// What kind of failure a [SeforimEngineException] is (C ABI 94,
/// `se_last_error_kind`: read from the engine's error itself, never its text).
enum EngineErrorKind {
  /// None of the kinds below (a request the index cannot serve, a bug...).
  other,

  /// The search's cancel token was cancelled.
  cancelled,

  /// Held elsewhere for now (another process updates the index, a lock file
  /// is taken): keep the current snapshot and retry later.
  busy,

  /// The index must be built again (an older or another layout, or damage
  /// the engine detects, e.g. a segment without its positions file).
  needsRebuild,

  /// A resume found the index changed since the first page.
  staleResume,

  /// An I/O failure that may pass (access denied, a file in use, out of
  /// memory or handles, interrupted): the index is not known to be bad.
  passing,

  /// The index's files are missing or corrupted: build it again.
  damaged,

  /// A saved matcher's bytes (`Highlighter.open`) are damaged or of another
  /// version: search again and save it anew.
  savedMatcher;

  /// The kind of the C ABI's value (1..8; anything else: [other]).
  static EngineErrorKind ofWire(int v) => v >= 1 && v <= values.length ? values[v - 1] : other;
}

/// Thrown when the native engine reports an error.
class SeforimEngineException implements Exception {
  SeforimEngineException(this.message, {this.errorKind = EngineErrorKind.other});
  final String message;

  /// The failure's kind (the engine's, for errors it reports).
  final EngineErrorKind errorKind;
  @override
  String toString() => 'SeforimEngineException: $message';
}

/// The fixed start of the engine's error for an index of an older layout
/// that is not read (a contract of the C ABI): delete the directory, create
/// the index fresh and feed its documents again.
const String indexNeedsRebuildPrefix = 'index needs rebuild: ';

/// True when [error] is the engine's "index needs rebuild" error
/// ([EngineErrorKind.needsRebuild]).
bool isIndexNeedsRebuild(Object error) => error is SeforimEngineException && error.errorKind == EngineErrorKind.needsRebuild;

/// The fixed start of the engine's busy error (C ABI 70): another process
/// holds the index's update lock (the message names the owner), or the index
/// is being replaced elsewhere. Keep searching the current snapshot and retry
/// later (`UpdateLock.ownerOf` says who).
const String engineBusyPrefix = 'busy: ';

/// True when [error] is the engine's busy error ([EngineErrorKind.busy]).
bool isEngineBusy(Object error) => error is SeforimEngineException && error.errorKind == EngineErrorKind.busy;

/// Thrown when the [SearchCancelToken] of a search, a merge or a sidecar build was cancelled.
class SearchCancelledException extends SeforimEngineException {
  SearchCancelledException(super.message) : super(errorKind: EngineErrorKind.cancelled);
  @override
  String toString() => 'SearchCancelledException: $message';
}

/// Thrown when a resume ([SearchOptions.afterPosition] with
/// [SearchOptions.resumeStamp]) found the index changed since the first
/// page: restart the search from the start (issue #12).
class StaleResumeException extends SeforimEngineException {
  StaleResumeException(super.message) : super(errorKind: EngineErrorKind.staleResume);
  @override
  String toString() => 'StaleResumeException: $message';
}

/// The C ABI version this package was built for: the native library's
/// `se_abi_version()` must return exactly this (`SE_ABI_VERSION` (engine/src/ffi.rs);
/// `dev/release/check_sync.py` keeps the two in sync).
const int seforimAbiVersion = 98;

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
    symbol: 'se_native_library_path', assetId: 'package:otzaria_search/seforim_search_native')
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
/// cargo build or local file: see README), else the platform file name
/// (`seforim_search_native.dll` / `libseforim_search_native.so` /
/// `libseforim_search_native.dylib`) through the OS loader search path.
/// Every load checks the library's C ABI version ([seforimAbiVersion]).
final class SeforimNative {
  SeforimNative._(this.lib)
      : version = lib.lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>('se_version'),
        buildInfo = lib.lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>('se_build_info'),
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
        indexBuildFmSidecar = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Void>),
            int Function(Pointer<Void>, Pointer<Void>)>('se_index_build_fm_sidecar'),
        indexHasFmSidecar = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_has_fm_sidecar'),
        indexSetFmAutoRepair = lib.lookupFunction<Int32 Function(Pointer<Void>, Int32), int Function(Pointer<Void>, int)>(
            'se_index_set_fm_auto_repair'),
        indexFmSidecarRebuilding = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_index_fm_sidecar_rebuilding'),
        indexFmSidecarProblem = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_index_fm_sidecar_problem'),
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
        searchWindowTerms = lib.lookupFunction<SeBuffer Function(Pointer<Void>, Pointer<Uint64>, Size),
            SeBuffer Function(Pointer<Void>, Pointer<Uint64>, int)>('se_search_window_terms'),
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
        writerRollback = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_writer_rollback'),
        writerMergeAndClose = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Void>),
            int Function(Pointer<Void>, Pointer<Void>)>('se_writer_merge_and_close'),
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
        findInTexts = lib.lookupFunction<
            Pointer<Utf8> Function(Pointer<Uint8>, Size, Pointer<Pointer<Uint8>>, Pointer<Size>, Size, Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Pointer<Uint8>>, Pointer<Size>, int, Pointer<Void>)>(
            'se_find_in_texts'),
        takeNewTerms = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_take_new_terms'),
        groupTerms = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>),
            Pointer<Utf8> Function(Pointer<Void>)>('se_search_group_terms'),
        searchCancellable = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>)>('se_search_cancellable'),
        searchStream = lib.lookupFunction<
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Void>),
            Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>)>('se_search_stream'),
        searchStreamPull = lib.lookupFunction<Int32 Function(Pointer<Void>, Uint64, Int64),
            int Function(Pointer<Void>, int, int)>('se_search_stream_pull'),
        lastErrorCancelled = lib.lookupFunction<Int32 Function(), int Function()>('se_last_error_cancelled'),
        lastErrorKind = lib.lookupFunction<Uint32 Function(), int Function()>('se_last_error_kind'),
        cancelTokenNew = lib.lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>('se_cancel_token_new'),
        cancelTokenCancel = lib.lookupFunction<_CloseC, _CloseD>('se_cancel_token_cancel'),
        cancelTokenFinalizer =
            NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_cancel_token_free').cast()),
        regexPlan = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_regex_plan'),
        termRegexOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int)>('se_term_regex_open'),
        termRegexIsMatch = lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
            int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_term_regex_is_match'),
        termRegexFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_term_regex_free').cast()),
        lineRegexOpen = lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size),
            Pointer<Void> Function(Pointer<Uint8>, int)>('se_line_regex_open'),
        lineRegexFind = lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size),
            Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int)>('se_line_regex_find'),
        lineRegexFinalizer = NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_line_regex_free').cast()),
        countNeedsText = lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>(
            'se_search_count_needs_text'),
        countBatch = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Size),
            int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int)>('se_search_count_batch'),
        countBatchPassing = lib.lookupFunction<
            Int64 Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Size, Pointer<Uint8>),
            int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int,
                Pointer<Uint8>)>('se_search_count_batch_passing'),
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
  final Pointer<Utf8> Function() buildInfo;
  final Pointer<Utf8> Function() lastError;
  final void Function(Pointer<Void>) stringFree;
  final void Function(SeBuffer) bufferFree;
  final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) indexCreate;
  final Pointer<Void> Function(Pointer<Uint8>, int) indexOpen;
  final int Function(Pointer<Uint8>, int) indexExists;
  final Pointer<Utf8> Function(Pointer<Void>) indexInfo;
  final Pointer<Uint8> Function(Pointer<Uint8>, int, Pointer<Size>) reducePairedReadings;
  final void Function(Pointer<Uint8>, int) bytesFree;
  final int Function(Pointer<Void>, Pointer<Void>) indexBuildFmSidecar;
  final int Function(Pointer<Void>) indexHasFmSidecar;
  final int Function(Pointer<Void>, int) indexSetFmAutoRepair;
  final int Function(Pointer<Void>) indexFmSidecarRebuilding;
  final Pointer<Utf8> Function(Pointer<Void>) indexFmSidecarProblem;
  final int Function(Pointer<Void>) indexNumLines;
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
  final SeBuffer Function(Pointer<Void>, Pointer<Uint64>, int) searchWindowTerms;
  final int Function(Pointer<Void>, int, int, Pointer<Uint32>) searchCopyWindows;
  final SeBuffer Function(Pointer<Void>, Pointer<Uint32>, Pointer<Pointer<Uint8>>, Pointer<Size>,
      Pointer<Pointer<Uint8>>, Pointer<Size>, int) finishWindows;
  final SeBuffer Function(
      Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) locatePairs;
  final int Function(
      Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) countBatchPairs;
  final int Function(Pointer<Void>, Pointer<Uint8>, int) writerCommit;
  final int Function(Pointer<Void>) writerRollback;
  final int Function(Pointer<Void>, Pointer<Void>) writerMergeAndClose;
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
  final Pointer<Utf8> Function(Pointer<Uint8>, int, Pointer<Pointer<Uint8>>, Pointer<Size>, int, Pointer<Void>) findInTexts;
  final SeBuffer Function(Pointer<Void>, Pointer<Int64>, Pointer<Size>, int, Pointer<Uint64>,
      Pointer<Pointer<Uint8>>, Pointer<Size>) locateLines;
  final Pointer<Utf8> Function(Pointer<Void>) takeNewTerms;
  final Pointer<Utf8> Function(Pointer<Void>) groupTerms;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>) searchCancellable;
  final Pointer<Void> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>) searchStream;
  final int Function(Pointer<Void>, int, int) searchStreamPull;
  final int Function() lastErrorCancelled;
  final int Function() lastErrorKind;
  final Pointer<Void> Function() cancelTokenNew;
  final void Function(Pointer<Void>) cancelTokenCancel;
  final NativeFinalizer cancelTokenFinalizer;
  final Pointer<Utf8> Function(Pointer<Uint8>, int) regexPlan;
  final Pointer<Void> Function(Pointer<Uint8>, int) termRegexOpen;
  final int Function(Pointer<Void>, Pointer<Uint8>, int) termRegexIsMatch;
  final NativeFinalizer termRegexFinalizer;
  final Pointer<Void> Function(Pointer<Uint8>, int) lineRegexOpen;
  final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int) lineRegexFind;
  final NativeFinalizer lineRegexFinalizer;
  final int Function(Pointer<Void>) countNeedsText;
  final int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int) countBatch;
  final int Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, int, Pointer<Uint8>) countBatchPassing;
  final Pointer<Utf8> Function(Pointer<Void>) searchCounts;
  final Pointer<Utf8> Function(Pointer<Void>) searchInfo;
  final NativeFinalizer indexCloseFinalizer;

  // Shareable indexes and peers, write rules, own columns (C ABI 67).
  late final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) sharedIndexCreate = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
      Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_shared_index_create');
  late final Pointer<Void> Function(Pointer<Uint8>, int) sharedIndexOpen =
      lib.lookupFunction<Pointer<Void> Function(Pointer<Uint8>, Size), Pointer<Void> Function(Pointer<Uint8>, int)>(
          'se_shared_index_open');
  late final Pointer<Void> Function(Pointer<Void>) sharedIndexHandle =
      lib.lookupFunction<Pointer<Void> Function(Pointer<Void>), Pointer<Void> Function(Pointer<Void>)>(
          'se_shared_index_handle');
  late final void Function(Pointer<Void>) sharedIndexClose = lib.lookupFunction<_CloseC, _CloseD>('se_shared_index_close');
  late final void Function(Pointer<Void>) indexCloseWait = lib.lookupFunction<_CloseC, _CloseD>('se_index_close_wait');
  late final void Function(Pointer<Void>) sharedIndexCloseWait =
      lib.lookupFunction<_CloseC, _CloseD>('se_shared_index_close_wait');
  late final NativeFinalizer sharedIndexCloseFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_shared_index_close').cast());
  late final int Function(Pointer<Void>, Pointer<Pointer<Void>>, int) indexAttachPeers = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Pointer<Void>>, Size),
      int Function(Pointer<Void>, Pointer<Pointer<Void>>, int)>('se_index_attach_peers');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) indexSetRules = lib.lookupFunction<
      Int32 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_index_set_rules');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) writerAddLinesValues = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size),
      int Function(Pointer<Void>, Pointer<Uint8>, int)>('se_writer_add_lines_values');
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint64>, int) indexStoredTexts =
      lib.lookupFunction<Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Uint64>, Size),
          Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint64>, int)>('se_index_stored_texts');
  /// `se_search_count`: a search's totals without its hits, JSON (null on error).
  late final Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>) searchCount = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Void>),
      Pointer<Utf8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Void>)>('se_search_count');

  /// `se_search_window_words`: hits' windows with their words, from one read.
  late final SeBuffer Function(Pointer<Void>, int, int) searchWindowWords = lib.lookupFunction<
      SeBuffer Function(Pointer<Void>, Uint64, Uint64),
      SeBuffer Function(Pointer<Void>, int, int)>('se_search_window_words');

  /// `se_search_save_matcher`: a search's matcher as bytes ([bytesFree]); null on error.
  late final Pointer<Uint8> Function(Pointer<Void>, Pointer<Size>) searchSaveMatcher = lib.lookupFunction<
      Pointer<Uint8> Function(Pointer<Void>, Pointer<Size>),
      Pointer<Uint8> Function(Pointer<Void>, Pointer<Size>)>('se_search_save_matcher');

  /// `se_highlighter_open`: a saved matcher opened with no index; null on error.
  late final Pointer<Void> Function(Pointer<Uint8>, int, int, int) highlighterOpen = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Uint32, Uint32),
      Pointer<Void> Function(Pointer<Uint8>, int, int, int)>('se_highlighter_open');
  late final SeBuffer Function(
          Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>, int)
      highlighterHighlight = lib.lookupFunction<
          SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
              Pointer<Size>, Size),
          SeBuffer Function(Pointer<Void>, Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>,
              Pointer<Size>, int)>('se_highlighter_highlight');
  late final Pointer<Utf8> Function(Pointer<Void>) highlighterTakeNewTerms = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>), Pointer<Utf8> Function(Pointer<Void>)>('se_highlighter_take_new_terms');
  late final void Function(Pointer<Void>) highlighterClose =
      lib.lookupFunction<_CloseC, _CloseD>('se_highlighter_close');
  late final NativeFinalizer highlighterCloseFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_highlighter_close').cast());

  /// `se_index_first_values`: each key's first value of a u64 column; 0 = done, < 0 = error.
  late final int Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint64>, int, Pointer<Uint64>) indexFirstValues =
      lib.lookupFunction<Int32 Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Uint64>, Size, Pointer<Uint64>),
          int Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Uint64>, int, Pointer<Uint64>)>('se_index_first_values');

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


  // One index directory, several processes (ABI 70).
  late final Pointer<Void> Function(Pointer<Uint8>, int, int) indexOpenEx = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Uint32), Pointer<Void> Function(Pointer<Uint8>, int, int)>('se_index_open_ex');
  late final Pointer<Void> Function(Pointer<Uint8>, int, int) sharedIndexOpenEx = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Uint32),
      Pointer<Void> Function(Pointer<Uint8>, int, int)>('se_shared_index_open_ex');
  late final Pointer<Void> Function(Pointer<Uint8>, int, int) docsOpenEx = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Uint32), Pointer<Void> Function(Pointer<Uint8>, int, int)>('se_docs_open_ex');
  // Index lifecycle (ABI 83).
  /// `se_writer_close_wait`: closes a writer and waits for its running merges.
  late final int Function(Pointer<Void>) writerCloseWait =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_writer_close_wait');
  /// `se_index_format`: the engine's index format number.
  late final int Function() indexFormat = lib.lookupFunction<Uint32 Function(), int Function()>('se_index_format');
  /// `se_set_search_threads`: the search's thread limit (0 = one per core).
  late final int Function(int) setSearchThreads =
      lib.lookupFunction<Int32 Function(Uint32), int Function(int)>('se_set_search_threads');
  late final int Function(Pointer<Void>) indexChanged =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_index_changed');
  late final int Function(Pointer<Void>) indexReloadIfChanged =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_index_reload_if_changed');
  late final int Function(Pointer<Void>) docsChanged =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_changed');
  late final int Function(Pointer<Void>) docsReloadIfChanged =
      lib.lookupFunction<Int32 Function(Pointer<Void>), int Function(Pointer<Void>)>('se_docs_reload_if_changed');
  late final Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int) updateLockTake = lib.lookupFunction<
      Pointer<Void> Function(Pointer<Uint8>, Size, Pointer<Uint8>, Size),
      Pointer<Void> Function(Pointer<Uint8>, int, Pointer<Uint8>, int)>('se_update_lock_take');
  late final void Function(Pointer<Void>) updateLockFree = lib.lookupFunction<_CloseC, _CloseD>('se_update_lock_free');
  late final NativeFinalizer updateLockFreeFinalizer =
      NativeFinalizer(lib.lookup<NativeFunction<_CloseC>>('se_update_lock_free').cast());
  late final Pointer<Utf8> Function(Pointer<Uint8>, int) updateOwner = lib.lookupFunction<
      Pointer<Utf8> Function(Pointer<Uint8>, Size), Pointer<Utf8> Function(Pointer<Uint8>, int)>('se_update_owner');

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

  // zstd frames decoded with a database's dictionaries (se_zstd_*; zstd.dart EngineZstdDecoder)
  late final Pointer<Void> Function() zstdDecoderOpen =
      lib.lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>('se_zstd_decoder_open');
  late final int Function(Pointer<Void>, Pointer<Uint8>, int) zstdDecoderAddDict = lib.lookupFunction<
      Int64 Function(Pointer<Void>, Pointer<Uint8>, Size), int Function(Pointer<Void>, Pointer<Uint8>, int)>(
      'se_zstd_decoder_add_dict');
  late final Pointer<Uint8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Size>) zstdDecode =
      lib.lookupFunction<Pointer<Uint8> Function(Pointer<Void>, Pointer<Uint8>, Size, Pointer<Size>),
          Pointer<Uint8> Function(Pointer<Void>, Pointer<Uint8>, int, Pointer<Size>)>('se_zstd_decode');
  late final void Function(Pointer<Void>) zstdDecoderFree =
      lib.lookupFunction<_CloseC, _CloseD>('se_zstd_decoder_free');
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

  /// The native library's build information (C ABI 84): `version`, `abi`, `git_sha` (the
  /// commit it was built from; empty when the build knew none), `target`, `profile` and
  /// `features` (`onnx`, `faiss`, `semantic_test`).
  Map<String, Object?> get nativeBuildInfo =>
      (jsonDecode(buildInfo().toDartString()) as Map).cast<String, Object?>();

  // ── helpers ──

  SeforimEngineException error([String fallback = 'native call failed']) {
    final msg = lastError().toDartString();
    final text = msg.isEmpty ? fallback : msg;
    final kind = EngineErrorKind.ofWire(lastErrorKind());
    if (kind == EngineErrorKind.cancelled || lastErrorCancelled() != 0) return SearchCancelledException(text);
    if (kind == EngineErrorKind.staleResume) return StaleResumeException(text);
    return SeforimEngineException(text, errorKind: kind);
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

// The thin app API of the Otzaria package: what an app (and the Otzaria demo /
// test project) calls. Open a library, read the index status, build / update
// the index, search (pages with ready snippets and texts), cancel. Everything
// else in the package (db/, build/, update/, query/, semantic/, engine/) stays
// public for the calls a screen needs beyond these.
import 'dart:async';

import '../build/index_builder.dart';
import '../db/grouping.dart';
import '../db/library.dart';
import '../db/seforim_db.dart';
import '../engine/engine.dart';

/// seforim.db + its index, opened for an app.
final class OtzariaLibrary {
  OtzariaLibrary._(this.library, this.dbPath);

  /// The ready-made host layer under this API (worker isolate, data source,
  /// user documents, semantic search).
  final SeforimLibrary library;

  /// The seforim.db this library reads.
  final String dbPath;

  StreamSubscription<ResultPage>? _current;
  SearchCancelToken? _token;

  /// Loads the engine's native library ([nativePath], else the default
  /// lookup). Call once before any other call.
  static void loadEngine([String? nativePath]) => SeforimNative.load(nativePath);

  /// seforim.db at its usual install locations; null when not found.
  static String? findDatabase() => defaultDbPath();

  /// The index's state at [indexDir]: missing, building, ready, outdated or
  /// unreadable.
  static IndexStatus status(String indexDir, {IndexOptions? options}) =>
      SeforimLibrary.indexStatus(indexDir, options: options);

  /// True when [indexDir] needs [buildOrUpdate] before [open].
  static bool needsBuild(String indexDir, {IndexOptions? options}) =>
      SeforimLibrary.needsBuild(indexDir, options: options);

  /// Builds the index from [dbPath] when missing or stale, else applies the
  /// per-book update. Progress until [IndexBuildStage.done]; completing
  /// [cancel] stops it (a build resumes later).
  static Stream<IndexBuildProgress> buildOrUpdate(String dbPath, String indexDir,
          {IndexOptions options = const IndexOptions(), Future<void>? cancel, String? nativePath, String? zstdLib}) =>
      SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath, zstdLib: zstdLib), indexDir,
          options: options, cancel: cancel, nativePath: nativePath);

  /// Opens the library: the index at [indexDir] on a worker isolate, seforim.db
  /// at [dbPath] (default: [findDatabase]).
  static Future<OtzariaLibrary> open(String indexDir,
      {String? dbPath, String? zstdLib, String? nativePath, String? userIndexDir, bool createUserIndex = false}) async {
    final path = dbPath ?? findDatabase() ?? (throw StateError('seforim.db not found'));
    final db = SeforimDb.open(path, zstdLib: zstdLib);
    try {
      final lib = await SeforimLibrary.open(indexDir,
          source: db,
          closeSource: true,
          userIndexDir: userIndexDir,
          createUserIndex: createUserIndex,
          nativePath: nativePath);
      return OtzariaLibrary._(lib, path);
    } catch (_) {
      db.close();
      rethrow;
    }
  }

  /// Book titles by id (virtual notes books included).
  Future<Map<int, String>> bookTitles() => library.bookTitles();

  /// Searches: pages of ready results (text, reference, snippet with its
  /// highlights) in the search's order. A new search cancels the previous
  /// one; [cancel] stops it on demand; cancelling the subscription does too.
  Stream<ResultPage> search(SearchOptions options,
      {int pageSize = 50,
      int offset = 0,
      int limit = 0,
      bool withCounts = false,
      SnippetMatchMode matchMode = SnippetMatchMode.bestWindow,
      Grouping? grouping}) {
    cancel();
    final token = _token = SearchCancelToken();
    final out = StreamController<ResultPage>();
    out.onListen = () {
      _current = library
          .search(options,
              cancel: token,
              pageSize: pageSize,
              offset: offset,
              limit: limit,
              withCounts: withCounts,
              matchMode: matchMode,
              grouping: grouping)
          .listen(out.add, onError: out.addError, onDone: out.close);
    };
    out.onPause = () => _current?.pause();
    out.onResume = () => _current?.resume();
    out.onCancel = () async {
      token.cancel();
      await _current?.cancel();
    };
    return out.stream;
  }

  /// Cancels the running search (if any).
  void cancel() {
    _token?.cancel();
    _token = null;
  }

  /// Exact totals: lines passing every filter, and per book.
  Future<HitCounts> counts(SearchOptions options) {
    cancel();
    return library.counts(options, cancel: _token = SearchCancelToken());
  }

  /// Every occurrence of [words] in one book (an opened book's find).
  Future<List<BookMatch>> findInBook(int bookId, List<String> words) => library.findInBook(bookId, words);

  /// Line texts by id, as stored (the host's DB read).
  Future<Map<int, String>> texts(List<int> lineIds) async => await library.source.lineTexts(lineIds);

  Future<void> close() async {
    cancel();
    await library.close();
  }
}

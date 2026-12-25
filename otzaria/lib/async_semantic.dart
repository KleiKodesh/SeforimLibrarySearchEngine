/// Semantic and combined search on a [SearchWorker]'s isolate: [AsyncSemanticEngine] (an
/// installed set opened there) and [AsyncHybridSession] (a combined result list paged there),
/// each call a Future, so the calling isolate (a UI) never blocks on a scan or a fusion. The
/// worker serves one call at a time (a scan waits for a full-text search sent before it; use a
/// second worker to run both at once). `SeforimLibrary` wraps these in one-call methods.
/// Import `package:otzaria_search/async_semantic.dart`.
library;

import 'dart:async';

import 'async_search.dart';
import 'native.dart' show SearchCancelledException;
import 'index.dart';
import 'semantic_search.dart';

/// The text source of an async combined search: the texts of [lineIds], aligned (null for a
/// line the host has none of); it runs on the calling isolate (the host's database).
typedef AsyncHybridTextSource = FutureOr<List<String?>> Function(List<int> lineIds);

/// The rows of book [bookId] for [HybridSearchRequest.relocateLines], on the calling isolate.
typedef AsyncHybridBookRowsSource = FutureOr<HybridBookRows> Function(int bookId);

SemanticCancelToken? _borrowed(int? address) => address == null ? null : SemanticCancelToken.borrowed(address);

/// [SemanticEngine] opened on a worker isolate: the same calls, each a Future. [close] when
/// done (closing the worker closes it too).
final class AsyncSemanticEngine {
  AsyncSemanticEngine._(this.worker, this.id);

  /// The worker the set is open on.
  final SearchWorker worker;

  /// Its id among the worker's objects ([WorkerObjects.get]).
  final int id;

  /// [SemanticEngine.open] on [worker].
  static Future<AsyncSemanticEngine> open(SearchWorker worker, String vectorsDir,
      {String? onnxRuntime, int? scanThreads}) async {
    final id = await worker.run<int>(_open(vectorsDir, onnxRuntime, scanThreads));
    return AsyncSemanticEngine._(worker, id);
  }

  static Object? Function(WorkerObjects) _open(String dir, String? onnx, int? threads) =>
      (o) => o.put(SemanticEngine.open(dir, onnxRuntime: onnx, scanThreads: threads));

  // -- the static calls on the worker (a scan of a set can take a while) --

  /// [SemanticEngine.vectorsInfo] on [worker].
  static Future<SemanticVectorsInfo?> vectorsInfo(SearchWorker worker, String vectorsDir) =>
      worker.run(_static(0, vectorsDir, null));

  /// [SemanticEngine.coverage] on [worker].
  static Future<SemanticCoverage> coverage(SearchWorker worker, String vectorsDir, {SemanticCancelToken? cancel}) =>
      worker.run(_static(1, vectorsDir, cancel?.address));

  /// [SemanticEngine.coveredBooks] on [worker].
  static Future<SemanticCoveredBooks> coveredBooks(SearchWorker worker, String vectorsDir,
          {SemanticCancelToken? cancel}) =>
      worker.run(_static(2, vectorsDir, cancel?.address));

  static Object? Function(WorkerObjects) _static(int op, String dir, int? cancel) => (_) => switch (op) {
        0 => SemanticEngine.vectorsInfo(dir),
        1 => SemanticEngine.coverage(dir, cancel: _borrowed(cancel)),
        _ => SemanticEngine.coveredBooks(dir, cancel: _borrowed(cancel)),
      };

  /// [SemanticEngine.modelCheck] on [worker].
  static Future<SemanticModelCheck> modelCheck(SearchWorker worker, String modelDir,
          {String? onnxRuntime, String? graph, String? text, SemanticCancelToken? cancel}) =>
      worker.run(_modelCheck(modelDir, onnxRuntime, graph, text, cancel?.address));

  static Object? Function(WorkerObjects) _modelCheck(String dir, String? onnx, String? graph, String? text, int? c) =>
      (_) => SemanticEngine.modelCheck(dir, onnxRuntime: onnx, graph: graph, text: text, cancel: _borrowed(c));

  /// [SemanticEngine.windowPassages] on [worker].
  static Future<List<String?>> windowPassages(SearchWorker worker, List<SemanticWindowLine> lines) =>
      worker.run(_windowPassages(lines));

  static Object? Function(WorkerObjects) _windowPassages(List<SemanticWindowLine> lines) =>
      (_) => SemanticEngine.windowPassages(lines);

  // -- the engine's calls --

  static Object? Function(WorkerObjects) _on(int id, Object? Function(SemanticEngine e) f) =>
      (o) => f(o.get<SemanticEngine>(id));

  Future<int> get libraryVersion => worker.run(_on(id, (e) => e.libraryVersion));

  Future<SemanticInfo> get info => worker.run(_on(id, (e) => e.info));

  Future<SemanticModelInfo> get modelInfo => worker.run(_on(id, (e) => e.modelInfo));

  Future<Map<String, Object?>> reload() => worker.run(_on(id, (e) => e.reload()));

  Future<SemanticResult> search(String query,
          {int k = 20, int offset = 0, List<int>? books, SemanticCancelToken? cancel}) =>
      worker.run(_search(id, query, k, offset, books, cancel?.address));

  static Object? Function(WorkerObjects) _search(int id, String q, int k, int offset, List<int>? books, int? c) =>
      _on(id, (e) => e.search(q, k: k, offset: offset, books: books, cancel: _borrowed(c)));

  Future<SemanticResult> similar(int bookId, int lineIndex,
          {int k = 20, List<int>? books, SemanticCancelToken? cancel}) =>
      worker.run(_similar(id, bookId, lineIndex, k, books, cancel?.address));

  static Object? Function(WorkerObjects) _similar(int id, int book, int line, int k, List<int>? books, int? c) =>
      _on(id, (e) => e.similar(book, line, k: k, books: books, cancel: _borrowed(c)));

  Future<Map<String, Object?>> nearest(Map<String, Object?> request, {SemanticCancelToken? cancel}) =>
      worker.run(_nearest(id, request, cancel?.address));

  static Object? Function(WorkerObjects) _nearest(int id, Map<String, Object?> r, int? c) =>
      _on(id, (e) => e.nearest(r, cancel: _borrowed(c)));

  Future<List<List<double>>> embed(List<String> texts, {bool asPassage = false, SemanticCancelToken? cancel}) =>
      worker.run(_embed(id, texts, asPassage, cancel?.address));

  static Object? Function(WorkerObjects) _embed(int id, List<String> t, bool passage, int? c) =>
      _on(id, (e) => e.embed(t, asPassage: passage, cancel: _borrowed(c)));

  Future<Map<String, Object?>> queryTokens(List<String> texts) => worker.run(_tokens(id, texts));

  static Object? Function(WorkerObjects) _tokens(int id, List<String> t) => _on(id, (e) => e.queryTokens(t));

  /// [SemanticEngine.relocate] on the worker.
  Future<List<int?>> relocate(int bookId, List<int> lines, List<String> rows,
          {List<SemanticBookNote> notes = const []}) =>
      worker.run(_relocate(id, bookId, lines, rows, notes));

  static Object? Function(WorkerObjects) _relocate(
          int id, int b, List<int> lines, List<String> rows, List<SemanticBookNote> notes) =>
      _on(id, (e) => e.relocate(b, lines, rows, notes: notes));

  Future<List<SemanticHighlight?>> highlights(String query, List<String> texts, {SemanticCancelToken? cancel}) =>
      worker.run(_highlights(id, query, texts, cancel?.address));

  static Object? Function(WorkerObjects) _highlights(int id, String q, List<String> t, int? c) =>
      _on(id, (e) => e.highlights(q, t, cancel: _borrowed(c)));

  Future<QuickHighlights> highlightsNow(String query, List<String> texts) => worker.run(_now(id, query, texts));

  static Object? Function(WorkerObjects) _now(int id, String q, List<String> t) => _on(id, (e) => e.highlightsNow(q, t));

  Future<Map<String, Object?>> compact({Map<String, Object?> policy = const {}, SemanticCancelToken? cancel}) =>
      worker.run(_compact(id, policy, cancel?.address));

  static Object? Function(WorkerObjects) _compact(int id, Map<String, Object?> p, int? c) =>
      _on(id, (e) => e.compact(policy: p, cancel: _borrowed(c)));

  Future<Map<String, Object?>> verify({SemanticCancelToken? cancel}) => worker.run(_verify(id, cancel?.address));

  static Object? Function(WorkerObjects) _verify(int id, int? c) => _on(id, (e) => e.verify(cancel: _borrowed(c)));

  Future<Map<String, Object?>> retirePrevious({SemanticCancelToken? cancel}) =>
      worker.run(_retire(id, cancel?.address));

  static Object? Function(WorkerObjects) _retire(int id, int? c) =>
      _on(id, (e) => e.retirePrevious(cancel: _borrowed(c)));

  /// Closes the set on the worker.
  Future<void> close() => worker.run(_close(id));

  static Object? Function(WorkerObjects) _close(int id) => (o) {
        (o.remove(id) as SemanticEngine?)?.close();
        return null;
      };
}

/// [HybridSession] on a worker isolate: a combined result list paged in order, each page a
/// Future. With [HybridSearchRequest.hostTexts] each page asks [texts] (on the calling isolate)
/// for the texts of only the lines its window ranks. [close] when the list closes (closing the
/// worker closes it too).
final class AsyncHybridSession {
  AsyncHybridSession._(this.worker, this.id, this.vectors, this.texts, this.bookRows);

  final SearchWorker worker;
  final int id;

  /// The semantic set the pages rank with (null: none, the full-text lines alone).
  final AsyncSemanticEngine? vectors;

  /// The text source of [HybridSearchRequest.hostTexts].
  final AsyncHybridTextSource? texts;

  /// The book rows source of [HybridSearchRequest.relocateLines] (called on the calling isolate,
  /// once per book the session's hits name).
  final AsyncHybridBookRowsSource? bookRows;

  /// A session of [request] on [worker] (whose index the pages search), ranked with [vectors]
  /// (open on the same worker).
  static Future<AsyncHybridSession> open(SearchWorker worker, HybridSearchRequest request,
      {AsyncSemanticEngine? vectors, AsyncHybridTextSource? texts, AsyncHybridBookRowsSource? bookRows}) async {
    if (vectors != null && !identical(vectors.worker, worker)) {
      throw ArgumentError('the semantic engine must be open on the same worker', 'vectors');
    }
    if (request.hostTexts && request.textColumn == null && texts == null) {
      throw ArgumentError('hostTexts needs a text source', 'texts');
    }
    if (request.relocateLines && bookRows == null) {
      throw ArgumentError('relocateLines needs a book rows source', 'bookRows');
    }
    final id = await worker.run<int>(_open(request));
    return AsyncHybridSession._(worker, id, vectors, texts, bookRows);
  }

  static Object? Function(WorkerObjects) _open(HybridSearchRequest r) => (o) => o.put(HybridSession(r));

  /// The page [offset] .. offset + [k]; [cancel] stops it ([SearchCancelledException]).
  Future<HybridSearchResult> page(int offset, int k, {SearchCancelToken? cancel}) async {
    // a Finalizable local of this async function: alive until it ends
    final SearchCancelToken? token = cancel;
    while (true) {
      final result = await worker.run<HybridSearchResult>(_page(id, vectors?.id, offset, k, token?.address ?? 0));
      final rows = bookRows;
      if (result.needBooks.isNotEmpty && rows != null) {
        // the set's lines are moved by the books' rows: given, the page runs again
        for (final b in result.needBooks) {
          if (token?.isCancelled ?? false) throw SearchCancelledException('cancelled');
          final book = await rows(b);
          await worker.run<void>(_addBook(id, b, book.rows, book.notes));
        }
        continue;
      }
      final source = texts;
      if (result.needTexts.isEmpty || source == null) return result;
      if (token?.isCancelled ?? false) throw SearchCancelledException('cancelled');
      final given = await source(result.needTexts);
      if (given.length != result.needTexts.length) {
        throw ArgumentError('the text source must give one text per line id', 'texts');
      }
      await worker.run<void>(_add(id, result.needTexts, given));
    }
  }

  static Object? Function(WorkerObjects) _page(int id, int? engine, int offset, int k, int cancel) =>
      (o) => o.get<HybridSession>(id).pageWithToken(o.index, offset, k,
          vectors: engine == null ? null : o.get<SemanticEngine>(engine), cancelAddress: cancel);

  static Object? Function(WorkerObjects) _addBook(
          int id, int book, List<String> rows, List<SemanticBookNote> notes) =>
      (o) {
        o.get<HybridSession>(id).addBookRows(book, rows, notes: notes);
        return null;
      };

  static Object? Function(WorkerObjects) _add(int id, List<int> ids, List<String?> texts) => (o) {
        o.get<HybridSession>(id).addTexts(ids, texts);
        return null;
      };

  /// [HybridSession.setVotes].
  Future<void> setVotes(List<HybridVote> votes) => worker.run(_votes(id, votes));

  static Object? Function(WorkerObjects) _votes(int id, List<HybridVote> v) => (o) {
        o.get<HybridSession>(id).setVotes(v);
        return null;
      };

  /// Frees the session on the worker.
  Future<void> close() => worker.run(_close(id));

  static Object? Function(WorkerObjects) _close(int id) => (o) {
        (o.remove(id) as HybridSession?)?.close();
        return null;
      };
}

/// One combined search page on a worker.
extension SearchWorkerHybrid on SearchWorker {
  /// [SeforimIndexHybrid.hybridSearch] on the worker's index, with [vectors] open on this
  /// worker; [texts] for [HybridSearchRequest.hostTexts].
  Future<HybridSearchResult> hybridSearch(HybridSearchRequest request,
      {AsyncSemanticEngine? vectors,
      SearchCancelToken? cancel,
      AsyncHybridTextSource? texts,
      AsyncHybridBookRowsSource? bookRows}) async {
    final session =
        await AsyncHybridSession.open(this, request, vectors: vectors, texts: texts, bookRows: bookRows);
    try {
      return await session.page(request.offset, request.k, cancel: cancel);
    } finally {
      await session.close();
    }
  }
}

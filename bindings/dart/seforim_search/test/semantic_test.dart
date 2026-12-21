import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/otzaria_semantic.dart';
import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

String? _nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/${SeforimNative.defaultFileName}');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

/// The fixture Rust writes (seforim-vectors the_hosts_verified_fixture_is_current):
/// book id:3, 8 dims, Otzaria line p = axis p, keyed by the production recipe.
String _fixture() {
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/semantic/seforim-vectors/tests/data/verified.oxv');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  throw StateError('verified.oxv not found');
}

/// The rows of book 3 (line ids 100..103; row 102 holds a newline: Otzaria lines 2 and 3).
const verifiedRows = [
  '<h1>Title of the book</h1>',
  'first line that is long enough to stand',
  'second\nthird line long enough to stand alone too',
  'fourth line long enough to stand alone here',
];

/// Writes book 3 with its chunk keys (as a build or a per-book update does).
void writeBook3(IndexWriter w, List<String> rows, {int firstId = 100, int position = 0}) {
  final ids = [for (var i = 0; i < rows.length; i++) firstId + i];
  w.deleteBook(3);
  w.setBookChunkKeys(ids, [for (final r in rows) Uint8List.fromList(utf8.encode(r))]);
  for (var i = 0; i < rows.length; i++) {
    w.add(LineDocument(lineId: ids[i], position: position + i, bookId: 3, text: rows[i]));
  }
}

Float32List axis(int a) => Float32List(8)..[a] = 1;

void main() {
  late Directory tmp;
  late String oxv;
  final native = _nativePath();

  setUpAll(() {
    SeforimNative.load(native);
    oxv = _fixture();
    tmp = Directory.systemTemp.createTempSync('se_dart_semantic_');
    final index = SeforimIndex.create(tmp.path);
    final w = index.openWriter(heapBytes: 30000000, threads: 1);
    writeBook3(w, verifiedRows);
    w.add(LineDocument(lineId: 200, position: 10, bookId: 9, text: 'first words elsewhere'));
    w.commit();
    w.close();
    index.close();
  });

  tearDownAll(() => tmp.deleteSync(recursive: true));

  test('Otzaria vector set: lazy resolution by the chunk key column, filter, hybrid, cancel (issue #18)', () {
    final info0 = readOxvInfo(oxv);
    expect(info0.books.map((b) => b.name), ['id:3']);

    final index = SeforimIndex.open(tmp.path);
    expect(index.vectorInfo(), isNull);
    expect(index.semanticSearch(axis(1)).hits, isEmpty);
    // opening maps nothing; the index holds the set's one book
    final info = index.openVectors(oxv);
    expect((info.dims, info.books, info.booksMapped, info.booksUnmapped, info.segments.length), (8, 1, 1, 0, 1));

    // Otzaria line p -> its row's line id (lines 2 and 3 are one row)
    for (final (p, id) in [(0, 100), (1, 101), (2, 102), (3, 102), (4, 103)]) {
      expect(index.semanticSearch(axis(p), const SemanticOptions(k: 1)).hits.single.lineId, id, reason: 'axis $p');
    }
    expect(index.semanticSearch(axis(1), const SemanticOptions(k: 5, books: [9])).hits, isEmpty);
    expect(index.semanticSearch(axis(1), const SemanticOptions(k: 5, books: [3])).hits.every((h) => h.bookId == 3), isTrue);

    // Otzaria's hybrid session: the lexical side (its exact query) fused with the semantic one
    final h = index.hybridSession('first', axis(1));
    final page = h.page(0, 10);
    final one = page.hits.firstWhere((x) => x.lineId == 101);
    expect(one.source, 'both');
    expect(page.hits.map((x) => x.lineId), contains(200));
    expect((page.meta.executedMode, page.meta.semanticAvailable, page.meta.fallbackKind), (HybridRetrieval.hybrid, true, null));
    h.close();
    final hs = index.hybridSession('first', axis(1), const HybridOptions(retrieval: HybridRetrieval.semanticOnly));
    final sp = hs.page(0, 10);
    expect(sp.hits.every((h) => h.source == 'semantic' && h.lexical == null), isTrue);
    expect((sp.meta.executedMode, sp.lexicalTotal > 0), (HybridRetrieval.semanticOnly, true));
    final w = hs.window(5);
    expect((w.window, w.semanticDone, w.hits.length <= 5), (5, true, true));
    hs.close();
    final lex = index.hybridSession('first', axis(1),
        const HybridOptions(retrieval: HybridRetrieval.lexicalOnly, lexicalMode: HybridLexicalMode.fuzzy));
    final lp = lex.page(0, 10);
    expect(lp.hits.every((h) => h.source == 'lexical'), isTrue);
    lex.close();

    final cancel = SearchCancelToken()..cancel();
    expect(() => index.semanticSearch(axis(1), const SemanticOptions(), cancel), throwsA(isA<SearchCancelledException>()));
    expect(() => index.semanticSearch(Float32List.fromList([1, 0])), throwsA(isA<SeforimEngineException>()));
    index.closeVectors();
    expect(index.vectorInfo(), isNull);
    index.close();
  });

  test("Otzaria's semanticNearest, votes on a session, lexicalCount, string session ids", () {
    final index = SeforimIndex.open(tmp.path);
    index.openVectors(oxv);
    // per point: one list each; a vector not of unit length is scaled
    final pp = index.semanticNearestVectors([Float32List(8)..[1] = 3, axis(4)],
        const SemanticNearestOptions(topK: 1, pool: SemanticPool.perPoint));
    expect(pp.hits, isEmpty);
    expect([for (final l in pp.perPoint) l.first.lineId], [101, 103]);
    expect(pp.perPoint[0].first.score, closeTo(1, 1e-5));
    // best, rescored: each line's point and every point's score
    final b = index.semanticNearestVectors([axis(1), axis(4)], const SemanticNearestOptions(topK: 1, rescore: true));
    final byLine = {for (final h in b.hits) h.lineId: h};
    expect(byLine[101]!.point, 0);
    expect(byLine[103]!.point, 1);
    expect(byLine[101]!.pointScores.map((s) => s!.round()), [1, 0]);
    // exclusions, min score, the book filter, Otzaria's input checks
    final ex = index.semanticNearestVectors([axis(1)],
        const SemanticNearestOptions(topK: 5, exclude: [SemanticLineSpan(3, 101, 101)], minScore: -1));
    expect(ex.hits.map((h) => h.lineId), isNot(contains(101)));
    expect(index.semanticNearestVectors([axis(1)], const SemanticNearestOptions(books: [9])).hits, isEmpty);
    expect(() => index.semanticNearestVectors([axis(1)], const SemanticNearestOptions(topK: 0)),
        throwsA(isA<SeforimEngineException>()));
    expect(() => index.semanticNearestVectors([axis(1)], const SemanticNearestOptions(books: [])),
        throwsA(isA<SeforimEngineException>()));

    // Otzaria's Rocchio: query + mean relevant - 0.3 mean irrelevant, at unit length
    final m = movedQuery(axis(1), [axis(4)], [])!;
    expect(m[1], closeTo(0.70710677, 1e-6));
    expect(m[4], closeTo(0.70710677, 1e-6));
    expect(movedQuery(axis(1), [], []), isNull);

    // votes on a session: the shown page stays, the rest is ranked again
    final s = index.hybridSession('zzz', axis(1), const HybridOptions(retrieval: HybridRetrieval.semanticOnly));
    final first = s.page(0, 1).hits.single.lineId;
    s.setVector(movedQuery(axis(1), [axis(4)], [])!);
    final after = s.page(0, 10).hits.map((h) => h.lineId).toList();
    expect(after.first, first);
    expect(after[1], 103);
    s.close();

    // lexicalCount: false skips a semantic-only search's lexical count
    final skip = index.hybridSession(
        'first', axis(1), const HybridOptions(retrieval: HybridRetrieval.semanticOnly, lexicalCount: false));
    final sp = skip.page(0, 10);
    expect((sp.lexicalTotal, sp.meta.lexicalCountSkipped), (0, true));
    skip.close();

    // string session ids: one session per id; a changed vector re-ranks, end lets go
    final sessions = SemanticSessions(index);
    const so = HybridOptions(retrieval: HybridRetrieval.semanticOnly);
    final p1 = sessions.page('a', 'zzz', axis(1), so, 0, 1);
    final p2 = sessions.page('a', 'zzz', movedQuery(axis(1), [axis(4)], [])!, so, 0, 10);
    expect(p2.hits.first.lineId, p1.hits.single.lineId);
    expect(p2.hits[1].lineId, 103);
    final other = sessions.page('b', 'zzz', axis(4), so, 0, 1);
    expect(other.hits.single.lineId, 103);
    sessions.end('a');
    expect(sessions.page('a', 'zzz', axis(4), so, 0, 1).hits.single.lineId, 103);
    sessions.close();
    index.closeVectors();
    index.close();
  });

  test('a per-book update rewrites the chunk keys: a changed line no longer holds its vector', () {
    final dir = Directory('${tmp.path}_upd')..createSync();
    try {
      final index = SeforimIndex.create(dir.path);
      var w = index.openWriter(heapBytes: 30000000, threads: 1);
      writeBook3(w, verifiedRows);
      w.commit();
      w.close();
      index.openVectors(oxv);
      expect(index.semanticSearch(axis(4), const SemanticOptions(k: 1)).hits.single.lineId, 103);
      final changed = [...verifiedRows]..[3] = 'fourth line CHANGED enough to stand alone here';
      w = index.openWriter(heapBytes: 30000000, threads: 1);
      writeBook3(w, changed, firstId: 110, position: 20);
      w.commit();
      w.close();
      index.reload();
      final r4 = index.semanticSearch(axis(4), const SemanticOptions(k: 1));
      expect((r4.hits.isEmpty, r4.unmapped), (true, 1));
      expect(index.semanticSearch(axis(1), const SemanticOptions(k: 1)).hits.single.lineId, 111);
      index.close();
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  test('line hashes from the index: identical texts alike, short lines none', () {
    final dir = Directory('${tmp.path}_hash')..createSync();
    try {
      final index = SeforimIndex.create(dir.path);
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      final text = String.fromCharCodes([for (var i = 0; i < 14; i++) 0x05D0 + i]);
      for (final (i, (id, t)) in [(1, text), (2, 'short'), (3, text)].indexed) {
        w.add(LineDocument(lineId: id, position: i, bookId: 1 + i, text: t));
      }
      w.commit();
      w.close();
      final h = index.lineHashes([1, 2, 3, 99]);
      expect((h[0] != 0, h[1], h[2] == h[0], h[3]), (true, 0, true, 0));
      index.close();
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  test("Otzaria's order, grouping, per-page lexicalCount, facets, metadata signal", () async {
    final index = SeforimIndex.open(tmp.path);
    index.openVectors(oxv);
    // order: the whole set by book rank (book 9 first), then line
    const ranks = {9: 0, 3: 1};
    for (final order in [HybridOrder.catalogue, HybridOrder.generation]) {
      final s = index.hybridSession('first', axis(1), HybridOptions(order: order, bookRanks: ranks));
      final ids = s.page(0, 10).hits.map((h) => h.lineId).toList();
      expect(ids.first, 200, reason: '$order: $ids');
      expect(ids.skip(1).toList(), [...ids.skip(1)]..sort(), reason: '$order: $ids');
      s.close();
    }
    expect(() => index.hybridSession('first', axis(1), const HybridOptions(order: HybridOrder.catalogue)),
        throwsA(isA<SeforimEngineException>()));
    // grouping: every result carries its group's size
    final g = index.hybridSession(
        'zzz', axis(1), const HybridOptions(retrieval: HybridRetrieval.semanticOnly, grouping: HybridGrouping.sameSection));
    final gp = g.page(0, 10);
    expect(gp.hits, isNotEmpty);
    // each line once: as a result or as a sibling of one, and a group's count covers its list
    final shown = [for (final h in gp.hits) ...[h.lineId, for (final m in h.merged) m.$1]];
    expect(shown.toSet().length, shown.length, reason: '$shown');
    expect(gp.hits.every((h) => h.mergedCount == h.merged.length + 1), isTrue);
    g.close();
    // a later page turns the lexical count on, on the same list
    final sessions = SemanticSessions(index);
    const skip = HybridOptions(retrieval: HybridRetrieval.semanticOnly, lexicalCount: false);
    const count = HybridOptions(retrieval: HybridRetrieval.semanticOnly);
    final p0 = sessions.page('c', 'first', axis(1), skip, 0, 1);
    expect((p0.lexicalTotal, p0.meta.lexicalCountSkipped), (0, true));
    final p1 = sessions.page('c', 'first', axis(1), count, 0, 1);
    expect((p1.lexicalTotal, p1.meta.lexicalCountSkipped), (2, false));
    expect(p1.hits.single.lineId, p0.hits.single.lineId, reason: 'the same list, not restarted');
    sessions.close();
    // the backend: facets through the host's mapping, the order's ranks from the host
    final backend = SeforimSemanticEngineBackend(index, facetBooks: (f) => f.contains('/x') ? [9] : [3], bookRanks: (o) => ranks);
    final faceted = await backend.search(const SemanticSearchRequest(query: 'first', facets: ['/x']),
        cancel: SemanticCancelHandle());
    expect(faceted.response.results.map((h) => h.hit.lineId), [200]);
    final ordered = await backend.search(const SemanticSearchRequest(query: 'first', order: HybridOrder.catalogue),
        cancel: SemanticCancelHandle());
    expect(ordered.response.results.first.hit.lineId, 200);
    final bare = SeforimSemanticEngineBackend(index);
    await expectLater(
        bare.search(const SemanticSearchRequest(query: 'first', facets: ['/x']), cancel: SemanticCancelHandle()),
        throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.invalidInput)));
    await expectLater(
        bare.search(const SemanticSearchRequest(query: 'first', order: HybridOrder.generation),
            cancel: SemanticCancelHandle()),
        throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.invalidInput)));
    // Otzaria's metadata ranker's signal (its default config)
    const talmud = '\u05EA\u05DC\u05DE\u05D5\u05D3';
    expect(otzariaMetadataSignal('C:/library/$talmud/x.txt', const [], const []), closeTo(0.03, 1e-9));
    expect(otzariaMetadataSignal('C:/library/Talmud/x.txt', const [], const []), closeTo(0.03, 1e-9));
    expect(otzariaMetadataSignal('modern.txt', const ['/era/a/b'], const ['/era/a']), closeTo(0.02, 1e-9));
    expect(otzariaMetadataSignal('modern.txt', const ['/era/ab'], const ['/era/a']), 0);
    expect(otzariaMetadataSignal('modern.txt', const ['halacha'], const ['halacha']), closeTo(0.02, 1e-9));
    expect(otzariaMetadataSignal('modern.txt', const ['/author/x'], const ['/author/x']), 0);
    index.closeVectors();
    index.close();
  });

  test('async on a SearchWorker', () async {
    final worker = await SearchWorker.spawn(tmp.path, nativePath: native);
    final info = await worker.openVectors(oxv);
    expect((info.dims, info.booksMapped), (8, 1));
    final sem = await worker.semanticSearch(axis(3), const SemanticOptions(k: 1));
    expect(sem.hits.single.lineId, 102);
    // Otzaria's semanticNearest on the worker
    final near = await worker.semanticNearest([SemanticPoint.vector(axis(1)), SemanticPoint.vector(axis(4))],
        const SemanticNearestOptions(topK: 1, pool: SemanticPool.perPoint));
    expect([for (final l in near.perPoint) l.first.lineId], [101, 103]);
    await expectLater(worker.semanticNearest([const SemanticPoint.text('no embedder')]), throwsA(anything));
    // votes and the per-page count on a worker session
    final h = await worker.hybridSession('first', vector: axis(1),
        options: const HybridOptions(retrieval: HybridRetrieval.semanticOnly, lexicalCount: false));
    final first = (await h.page(0, 1)).hits.single.lineId;
    await h.setVector(movedQuery(axis(1), [axis(4)], [])!);
    await h.setLexicalCount(true);
    final after = await h.page(0, 10);
    expect(after.hits.first.lineId, first);
    expect(after.hits[1].lineId, 103);
    expect((after.lexicalTotal, after.meta.lexicalCountSkipped), (2, false));
    await h.close();
    await worker.closeVectors();
    expect(await worker.vectorInfo(), isNull);
    await worker.close();
  });
}

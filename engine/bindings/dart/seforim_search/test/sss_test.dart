// SeforimSemanticSearch through se_sss_*: every call of the Dart API against the small
// installed set `sss-fixture` writes (mock embedding; a native library built with
// `--no-default-features --features otzaria,sss-test-support`). Needs SEFORIM_SSS_FIXTURE
// (the fixture's printed JSON, saved to a file) and SEFORIM_SEARCH_NATIVE; skipped without.

import 'dart:convert';
import 'dart:io';

import 'package:seforim_search/seforim_search.dart';
import 'package:seforim_search/seforim_semantic_search.dart';
import 'package:test/test.dart';

void main() {
  final fixturePath = Platform.environment['SEFORIM_SSS_FIXTURE'];
  final native = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  final skip = fixturePath == null || native == null ? 'set SEFORIM_SSS_FIXTURE and SEFORIM_SEARCH_NATIVE' : false;
  late Map<String, Object?> fixture;
  late String vectors;
  late List<(int, String)> lines;

  setUpAll(() {
    if (skip != false) return;
    SeforimNative.load(native);
    fixture = (jsonDecode(File(fixturePath!).readAsStringSync()) as Map).cast<String, Object?>();
    vectors = fixture['vectors_dir'] as String;
    lines = [for (final l in fixture['lines'] as List) ((l as List)[0] as int, l[1] as String)];
  });

  test('a set read without opening it', () {
    final info = SemanticEngine.vectorsInfo(vectors)!;
    expect(info['library_version'], fixture['library_version']);
    expect(SemanticEngine.vectorsInfo('${vectors}_none'), isNull);
    final coverage = SemanticEngine.coverage(vectors);
    expect(coverage['books_covered'], greaterThan(0));
    final books = SemanticEngine.coveredBooks(vectors);
    expect((books['book_ids'] as List), isNotEmpty);
    expect(SemanticEngine.coveredBooksStamp(vectors), isNotNull);
    final span = SemanticEngine.windowSpan(lines[4].$2, 0);
    expect(span == null || span.$1 <= span.$2, isTrue);
  }, skip: skip);

  test('errors carry the kind', () {
    expect(() => SemanticEngine.open('${vectors}_none'),
        throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'not_found')));
  }, skip: skip);

  test('an open set: search, similar, nearest, embed, highlights, maintenance', () {
    final engine = SemanticEngine.open(vectors);
    try {
      expect(engine.libraryVersion, fixture['library_version']);
      expect(engine.info['library_version'], fixture['library_version']);
      expect(engine.modelInfo['family_id'], isNotEmpty);
      expect(engine.reload()['reloaded'], isFalse);

      // A line's own text finds that line first (the stand-in embeds text by hash).
      final query = lines[4].$2;
      final result = engine.search(query, k: 5);
      expect(result.hits, isNotEmpty);
      expect(result.hits.first.bookId, lines[4].$1);
      final onlyBook = engine.search(query, k: 5, books: [lines[0].$1]);
      expect(onlyBook.hits.every((h) => h.bookId == lines[0].$1), isTrue);

      final first = result.hits.first;
      final similar = engine.similar(first.bookId, first.lineIndex, k: 3);
      expect(similar.hits, isNotEmpty);

      final near = engine.nearest({
        'points': [
          {'text': query}
        ],
        'top_k': 3,
        'pool': 'Best',
        'max_candidates': 100,
      });
      expect((near['hits'] as List), isNotEmpty);

      final vectorsOut = engine.embed([query, lines[3].$2]);
      expect(vectorsOut.length, 2);
      expect(vectorsOut[0].length, engine.info['embedding_dim']);
      // The hash stand-in has no tokenizer: the call reaches the engine and says so.
      expect(() => engine.queryTokens([query]),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'engine')));

      final marks = engine.highlights(query, [query, lines[3].$2]);
      expect(marks.length, 2);
      final now = engine.highlightsNow(query, [query]);
      expect(now.highlights.length, 1);

      expect(engine.verify()['generation'], isNotNull);
      expect(engine.compact()['compacted'], isA<bool>());
      expect(engine.retirePrevious()['generation'], isNotNull);

      final cancel = SemanticCancelToken()..cancel();
      expect(() => engine.search(query, cancel: cancel),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'cancelled')));
      cancel.dispose();
    } finally {
      engine.close();
    }
  }, skip: skip);

  test('combined search: both sides in one list, deduplicated, paged, filtered', () {
    // A full-text index over the fixture's lines: line id 1000 + i, lineIndex = its place in its book.
    final dir = Directory.systemTemp.createTempSync('sss-combined');
    final lineIndexOf = <int, (int, int)>{};
    final index = SeforimIndex.create(dir.path);
    final engine = SemanticEngine.open(vectors);
    try {
      final perBook = <int, int>{};
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      for (var i = 0; i < lines.length; i++) {
        final (book, text) = lines[i];
        final li = perBook[book] ?? 0;
        perBook[book] = li + 1;
        lineIndexOf[1000 + i] = (book, li);
        w.add(LineDocument(lineId: 1000 + i, position: i, bookId: book, text: text));
      }
      w.commit();
      w.close();
      index.reload();
      final query = lines[4].$2;
      final word = query.split(' ').first;
      SearchOptions words() => SearchOptions(terms: [WordSpec(word)]);
      final target = lineIndexOf[1004]!;

      final combined = CombinedSearch.run(index, words(), engine, query, fullTextPool: 50, semanticPool: 50);
      try {
        final need = combined.needLines();
        expect(need, contains(1004));
        expect(combined.page(0, 1000).unmappedLines, need.length);
        combined.addLines([for (final id in need) (id, lineIndexOf[id]!.$2)]);
        expect(combined.needLines(), isEmpty);
        final page = combined.page(0, 1000);
        expect(page.unmappedLines, 0);
        expect(page.total, page.hits.length);
        expect(page.semanticAvailable, isTrue);
        expect(page.fullTextTotal, greaterThan(0));
        final keys = {for (final h in page.hits) (h.bookId, h.lineIndex)};
        expect(keys.length, page.hits.length, reason: 'one hit per book + line');
        for (var i = 1; i < page.hits.length; i++) {
          expect(page.hits[i - 1].score, greaterThanOrEqualTo(page.hits[i].score));
        }
        final own = page.hits.firstWhere((h) => h.bookId == target.$1 && h.lineIndex == target.$2);
        expect(own.foundByFullText && own.foundBySemantic, isTrue);
        expect(own.lineId, 1004);
        expect(own.fullTextRank, isNotNull);
        expect(own.semanticRank, isNotNull);
        expect(own.semanticScore, isNotNull);
        expect(page.hits.first.foundByFullText && page.hits.first.foundBySemantic, isTrue);
        final second = combined.page(1, 2);
        expect(second.hits.length, (page.hits.length - 1).clamp(0, 2));
        if (second.hits.isNotEmpty) expect(second.hits.first.score, page.hits[1].score);
      } finally {
        combined.dispose();
      }

      final filtered = CombinedSearch.run(index, words(), engine, query,
          books: [lines[0].$1], fusion: const CombinedFusion(mode: CombinedFusionMode.blend, semanticWeight: 2));
      try {
        final page = filtered.page(0, 1000);
        expect(page.hits, isNotEmpty);
        expect(page.hits.every((h) => h.bookId == lines[0].$1), isTrue);
        expect(page.hits.every((h) => h.score >= 0 && h.score <= 3 + 1e-9), isTrue);
      } finally {
        filtered.dispose();
      }

      expect(() => CombinedSearch.run(index, words(), engine, query, semanticPool: 0),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'invalid')));
      final cancel = SemanticCancelToken()..cancel();
      expect(() => CombinedSearch.run(index, words(), engine, query, cancel: cancel),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'cancelled')));
      cancel.dispose();
      final ftCancel = SearchCancelToken()..cancel();
      expect(() => CombinedSearch.run(index, words(), engine, query, fullTextCancel: ftCancel),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'cancelled')));
    } finally {
      engine.close();
      index.close();
      dir.deleteSync(recursive: true);
    }
  }, skip: skip);

  test('an update check reports its failure and progress', () {
    final dir = Directory.systemTemp.createTempSync('sss-update');
    final update = SemanticUpdate.start(
      vectorsDir: '${dir.path}/vectors',
      libraryVersion: 30,
      catalogUrl: 'http://127.0.0.1:9/catalog.json',
      apiBase: 'http://127.0.0.1:9/repos/a/b',
      networkRetryDelays: const [],
      failWhenBusy: true,
    );
    try {
      expect(() => update.wait(), throwsA(isA<SemanticSearchException>()));
      expect(update.progress.state, 'failed');
      expect(update.progress.error, isNotNull);
    } finally {
      update.dispose();
      dir.deleteSync(recursive: true);
    }
  }, skip: skip);
}

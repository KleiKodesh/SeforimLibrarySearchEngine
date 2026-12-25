// SeforimSemanticSearch through se_sss_*: every call of the Dart API against the small
// installed set `dev/semantic-test-library` writes (mock embedding; a native library built with
// `--no-default-features --features semantic-test,faiss`). Needs SEFORIM_SEMANTIC_TEST_LIBRARY
// (the fixture's printed JSON, saved to a file; its stand-in GitHub serving, `--serve`) and
// SEFORIM_SEARCH_NATIVE; skipped without. The fixture's texts are read from books 2 and 3 only.

import 'dart:convert';
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/async_semantic.dart';
import 'package:otzaria_search/semantic_search.dart';
import 'package:test/test.dart';

void main() {
  final fixturePath = Platform.environment['SEFORIM_SEMANTIC_TEST_LIBRARY'];
  final native = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  final skip = fixturePath == null || native == null ? 'set SEFORIM_SEMANTIC_TEST_LIBRARY and SEFORIM_SEARCH_NATIVE' : false;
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
    expect(info.libraryVersion, fixture['library_version']);
    expect(info.format, 'keyed');
    expect(info.modelsInstalled, contains('int8'));
    expect(SemanticEngine.vectorsInfo('${vectors}_none'), isNull);
    expect(SemanticEngine.vectorsFormat(vectors), 'keyed');
    expect(SemanticEngine.vectorsFormat('${vectors}_none'), isNull);
    final coverage = SemanticEngine.coverage(vectors);
    expect(coverage.booksCovered, greaterThan(0));
    expect(coverage.ratio, greaterThan(0));
    final books = SemanticEngine.coveredBooks(vectors);
    expect(books.bookIds, isNotEmpty);
    expect(books.setKey, isNotEmpty);
    expect(SemanticEngine.coveredBooksStamp(vectors), isNotNull);
    final span = SemanticEngine.windowSpan(lines[4].$2, 0);
    expect(span == null || span.$1 <= span.$2, isTrue);
  }, skip: skip);

  // Catches the request or the answer read wrongly on the way to the engine (the note's place,
  // the window, a line with no such window); the cutting itself is the engine's own test
  // (dev/engine-tests/units/semantic_lines.rs).
  test('the passage of a hit: footnote in place, points kept, the window it was found in', () {
    const before = 'דָּבָר טוֹב';
    final long = [for (var n = 0; n < 300; n++) 'מִלָּה$n'].join(' ');
    final passages = SemanticEngine.windowPassages([
      (
        row: '<b>$before</b><sup class="footnote-marker">1</sup>  אֶל־הָעָם<br>הזה',
        notes: const [SemanticBookNote(7, before.length + 1, true, '<b>הֶעָרָה</b> קצרה')],
        window: 0,
      ),
      (row: long, notes: const [], window: 0),
      (row: long, notes: const [], window: 1),
      (row: before, notes: const [], window: 3),
    ]);
    expect(passages[0], '$before 1 הֶעָרָה קצרה אֶל־הָעָם הזה');
    expect(passages[1], startsWith('מִלָּה0 מִלָּה1 '));
    expect(long, contains(passages[2]!));
    expect(long.indexOf(passages[2]!), greaterThan(0));
    expect(passages[3], isNull);
    expect(SemanticEngine.windowPassages(const []), isEmpty);
  }, skip: skip);

  test('errors carry the kind', () {
    expect(() => SemanticEngine.open('${vectors}_none'),
        throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'not_found')));
  }, skip: skip);

  test('an open set: search, similar, nearest, embed, highlights, maintenance', () {
    final engine = SemanticEngine.open(vectors);
    try {
      expect(engine.libraryVersion, fixture['library_version']);
      expect(engine.info.libraryVersion, fixture['library_version']);
      expect(engine.info.modelFamily, SemanticEngine.vectorsInfo(vectors)!.modelFamily);
      expect(engine.modelInfo.familyId, engine.info.modelFamily);
      expect(engine.modelInfo.quantization, 'int8');
      expect(engine.modelInfo.license, hasLength(1));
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
      expect(vectorsOut[0].length, engine.info.embeddingDim);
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

  // Books 2 and 3 only (book 1's text holds a Divine Name); positions dense per book in line order.
  test('hybrid search: the full-text and semantic lines ranked as one list', () {
    final dir = Directory.systemTemp.createTempSync('sss-hybrid');
    final index = SeforimIndex.create(dir.path);
    final engine = SemanticEngine.open(vectors);
    try {
      final at = <int, int>{};
      final where = <(int, int), String>{};
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      var n = 0;
      for (final (book, text) in lines) {
        final line = at[book] ?? 0;
        at[book] = line + 1;
        if (book == 1) continue;
        where[(book, line)] = text;
        // two sections a book: its even lines and its odd ones
        w.add(LineDocument(
            lineId: 1000 + n, position: 1000 + n, bookId: book, text: text, scopeKey: 1 + book * 2 + line % 2));
        n++;
      }
      w.commit();
      w.close();
      index.reload();
      final query = where[(2, 0)]!;
      HybridSearchRequest request({int k = 20, int offset = 0, HybridMode mode = HybridMode.hybrid,
              List<HybridVote> votes = const [], HybridOrder order = HybridOrder.relevance, List<int>? bookOrder,
              String? profile}) =>
          HybridSearchRequest(
              fullText: SearchOptions(terms: [WordSpec(query.split(' ')[1])], books: [2, 3]),
              query: query, k: k, offset: offset, mode: mode, votes: votes, order: order, bookOrder: bookOrder,
              profile: profile);

      final r = index.hybridSearch(request(), vectors: engine);
      expect(r.semanticAvailable, isTrue);
      expect(r.semanticSkipped, isFalse);
      expect(r.mode, HybridMode.hybrid);
      final wordsOnly = index.hybridSearch(request(mode: HybridMode.lexical), vectors: engine);
      expect((wordsOnly.semanticAvailable, wordsOnly.semanticSkipped), (false, true));
      expect((r.hits[0].bookId, r.hits[0].lineIndex, r.hits[0].source), (2, 0, HybridSource.both));
      expect(r.hits[0].lineId, isNotNull);
      expect(r.fullTextTotal, greaterThanOrEqualTo(1));
      expect(r.hits.every((h) => h.bookId == 2 || h.bookId == 3), isTrue);
      if (r.total > r.hits.length) expect(r.hasMore, isTrue);
      expect(r.truncated, isFalse);

      final second = index.hybridSearch(request(k: 1, offset: 1), vectors: engine);
      expect((second.hits.single.bookId, second.hits.single.lineIndex), (r.hits[1].bookId, r.hits[1].lineIndex));

      final voted = index.hybridSearch(
          request(mode: HybridMode.semantic, votes: [HybridVote(where[(3, 150)]!, relevant: true)]), vectors: engine);
      expect((voted.hits[0].bookId, voted.hits[0].lineIndex), (3, 150));

      // Semantic lines group by their section in the index, each with its own vector score and window.
      final grouped = index.hybridSearch(
          HybridSearchRequest(query: query, k: 20, mode: HybridMode.semantic, grouping: HybridGrouping.sameSection),
          vectors: engine);
      final members = [for (final h in grouped.hits) ...h.merged];
      expect(members, isNotEmpty);
      expect(grouped.hits.every((h) => h.merged.every((m) => m.bookId == h.bookId && m.lineIndex % 2 == h.lineIndex % 2)),
          isTrue);
      expect(members.every((m) => m.semanticScore != null && m.window != null), isTrue);

      final ordered = index.hybridSearch(request(order: HybridOrder.books, bookOrder: [3, 2]), vectors: engine);
      expect(ordered.hits[0].bookId, 3);

      final alone = index.hybridSearch(request());
      expect((alone.semanticAvailable, alone.semanticSkipped), (false, false));
      expect(alone.mode, HybridMode.lexical);
      expect(alone.hits, isNotEmpty);

      final session = HybridSession(request());
      try {
        final seen = <(int, int)>{};
        var offset = 0;
        HybridSearchResult p;
        do {
          p = session.page(index, offset, 7, vectors: engine);
          for (final h in p.hits) {
            expect(seen.add((h.bookId, h.lineIndex)), isTrue, reason: 'repeated ${h.bookId}:${h.lineIndex}');
          }
          offset += p.hits.length;
        } while (p.hasMore && p.hits.isNotEmpty && offset < 400);
        expect(p.hasMore, isFalse);
        expect(seen.length, greaterThan(7));
        final first = session.page(index, 0, 7, vectors: engine);
        expect((first.hits[0].bookId, first.hits[0].lineIndex), (2, 0));
        session.setVotes([HybridVote(where[(3, 150)]!, relevant: true)]);
        expect(session.page(index, 0, 7, vectors: engine).hits[0].lineIndex, first.hits[0].lineIndex);
      } finally {
        session.close();
      }
      final fresh = HybridSession(request());
      try {
        final held = fresh.page(index, 0, 7, vectors: engine);
        // The index changed: a held page is still served; a wider window fails.
        final w2 = index.openWriter(heapBytes: 30000000, threads: 1);
        w2.add(LineDocument(lineId: 999, position: 999, bookId: 2, text: query));
        w2.commit();
        w2.close();
        index.reload();
        expect(fresh.page(index, 0, 7, vectors: engine).hits.length, held.hits.length);
        expect(() => fresh.page(index, 150, 7, vectors: engine),
            throwsA(isA<SeforimEngineException>().having((e) => e.toString(), 'message', contains('stale session'))));
      } finally {
        fresh.close();
      }

      // The host gives the full-text lines' texts (the index stores none): a page asks for its
      // window's pool only, then ranks with them.
      final textOf = <int, String>{};
      {
        var i = 0;
        final at2 = <int, int>{};
        for (final (book, text) in lines) {
          final line = at2[book] ?? 0;
          at2[book] = line + 1;
          if (book == 1) continue;
          textOf[1000 + i] = text;
          i++;
        }
      }
      final asked = <int>[];
      List<String?> source(List<int> ids) {
        asked.addAll(ids);
        return [for (final id in ids) textOf[id]];
      }

      // the default preset reads no texts: none asked
      final untexted = HybridSession(request().withHostTexts());
      try {
        final p = untexted.page(index, 0, 7, vectors: engine);
        expect(p.needTexts, isEmpty);
        expect(p.hits, isNotEmpty);
      } finally {
        untexted.close();
      }
      // the Best preset reads them (phrase / rare-word bonuses)
      final texted = HybridSession(request(profile: 'Best').withHostTexts());
      try {
        final bare = texted.page(index, 0, 7, vectors: engine);
        expect(bare.hits, isEmpty);
        expect(bare.needTexts, isNotEmpty);
        final p = texted.page(index, 0, 7, vectors: engine, texts: source);
        expect(p.needTexts, isEmpty);
        expect(p.hits, isNotEmpty);
        expect(asked.toSet(), bare.needTexts.toSet());
        expect(asked.length, lessThanOrEqualTo(200));
      } finally {
        texted.close();
      }
      final once = index.hybridSearch(request().withHostTexts(), vectors: engine, texts: source);
      expect(once.hits, isNotEmpty);
      expect(() => index.hybridSearch(request().withHostTexts(), vectors: engine), throwsArgumentError);

      final cancel = SearchCancelToken()..cancel();
      expect(() => index.hybridSearch(request(), vectors: engine, cancel: cancel),
          throwsA(isA<SearchCancelledException>()));
      expect(() => index.hybridSearch(HybridSearchRequest(query: query, k: 0, fullText: SearchOptions(terms: [WordSpec('x')]))),
          throwsA(isA<SeforimEngineException>()));
    } finally {
      engine.close();
      index.close();
      dir.deleteSync(recursive: true);
    }
  }, skip: skip);

  test('semantic and combined search on the worker isolate', () async {
    final dir = Directory.systemTemp.createTempSync('sss-worker');
    final index = SeforimIndex.create(dir.path);
    final textOf = <int, String>{};
    String? query;
    try {
      final at = <int, int>{};
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      var n = 0;
      for (final (book, text) in lines) {
        final line = at[book] ?? 0;
        at[book] = line + 1;
        if (book == 1) continue;
        if ((book, line) == (2, 0)) query = text;
        w.add(LineDocument(lineId: 1000 + n, position: 1000 + n, bookId: book, text: text));
        textOf[1000 + n] = text;
        n++;
      }
      w.commit();
      w.close();
    } finally {
      index.close();
    }
    final worker = await SearchWorker.spawn(dir.path, nativePath: native);
    final sync = SemanticEngine.open(vectors);
    final syncIndex = SeforimIndex.open(dir.path);
    try {
      final engine = await AsyncSemanticEngine.open(worker, vectors);
      expect(await engine.libraryVersion, sync.libraryVersion);
      final got = await engine.search(query!, k: 10);
      final want = sync.search(query, k: 10);
      expect([for (final h in got.hits) (h.bookId, h.lineIndex)], [for (final h in want.hits) (h.bookId, h.lineIndex)]);
      expect((await engine.similar(2, 0, k: 5)).hits.length, sync.similar(2, 0, k: 5).hits.length);
      final token = SemanticCancelToken()..cancel();
      await expectLater(engine.search(query, cancel: token), throwsA(isA<SeforimEngineException>()));
      token.dispose();

      final request = HybridSearchRequest(
          fullText: SearchOptions(terms: [WordSpec(query.split(' ')[1])], books: [2, 3]), query: query, k: 7,
          profile: 'Best');
      final asked = <int>[];
      Future<List<String?>> source(List<int> ids) async {
        asked.addAll(ids);
        return [for (final id in ids) textOf[id]];
      }

      // the worker's session pages as the session on this isolate does
      final session = await AsyncHybridSession.open(worker, request.withHostTexts(), vectors: engine, texts: source);
      final here = HybridSession(request.withHostTexts());
      try {
        for (final offset in [0, 7, 14]) {
          final a = await session.page(offset, 7);
          final b = here.page(syncIndex, offset, 7, vectors: sync, texts: (ids) => [for (final id in ids) textOf[id]]);
          expect([for (final h in a.hits) (h.bookId, h.lineIndex, h.score)], [for (final h in b.hits) (h.bookId, h.lineIndex, h.score)]);
        }
        expect(asked, isNotEmpty);
      } finally {
        await session.close();
        here.close();
      }
      final one = await worker.hybridSearch(request, vectors: engine);
      expect(one.hits, isNotEmpty);
      final cancelled = SearchCancelToken()..cancel();
      await expectLater(worker.hybridSearch(request, vectors: engine, cancel: cancelled),
          throwsA(isA<SearchCancelledException>()));
      await engine.close();
      await expectLater(engine.search(query), throwsA(isA<StateError>()));
    } finally {
      sync.close();
      syncIndex.close();
      await worker.close();
      dir.deleteSync(recursive: true);
    }
  }, skip: skip);

  group('updates', () {
    late Directory dir;
    late String catalogUrl, apiBase, webBase;
    late HttpClient http;
    // The host's HTTP stack pointed at the stand-in GitHub: https://host/path goes to
    // http://127.0.0.1:port/host/path.
    Uri standIn(Uri url) => Uri.parse('http://127.0.0.1:${fixture['port']}/${url.host}${url.path}${url.hasQuery ? '?${url.query}' : ''}');
    setUp(() {
      dir = Directory.systemTemp.createTempSync('sss-updates');
      catalogUrl = fixture['catalog_url'] as String;
      apiBase = fixture['api_base'] as String;
      webBase = fixture['web_base'] as String;
      http = HttpClient();
    });
    tearDown(() {
      http.close(force: true);
      dir.deleteSync(recursive: true);
    });
    SemanticUpdate start(String vectorsDir, int version,
            {bool hostHttp = false, bool checkOnly = false, String? mirrorDir}) =>
        SemanticUpdate.start(
          vectorsDir: vectorsDir,
          libraryVersion: version,
          catalogUrl: catalogUrl,
          apiBase: apiBase,
          webBase: webBase,
          networkRetryDelays: const [],
          failWhenBusy: true,
          hostHttp: hostHttp,
          checkOnly: checkOnly,
          mirrorDir: mirrorDir,
        );

    test('check only through the host HTTP: the delta planned, nothing downloaded', () async {
      final version = fixture['library_version'] as int;
      final update = start(vectors, version + 1, hostHttp: true, checkOnly: true);
      try {
        await update.serveHttp(http, mapUrl: standIn);
        final outcome = update.wait();
        expect(outcome.updated, isFalse);
        expect(outcome.from, version);
        final plan = outcome.plan!;
        expect(plan.releases, hasLength(1));
        expect(plan.releases.single.from, version);
        expect(plan.releases.single.to, version + 1);
        expect(plan.releases.single.releaseTag, contains('delta'));
        expect(plan.modelBytes, 0);
        expect(plan.bytes, plan.releases.single.bytes);
        expect(SemanticEngine.vectorsInfo(vectors)!.libraryVersion, version);
      } finally {
        update.dispose();
      }
    }, skip: skip);

    test('an update through the host HTTP installs the set', () async {
      final fresh = '${dir.path}/vectors';
      final update = start(fresh, fixture['library_version'] as int, hostHttp: true);
      try {
        await update.serveHttp(http, mapUrl: standIn);
        final outcome = update.wait();
        expect(outcome.updated, isTrue);
        expect(outcome.packages.single.from, isNull);
        expect(outcome.model!.downloaded, isTrue);
        expect(outcome.downloadedBytes, greaterThan(0));
        expect(outcome.plan, isNull);
        expect(update.progress.state, 'done');
        expect(SemanticEngine.vectorsFormat(fresh), 'keyed');
      } finally {
        update.dispose();
      }
    }, skip: skip);

    test('a mirror folder installs the vectors the user has, never the network', () {
      final fresh = '${dir.path}/from-mirror';
      final version = fixture['library_version'] as int;
      final mirror = fixture['mirror_dir'] as String;
      final check = start(fresh, version + 1, mirrorDir: mirror, checkOnly: true);
      try {
        final plan = check.wait().plan!;
        expect(plan.modelBytes, greaterThan(0));
        expect(plan.releases.single.from, isNull);
        expect(plan.releases.single.to, version + 1);
      } finally {
        check.dispose();
      }
      final update = start(fresh, version + 1, mirrorDir: mirror);
      try {
        final outcome = update.wait();
        expect(outcome.updated, isTrue);
        expect(outcome.to, version + 1);
        expect(SemanticEngine.vectorsInfo(fresh)!.libraryVersion, version + 1);
      } finally {
        update.dispose();
      }
      expect(() => start(fresh, version, mirrorDir: '${dir.path}/none'),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'not_found')));
    }, skip: skip);

    test('the query model runs with no set', () {
      final ran = SemanticEngine.modelCheck(fixture['model_dir'] as String, text: lines[4].$2);
      expect(ran.familyId, SemanticEngine.vectorsInfo(vectors)!.modelFamily);
      expect(ran.quantization, 'int8');
      expect(ran.embeddingDim, greaterThan(0));
      expect((ran.norm - 1).abs(), lessThan(1e-3));
      expect(() => SemanticEngine.modelCheck('${dir.path}/no-model'),
          throwsA(isA<SemanticSearchException>().having((e) => e.kind, 'kind', 'model_missing')));
    }, skip: skip);
  });
}

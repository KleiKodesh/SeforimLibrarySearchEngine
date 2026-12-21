// SeforimSemanticSearch through se_sss_*: every call of the Dart API against the small
// installed set `dev/semantic-test-library` writes (mock embedding; a native library built with
// `--no-default-features --features semantic-test`). Needs SEFORIM_SEMANTIC_TEST_LIBRARY
// (the fixture's printed JSON, saved to a file) and SEFORIM_SEARCH_NATIVE; skipped without.

import 'dart:convert';
import 'dart:io';

import 'package:seforim_search/seforim_search.dart';
import 'package:seforim_search/seforim_semantic_search.dart';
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

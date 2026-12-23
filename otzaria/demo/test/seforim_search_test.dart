import 'dart:ffi';
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/native.dart' show SeBuffer;
import 'package:test/test.dart';

import 'support/fts_terms.dart';

/// Finds the native library: SEFORIM_SEARCH_NATIVE, else ../../target/release.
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

void main() {
  late Directory tmp;
  late SeforimIndex index;
  const text = 'והתורה ניתנה למשה';
  const text2 = 'בראשית ברא המלך את השמים ואת הארץ';

  setUpAll(() {
    SeforimNative.load(_nativePath());
    tmp = Directory.systemTemp.createTempSync('se_dart_');
    index = SeforimIndex.create(tmp.path);
    final w = index.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 7, position: 1, bookId: 1, text: text));
    w.add(const LineDocument(lineId: 8, position: 0, bookId: 2, text: text2));
    w.add(const LineDocument(lineId: 9, position: 2, bookId: 1, text: 'temp'));
    w.commit('done=1');
    w.delete(9);
    w.commit('done=2');
    w.close();
    w.close(); // idempotent
  });

  tearDownAll(() {
    index.close();
    index.close();
    tmp.deleteSync(recursive: true);
  });

  test('version and info', () {
    expect(SeforimIndex.nativeVersion, isNotEmpty);
    final build = SeforimIndex.nativeBuildInfo;
    expect(build['version'], SeforimIndex.nativeVersion);
    expect(build['abi'], seforimAbiVersion);
    expect(build['git_sha'], anyOf('', matches(RegExp(r'^[0-9a-f]{40}$'))));
    expect((build['features'] as Map)['faiss'], isA<bool>());
    expect(SeforimIndex.exists(tmp.path), isTrue);
    final info = index.info();
    expect(info.numLines, 2);
    expect(info.payload, 'done=2');
    expect(info.positions, isTrue);
  });

  test('word with grammar prefixes, snippet offsets are Dart indices', () {
    final s = index.searchRequest(SearchRequest(groups: [
      const QueryGroup.word('תורה', WalkOptions(grammarPrefixes: true)),
    ]));
    expect(s.hitCount, 1);
    final hit = s.hits(0, 10).single;
    expect(hit.lineId, 7);
    expect(hit.bookId, 1);
    final snip = s.locate(text)!;
    expect(snip.marks, hasLength(1));
    final m = snip.marks.single;
    expect(text.substring(m.start, m.start + m.length), 'והתורה');
    expect(s.takeNewTerms(), ['והתורה']);
    s.close();
    s.close();
  });

  test('matchMode allMatches: whole text, every occurrence (issues #14 / #23)', () {
    final word = text.split(' ').first;
    final s = index.searchRequest(SearchRequest(groups: [QueryGroup.word(word)], contextWords: 0));
    final line = '$word x x x x <b>$word</b> y $word';
    final best = s.locateBatch([line])[0]!;
    expect(s.matchMode, SnippetMatchMode.bestWindow);
    s.matchMode = SnippetMatchMode.allMatches;
    final all = s.locateBatch([line])[0]!;
    expect(all.start, 0);
    expect(all.end, line.length);
    expect(all.marks.map((m) => m.start).toList(), [0, 18, 31]);
    s.matchMode = SnippetMatchMode.bestWindow;
    final again = s.locateBatch([line])[0]!;
    expect([again.start, again.end, again.marks.length], [best.start, best.end, best.marks.length]);
    s.close();
  });

  test('findInTexts: the library search on texts with no index equals the indexed search', () {
    const texts = [
      '\u05d5\u05d9\u05d0\u05de\u05e8 \u05de\u05e9\u05d4 \u05d0\u05dc \u05d4\u05e2\u05dd',
      '\u05d0\u05de\u05e8 \u05e8\u05d1\u05d9 \u05d9\u05d5\u05d7\u05e0\u05df',
      '\u05e8\u05d1\u05d9 \u05d9\u05d5\u05d7\u05e0\u05df \u05d0\u05de\u05e8',
      '<b>\u05de\u05e9\u05d4</b> \u05d0\u05de\u05e8 \u05dc\u05e8\u05d1\u05d9',
    ];
    const moshe = '\u05de\u05e9\u05d4', rabbi = '\u05e8\u05d1\u05d9', amar = '\u05d0\u05de\u05e8';
    final dir = Directory.systemTemp.createTempSync('se_dart_find_in_texts_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 30000000, threads: 1);
    for (var i = 0; i < texts.length; i++) {
      w.add(LineDocument(lineId: i, position: i, bookId: 0, text: texts[i]));
    }
    w.commit();
    w.close();
    String indexed(SearchOptions o) {
      final s = idx.search(o);
      s.matchMode = SnippetMatchMode.allMatches;
      final hits = s.hits(0, 100);
      final snippets = s.locateBatch([for (final h in hits) texts[h.lineId]]);
      final out = [
        for (var i = 0; i < hits.length; i++)
          if (snippets[i] case final sn?) '${hits[i].lineId}:${[for (final m in sn.marks) '${m.start}+${m.length}'].join(',')}'
      ].join(';');
      s.close();
      return out;
    }
    String found(TextFindResult r) =>
        [for (final t in r.texts) '${t.text}:${[for (final m in t.matches) '${m.start}+${m.length}'].join(',')}'].join(';');
    for (final o in [
      SearchOptions(terms: [WordSpec(moshe)]),
      SearchOptions(terms: [WordSpec(rabbi, options: WordOptions(grammarPrefixes: true)), WordSpec(amar)]),
      SearchOptions(terms: [WordSpec(rabbi), WordSpec(amar)], maxWordDistance: 1, requireOrdered: true),
      SearchOptions(terms: [WordSpec('$amar*', wildcard: '$amar*'), WordSpec(rabbi, exclude: true)]),
    ]) {
      final r = findInTexts(o, texts);
      expect(r.texts, isNotEmpty, reason: '${o.toJson()}');
      expect(found(r), indexed(o), reason: '${o.toJson()}');
    }
    final one = findInTexts(SearchOptions(terms: [WordSpec(moshe)]), texts);
    expect(one.terms, [moshe]);
    expect(one.texts.first.matches, [const TextMatch(6, 3, 0)]);
    final cancel = SearchCancelToken()..cancel();
    expect(() => findInTexts(SearchOptions(terms: [WordSpec(moshe)]), texts, cancel: cancel), throwsA(isA<SeforimEngineException>()));
    idx.close();
    dir.deleteSync(recursive: true);
  });

  test('findAllMatches: words, phrase, marks, quotes, UTF-16 (issues #14 / #23)', () {
    const a = 'אב', b = 'גד';
    final t = '$a $b $a <b>$b</b> $a';
    expect(findAllMatches(t, [a]).map((m) => m.start).toList(), [0, 6, 19]);
    expect(findAllMatches(t, [a, b]).map((m) => m.term).toList(), [0, 1, 0, 1, 0]);
    expect(findAllMatches(t, ['$a $b'], phrase: true).map((m) => m.start).toList(), [0, 3, 6, 12]);
    expect(findAllMatches('$a $a $a', [a, a], phrase: true).length, 3);
    expect(findAllMatches('אָב x', [a]), [const TextMatch(0, 3, 0)]);
    expect(findAllMatches('$a אָב', ['אָב'], matchMarks: true).map((m) => m.start).toList(), [3]);
    const q = 'אב"ג', plain = 'אבג';
    expect(findAllMatches('x $q', [plain]), [const TextMatch(2, 4, 0)]); // quotes read as the walks do
    expect(findAllMatches('x $plain', [q]), isEmpty);
    expect(findAllMatches('x $q', [plain], ignoreQuotes: true), [const TextMatch(2, 4, 0)]);
    expect(findAllMatches('\u{1F600} $a', [a]).single.start, 3);
    expect(findAllMatches('', [a]), isEmpty);
  });

  test('locateLines: same snippets as locateBatch on the joined lines', () {
    final word = text.split(' ').first;
    final a = index.searchRequest(SearchRequest(groups: [QueryGroup.word(word)]));
    final b = index.searchRequest(SearchRequest(groups: [QueryGroup.word(word)]));
    String k(List<Snippet?> l) => [
          for (final s in l)
            s == null
                ? '-'
                : '${s.score} ${s.wordDistance} ${s.windowWordCount} ${s.start} ${s.end} ${s.flags} '
                    '${s.marks.map((m) => '${m.start}/${m.length}/${m.termId}').join(';')}'
        ].join('|');
    final hit = a.hits(0, 1).single;
    expect(k(b.locateLines([HitLines(0, [(hit.lineId, text)])])), k(a.locateBatch([text])));
    // a short window widened over a neighbour line (looked up by id), joined by a space
    expect(k(b.locateLines([HitLines(-1, [(8, text2), (7, text), (99, '')])])), k(a.locateBatch(['$text2 $text'])));
    expect(b.takeNewTerms(), a.takeNewTerms());
    a.close();
    b.close();
  });

  test('catalog order and AND of groups', () {
    final s = index.searchRequest(SearchRequest(groups: [const QueryGroup.wildcard('ברא*')]));
    expect(s.allHits().map((h) => h.lineId).toList(), [8]);
    expect(s.hits(0, 1).single.bookId, 2);
    // paging edges: a non-positive page size is rejected before iteration,
    // negative offsets / counts throw, past-the-end and empty pages are empty
    expect(() => s.allHits(pageSize: 0), throwsArgumentError);
    expect(() => s.allHits(pageSize: -1), throwsArgumentError);
    expect(s.allHits(pageSize: 1).map((h) => h.lineId).toList(), [8]);
    expect(() => s.hits(-1, 1), throwsArgumentError);
    expect(() => s.hits(0, -1), throwsArgumentError);
    expect(s.hits(0, 0), isEmpty);
    expect(s.hits(1, 5), isEmpty);
    expect(s.hits(0, 1 << 40).length, 1);
    s.close();
    final inBook1 = index.searchRequest(SearchRequest(groups: [const QueryGroup.wildcard('ברא*')], books: [1]));
    expect(inBook1.hitCount, 0);
    inBook1.close();
    final inBook2 = index.searchRequest(SearchRequest(groups: [const QueryGroup.wildcard('ברא*')], books: [2, 5]));
    expect(inBook2.allHits().map((h) => h.lineId).toList(), [8]);
    inBook2.close();
    final noBooks = index.searchRequest(SearchRequest(groups: [const QueryGroup.wildcard('ברא*')], books: []));
    expect(noBooks.hitCount, 0);
    noBooks.close();
    final none = index.searchRequest(SearchRequest(groups: [
      const QueryGroup.word('בראשית'),
      const QueryGroup.word('למשה'),
    ]));
    expect(none.hitCount, 0);
    none.close();
  });

  test('distance filter drops far matches in locate', () {
    final s = index.searchRequest(SearchRequest(
      groups: [const QueryGroup.word('בראשית'), const QueryGroup.word('הארץ')],
      maxWordDistance: 1,
    ));
    // an index with positions drops the far match during the search (issue #21)
    expect(s.hitCount, 0);
    expect(s.locateBatch([text2]).single, isNull);
    s.close();
  });

  test('exact counts: with and without a text-level filter', () {
    const bereshit = 'בראשית';
    const haaretz = 'הארץ';
    final far = index.searchRequest(SearchRequest(
      groups: [const QueryGroup.word(bereshit), const QueryGroup.word(haaretz)],
      maxWordDistance: 1,
    ));
    // an index with positions decides the hits during the search (issue
    // #21): the far match is gone and the counts are exact at once
    expect(far.countNeedsText, isFalse);
    expect(far.hitCount, 0);
    final c = far.counts();
    expect(c.exact, isTrue);
    expect(c.total, 0);
    expect(c.byBook, isEmpty);
    expect(() => far.countBatch([text2]), throwsA(isA<SeforimEngineException>()));
    far.close();
    // without positions the text decides it (FtsLib)
    final dir = Directory.systemTemp.createTempSync('se_dart_flat_counts_');
    final flat = SeforimIndex.create(dir.path, const IndexOptions(positions: false));
    final w = flat.openWriter(heapBytes: 30000000, threads: 1);
    w.add(LineDocument(lineId: 2, position: 0, bookId: 2, text: text2));
    w.commit();
    w.close();
    final ff = flat.searchRequest(SearchRequest(
      groups: [const QueryGroup.word(bereshit), const QueryGroup.word(haaretz)],
      maxWordDistance: 1,
    ));
    expect(ff.countNeedsText, isTrue);
    expect(ff.counts().exact, isFalse);
    expect(ff.countBatch([text2]), 0);
    expect(ff.counts().exact, isTrue);
    expect(ff.counts().total, 0);
    ff.close();
    flat.close();
    dir.deleteSync(recursive: true);
    final plain = index.searchRequest(SearchRequest(groups: [const QueryGroup.word(bereshit)]));
    expect(plain.countNeedsText, isFalse);
    final p = plain.counts();
    expect([p.total, p.validated, p.exact], [1, 1, true]);
    expect(p.byBook, {2: 1});
    plain.close();
  });

  test('second writer: lock error on the same and on another handle (issue #31)', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_lock_');
    final one = SeforimIndex.create(dir.path);
    final other = SeforimIndex.open(dir.path);
    final first = one.openWriter(heapBytes: 30000000, threads: 1);
    for (final handle in [one, other]) {
      expect(
          () => handle.openWriter(heapBytes: 30000000, threads: 1),
          throwsA(isA<SeforimEngineException>()
              .having((e) => e.toString(), 'message', contains('LockBusy'))));
    }
    first.add(const LineDocument(lineId: 1, position: 0, bookId: 1, text: 'alpha'));
    first.commit();
    first.close();
    other.openWriter(heapBytes: 30000000, threads: 1).close();
    other.close();
    one.close();
    dir.deleteSync(recursive: true);
  });

  test('cancel token stops the session and later searches', () {
    const bereshit = '\u05D1\u05E8\u05D0\u05E9\u05D9\u05EA';
    final token = SearchCancelToken();
    final s = index.search(SearchOptions(terms: ftsTerms(bereshit)), cancel: token);
    expect(s.hitCount, 1);
    expect(s.locateBatch([text2]).single, isNotNull);
    token.cancel();
    expect(() => s.locateBatch([text2]), throwsA(isA<SearchCancelledException>()));
    expect(() => s.countBatch([text2]), throwsA(isA<SearchCancelledException>()));
    s.close();
    expect(() => index.search(SearchOptions(terms: ftsTerms(bereshit)), cancel: token), throwsA(isA<SearchCancelledException>()));
    // another token from its address
    final other = SearchCancelToken();
    final s2 = index.search(SearchOptions(terms: ftsTerms(bereshit)), cancel: other);
    SearchCancelToken.cancelAt(other.address);
    expect(() => s2.locateBatch([text2]), throwsA(isA<SearchCancelledException>()));
    s2.close();
  });

  test('any + fuzzy + a host-joined longer text', () {
    final s = index.searchRequest(SearchRequest(groups: [
      const QueryGroup.any([QueryGroup.word('משה'), QueryGroup.fuzzy('למשא', 1)]),
    ]));
    expect(s.hitCount, 1);
    final own = s.locate(text)!;
    final wide = s.locate('לפני $text אחרי');
    expect(wide, isNotNull);
    expect(wide!.windowWordCount, greaterThan(own.windowWordCount));
    s.close();
  });

  test('SearchOptions: query string, global options, per-word overrides', () {
    // global grammar prefixes reach והתורה
    var s = index.search(SearchOptions(terms: ftsTerms('תורה'), grammarPrefixes: true));
    expect(s.hitCount, 1);
    expect(s.locate(text), isNotNull);
    s.close();
    // word 0 overrides the global option
    s = index.search(SearchOptions(terms: ftsTerms('תורה', words: {0: WordOptions(grammarPrefixes: false)}), grammarPrefixes: true));
    expect(s.hitCount, 0);
    s.close();
    // FtsLib syntax in the string; a per-word alternative joins the slot
    s = index.search(SearchOptions(terms: ftsTerms('ברא* ספר', words: {1: WordOptions(alternatives: ['הארץ'])})));
    expect(s.hits(0, 10).map((h) => h.lineId), [8]);
    s.close();
    s = index.search(SearchOptions(terms: ftsTerms('בראשית הארץ'), maxWordDistance: 1));
    expect(s.locateBatch([text2]).single, isNull);
    s.close();
  });

  test('SearchOptions: a negative word has its own options', () {
    const nitna = 'ניתנה';
    const torah = 'תורה';
    int hits(SearchOptions o) {
      final s = index.search(o);
      final n = s.hitCount;
      s.close();
      return n;
    }

    // the global options are the negative word's default...
    expect(hits(SearchOptions(terms: [...ftsTerms(nitna), ...ftsNegative(torah)])), 1);
    expect(hits(SearchOptions(terms: [...ftsTerms(nitna), ...ftsNegative(torah)], grammarPrefixes: true)), 0);
    // ...and its own override wins, either way
    expect(hits(SearchOptions(terms: [...ftsTerms(nitna), ...ftsNegative(torah, words: {0: WordOptions(grammarPrefixes: true)})])), 0);
    expect(
        hits(SearchOptions(
            grammarPrefixes: true, terms: [...ftsTerms(nitna), ...ftsNegative(torah, words: {0: WordOptions(grammarPrefixes: false)})])),
        1);
    // its alternatives join its slot
    expect(
        hits(SearchOptions(
            terms: [...ftsTerms(nitna), ...ftsNegative('ספר', words: {0: WordOptions(alternatives: ['למשה'])})])),
        0);
    // a phrase alternative of the negative query (positions: in the query)
    expect(
        hits(SearchOptions(terms: ftsTerms(nitna),
            exclude: ExcludeOptions(phraseAlternatives: [PhraseOptions([WordSpec(nitna), WordSpec('למשה')])]))),
        0);
  });

  test('paired readings keep their second reading', () {
    expect(SeforimIndex.reducePairedReadings('א (בג) [דה] ו'), 'א  דה  ו');
    expect(SeforimIndex.reducePairedReadings('(א) ב'), '(א) ב');
  });

  test('ABI edges: embedded NUL, id domain, SeBuffer layout', () {
    // ptr + length output: an embedded NUL survives
    expect(SeforimIndex.reducePairedReadings('a b'), 'a b');
    expect(SeforimIndex.reducePairedReadings(''), '');
    // ids are 0..=i64::MAX: a negative Dart int is a u64 above it, rejected
    final dir = Directory.systemTemp.createTempSync('se_dart_ids_');
    final i = SeforimIndex.create(dir.path);
    final w = i.openWriter(heapBytes: 30000000, threads: 1);
    expect(() => w.add(const LineDocument(lineId: -1, position: 0, bookId: 1, text: 'x')),
        throwsA(isA<SeforimEngineException>()));
    expect(() => w.delete(-1), throwsA(isA<SeforimEngineException>()));
    w.add(const LineDocument(lineId: 0x3fffffffffffffff, position: 0, bookId: 1, text: 'x'));
    w.close();
    i.close();
    dir.deleteSync(recursive: true);
    // the struct returned by value: three pointer-sized words on every target
    expect(sizeOf<SeBuffer>(), 3 * sizeOf<IntPtr>());
  });

  test('errors surface as exceptions', () {
    expect(() => SeforimIndex.open('${tmp.path}/nope'), throwsA(isA<SeforimEngineException>()));
  });

  test('count without hits, first values, issue #50 options (ABI 86)', () {
    // the totals of a search, equal to the session's exact counts
    for (final o in [
      SearchOptions(terms: [WordSpec('בראשית')]),
      SearchOptions(terms: [WordSpec('ברא*', wildcard: 'ברא*')], books: [2, 5]),
      SearchOptions(terms: [WordSpec('ברא*', wildcard: 'ברא*')], books: [1]),
      SearchOptions(terms: ftsTerms('"ניתנה למשה"')),
    ]) {
      final c = index.count(o);
      final s = index.search(o);
      final want = s.counts();
      s.close();
      expect([c.total, c.byBook, c.exact, c.truncated, c.declined], [want.total, want.byBook, true, false, false]);
    }
    // a fuzzy distance above 2 is the host's to refuse (the engine searches at 3 at most)
    expect(() => index.count(SearchOptions(terms: [WordSpec('x', options: WordOptions(fuzzyDistance: 9))])),
        returnsNormally);
    // a column's first value per line id (0: unknown line)
    expect(index.firstValues('book_id', [8, 7, 99]), [2, 1, 0]);
    expect(index.firstValues('book_id', []), <int>[]);
    // the options' wire form: sent only when set
    final plain = SearchOptions(terms: [WordSpec('a')]).toJson();
    for (final k in ['divine_name_spellings', 'alternatives_as_phrases', 'cap_in_scope', 'bm25_relevance', 'max_hits', 'window_per_form', 'typo_mode']) {
      expect(plain.containsKey(k), isFalse, reason: k);
    }
    final on = SearchOptions(
      terms: [WordSpec('a')],
      divineNameSpellings: false,
      alternativesAsPhrases: true,
      capInScope: true,
      bm25Relevance: true,
      maxHits: 5,
      windowPerForm: true,
      typoMode: TypoMode.sampledList,
      ktivMaxVariants: 16,
      relevanceParams: const RelevanceParams(typedPhrase: 7),
      exclude: ExcludeOptions(sameSection: true, sameSectionAdjacent: true),
    ).toJson();
    expect([on['divine_name_spellings'], on['alternatives_as_phrases'], on['cap_in_scope'], on['bm25_relevance']],
        [false, true, true, true]);
    expect([on['max_hits'], on['window_per_form'], on['typo_mode'], on['ktiv_max_variants']], [5, true, 'sampled_list', 16]);
    expect(on['relevance_params'], {'typed_phrase': 7.0});
    expect((on['exclude'] as Map)['same_section_adjacent'], isTrue);
  });

  test('results order: catalog, relevance, generation', () {
    // line 7 holds the first word as typed (tier 0), line 8 the second with a prefix (tier 1)
    const q = 'ניתנה | ראשית';
    List<int> ids(SearchOptions o) {
      final s = index.search(o);
      final r = s.allHits().map((h) => h.lineId).toList();
      s.close();
      return r;
    }

    expect(ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true)), [8, 7]);
    // resume after a position: the rest of the catalog-order run
    expect(ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, afterPosition: 0)), [7]);
    expect(ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, afterPosition: 1)), <int>[]);
    // issue #12: the resume carries the first page's order stamp; a stale one throws
    final first = index.search(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true));
    final stamp = first.info().orderStamp;
    first.close();
    expect(stamp.length, 16);
    expect(ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, afterPosition: 0, resumeStamp: stamp)), [7]);
    expect(() => index.search(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, afterPosition: 0, resumeStamp: 'stale')),
        throwsA(isA<StaleResumeException>()));
    expect(ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, order: ResultsOrder.relevance)), [7, 8]);
    // host relevance parameters: equal tier boosts leave the catalog order
    expect(
        ids(SearchOptions(terms: ftsTerms(q), grammarPrefixes: true, order: ResultsOrder.relevance,
            relevanceParams: const RelevanceParams(tierBoosts: [1, 1, 1, 1]))),
        [8, 7]);
    expect(SearchOptions(terms: ftsTerms(q), relevanceParams: const RelevanceParams()).toJson().containsKey('relevance_params'),
        isFalse);
    expect(SearchOptions(terms: ftsTerms(q), relevanceParams: const RelevanceParams(fuzzyLexical: 5)).toJson()['relevance_params'],
        {'fuzzy_lexical': 5.0});
    expect(
        ids(SearchOptions(terms: ftsTerms(q),
            grammarPrefixes: true, order: ResultsOrder.generation, bookGenerations: {1: 0, 2: 1})),
        [7, 8]);
    final json = SearchOptions(terms: ftsTerms(q), order: ResultsOrder.generation, bookGenerations: {2: 3}).toJson();
    expect(json['order'], 'generation');
    expect(json['book_generations'], [
      [2, 3]
    ]);
    expect(SearchOptions(terms: ftsTerms(q)).toJson().containsKey('order'), isFalse);
  });

  test('relevance of a phrase without positions: catalog order + notice', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_flat_');
    final flat = SeforimIndex.create(dir.path, const IndexOptions(positions: false));
    final w = flat.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 1, position: 1, bookId: 1, text: 'alpha beta'));
    w.add(const LineDocument(lineId: 2, position: 0, bookId: 1, text: 'alpha gamma beta'));
    w.commit();
    w.close();
    final s = flat.search(SearchOptions(terms: ftsTerms('alpha beta'),
        proximity: const Proximity.ordered([0]), order: ResultsOrder.relevance));
    expect(s.allHits().map((h) => h.lineId).toList(), [2, 1]);
    expect(s.info().notices, [SearchInfo.relevanceNeedsPositions]);
    s.close();
    final c = flat.search(SearchOptions(terms: ftsTerms('alpha beta'), proximity: const Proximity.ordered([0])));
    expect(c.info().notices, isEmpty);
    c.close();
    flat.close();
    dir.deleteSync(recursive: true);
  });

  test('addAll: a batch indexes as add per line', () {
    const alpha = '\u05d0\u05dc\u05e4\u05d4\u05d0', beta = '\u05d1\u05d9\u05ea\u05d0';
    final docs = [
      const LineDocument(lineId: 1, position: 0, bookId: 1, text: '$alpha $beta', sectionOf: 5),
      const LineDocument(lineId: 2, position: 1, bookId: 1, text: '', noCross: true),
      const LineDocument(lineId: 3, position: 2, bookId: 2, text: '<b>$beta</b> $alpha'),
    ];
    List<int> hits(void Function(IndexWriter) feed) {
      final dir = Directory.systemTemp.createTempSync('se_dart_batch_');
      final idx = SeforimIndex.create(dir.path);
      final w = idx.openWriter(heapBytes: 30000000, threads: 1);
      feed(w);
      w.commit();
      w.close();
      final s = idx.search(SearchOptions(terms: ftsTerms(beta)));
      final r = s.allHits().map((h) => h.lineId).toList();
      s.close();
      idx.close();
      dir.deleteSync(recursive: true);
      return r;
    }

    expect(hits((w) => w.addAll(docs)), [1, 3]);
    expect(hits((w) => docs.forEach(w.add)), [1, 3]);
    final dir = Directory.systemTemp.createTempSync('se_dart_batch_bad_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 30000000, threads: 1);
    w.addAll(const []);
    expect(() => w.addAll(const [LineDocument(lineId: -1, position: 0, bookId: 1, text: 'x')]),
        throwsA(isA<SeforimEngineException>().having((e) => e.toString(), 'message', contains('record 0'))));
    w.close();
    idx.close();
    dir.deleteSync(recursive: true);
  });

  test('a count takes in what arrived meanwhile: no batch lost behind complete', () async {
    final dir = Directory.systemTemp.createTempSync('se_dart_line_count_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 50000000, threads: 1);
    const line = '\u05d0\u05dc\u05e4\u05d4 \u05d1\u05d9\u05ea';
    for (var i = 0; i < 4000; i++) {
      w.add(LineDocument(lineId: i, position: i, bookId: 1, text: line));
      if (i == 2000) w.commit();
    }
    w.commit();
    w.close();
    final s = idx.searchStreaming(SearchOptions(lineRegex: '/^\u05d0\u05dc\u05e4\u05d4[ ,]\u05d1\u05d9\u05ea\$/'));
    // count every hit taken in, each time after the next batch arrived
    var first = 0;
    while (!s.isComplete) {
      s.pull(s.hitCount + 1);
      first = s.hitCount;
      await Future<void>.delayed(const Duration(milliseconds: 100));
      s.countBatch(List.filled(s.hitCount - s.counts().validated, line));
    }
    while (!s.pull(s.hitCount + 4096)) {}
    expect(s.hitCount, 4000, reason: 'first $first');
    s.close();
    idx.close();
    dir.deleteSync(recursive: true);
  });

  // maxHits (Otzaria's profile sends 100,000 for a line regex, its MAX_LINE_HITS)
  test('a line regex keeps at most maxHits matching lines, then reads as truncated', () async {
    final dir = Directory.systemTemp.createTempSync('se_dart_line_cap_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 100000000, threads: 1);
    const line = '\u05d0\u05dc\u05e4\u05d4 \u05d1\u05d9\u05ea';
    for (var i = 0; i < 1010; i++) {
      w.add(LineDocument(lineId: i, position: i, bookId: 1 + i ~/ 100, text: line));
    }
    w.commit();
    w.close();
    const pattern = '/^\u05d0\u05dc\u05e4\u05d4[ ,]\u05d1\u05d9\u05ea\$/';
    final s = idx.searchStreaming(SearchOptions(lineRegex: pattern, maxHits: 1000));
    var counted = 0;
    while (true) {
      s.pull(counted + 8192);
      final end = s.hitCount < counted + 8192 ? s.hitCount : counted + 8192;
      if (end <= counted) break;
      s.countBatch(List.filled(end - counted, line));
      counted = s.counts().validated;
    }
    final c = s.counts();
    expect((c.total, c.exact), (1000, true));
    expect((s.hitCount, s.isComplete), (1000, true));
    expect(s.info().truncated, isTrue);
    s.close();
    // the same through the worker isolate
    final worker = await SearchWorker.spawn(dir.path, nativePath: _nativePath());
    final a = await worker.searchStreaming(SearchOptions(lineRegex: pattern, maxHits: 1000));
    counted = 0;
    while (true) {
      await a.pull(counted + 8192);
      final end = a.hitCount < counted + 8192 ? a.hitCount : counted + 8192;
      if (end <= counted) break;
      await a.countBatch(List.filled(end - counted, line));
      counted = (await a.counts()).validated;
    }
    expect((a.hitCount, a.isComplete), (1000, true));
    expect((await a.info()).truncated, isTrue);
    await a.close();
    await worker.close();
    idx.close();
    dir.deleteSync(recursive: true);
  });

  test('user regex of the line kind searches the library: candidates the texts decide', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_line_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 30000000, threads: 1);
    // Hebrew words (Latin letters fold to [Aa] classes under the
    // case-insensitive parse, as in Otzaria, and make no fragments);
    // same lengths as alpha / beta / gamma.
    const alpha = '\u05d0\u05dc\u05e4\u05d4\u05d0', beta = '\u05d1\u05d9\u05ea\u05d0', gamma = '\u05d2\u05de\u05dc\u05d4\u05d0';
    const texts = ['$alpha $beta $gamma', '$alpha $gamma', 'a c'];
    for (var i = 0; i < texts.length; i++) {
      w.add(LineDocument(lineId: 10 + i, position: i, bookId: 1, text: texts[i]));
    }
    w.commit();
    w.close();
    // several words: each its own word walk, AND-ed, in either order
    final words = idx.search(SearchOptions(terms: [WordSpec(gamma, regex: gamma), WordSpec(alpha, regex: alpha)]));
    expect(words.hits(0, 10).map((h) => h.lineId).toList(), [10, 11]);
    words.close();
    // the line kind: the pattern's fixed words pick candidates, the texts decide
    for (final (q, want) in [
      ('/$alpha .* $gamma/', [10]),
      ('/^$alpha[ ,]$gamma\$/', [11]),
      ('/^$alpha/', [10, 11]),
      (r'/^\w[ ]c/', [12]),
    ]) {
      final s = idx.search(SearchOptions(lineRegex: q));
      expect(s.countNeedsText, isTrue, reason: q);
      final hits = s.hits(0, 10);
      final snippets = s.locateBatch([for (final h in hits) texts[h.lineId - 10]]);
      expect([for (var i = 0; i < hits.length; i++) if (snippets[i] != null) hits[i].lineId], want, reason: q);
      s.countBatch([for (final h in hits) texts[h.lineId - 10]]);
      final c = s.counts();
      expect((c.total, c.exact), (want.length, true), reason: q);
      s.close();
    }
    // a matching line's snippet: the whole line, every match marked
    final s = idx.search(SearchOptions(lineRegex: '/^$alpha/'));
    final one = s.locateBatch(['$alpha $beta'])[0]!;
    expect((one.start, one.end, one.marks.length), (0, alpha.length + 1 + beta.length, 1));
    expect(s.takeNewTerms(), ['/^$alpha/']);
    s.close();
    // the waiting close: the FM sidecar repair the searches started writes no
    // file once it returns (issue #52: the plain close let deleteSync race it)
    idx.closeAndWait();
    dir.deleteSync(recursive: true);
  });
  test('FM sidecar auto-repair: built in the background, switchable (issue #28)', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_fm_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 1, position: 0, bookId: 1, text: 'alpha beta'));
    w.add(const LineDocument(lineId: 2, position: 1, bookId: 1, text: 'gamma alphabet'));
    w.mergeAndClose();
    idx.fmAutoRepair = false;
    idx.search(SearchOptions(terms: ftsTerms('*lph*'))).close();
    expect(idx.fmSidecarRebuilding, isFalse);
    expect(idx.hasFmSidecar, isFalse);
    idx.fmAutoRepair = true;
    final s = idx.search(SearchOptions(terms: ftsTerms('*lph*')));
    expect(s.hitCount, 2);
    s.close();
    final until = DateTime.now().add(const Duration(seconds: 30));
    while (idx.fmSidecarRebuilding && DateTime.now().isBefore(until)) {
      sleep(const Duration(milliseconds: 10));
    }
    expect(idx.fmSidecarRebuilding, isFalse);
    expect(idx.hasFmSidecar, isTrue);
    expect(idx.fmSidecarProblem, isNull);
    idx.close();
    dir.deleteSync(recursive: true);
  });
  test('resortAndClose: books move, every hit kept, cancel leaves the index', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_resort_');
    final idx = SeforimIndex.create(dir.path);
    final w = idx.openWriter(heapBytes: 30000000, threads: 1);
    for (var p = 0; p < 30; p++) {
      w.add(LineDocument(lineId: 100 + p, position: p, bookId: 1 + p ~/ 10, text: 'alpha line$p'));
    }
    w.commit('x');
    w.close();
    List<PlacedHit> all() {
      final s = idx.search(SearchOptions(terms: ftsTerms('alpha')));
      final h = s.hits(0, s.hitCount);
      s.close();
      return h;
    }

    final before = all();
    final cancel = SearchCancelToken()..cancel();
    expect(() => idx.openWriter(heapBytes: 30000000, threads: 1).resortAndClose([3, 1, 2], cancel: cancel),
        throwsA(isA<SearchCancelledException>()));
    expect(all().map((h) => h.position).toList(), before.map((h) => h.position).toList());
    final progress = ResortProgressCell();
    final lines = idx.openWriter(heapBytes: 30000000, threads: 1).resortAndClose([3, 1, 2], progress: progress);
    expect(lines, 30);
    expect(progress.read().stage, ResortStage.done);
    final after = all();
    expect(after.map((h) => h.bookId).toList(), [for (final b in [3, 1, 2]) for (var i = 0; i < 10; i++) b]);
    expect(after.map((h) => h.position).toList(), [for (var i = 0; i < 30; i++) i]);
    expect((after.map((h) => h.lineId).toList()..sort()), before.map((h) => h.lineId).toList());
    expect(() => idx.openWriter(heapBytes: 30000000, threads: 1).resortAndClose([3, 1, 3]),
        throwsA(isA<SeforimEngineException>()));
    idx.close();
    dir.deleteSync(recursive: true);
  });
}

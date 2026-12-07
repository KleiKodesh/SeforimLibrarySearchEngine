// SearchOptions.terms (appendix H: words + flags): the JSON shape matches the
// engine's serde names, and explicit terms equal the test helper's parse of
// FtsLib-style text (hits and matched terms).
import 'dart:io';

import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';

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
  test('WordSpec JSON uses the engine names, flat', () {
    final w = WordSpec('ab',
        options: WordOptions(grammarPrefixes: true, fuzzyDistance: 1, alternatives: ['cd']),
        wildcard: 'a*b',
        ftslibGrammar: const FtsLibGrammar(prefixes: true),
        regex: 'a.b',
        exclude: false,
        phrase: 2,
        gapToNext: 3,
        alternatives: [WordSpec('ef', wildcard: 'e?f'), 'gh']);
    expect(w.toJson(), {
      'text': 'ab',
      'alternatives': [
        'cd',
        {'text': 'ef', 'wildcard': 'e?f'},
        'gh'
      ],
      'fuzzy_distance': 1,
      'grammar_prefixes': true,
      'wildcard': 'a*b',
      'ftslib_grammar': {'prefixes': true, 'suffixes': false},
      'regex': 'a.b',
      'exclude': false,
      'phrase': 2,
      'gap_to_next': 3,
    });
    final o = SearchOptions(terms: [WordSpec('x')]).toJson();
    expect(o.containsKey('query'), isFalse);
    expect(o['terms'], [
      {'text': 'x'}
    ]);
    expect(SearchOptions(lineRegex: '/a b/').toJson()['line_regex'], '/a b/');
    expect(() => WordSpec('x', alternatives: [3]).toJson(), throwsArgumentError);
  });

  group('terms == query on an index', () {
    late Directory tmp;
    final native = _nativePath();
    final texts = <int, String>{
      for (var i = 0; i < 30; i++)
        100 + i: 'w$i alpha ${i.isEven ? 'beta' : 'betta'} ${'pad ' * (i % 4)}gamma ${i % 3 == 0 ? 'delta' : 'omega'} end$i',
    };

    setUpAll(() {
      SeforimNative.load(native);
      tmp = Directory.systemTemp.createTempSync('se_dart_terms_');
      final index = SeforimIndex.create(tmp.path);
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      var pos = 0;
      for (final e in texts.entries) {
        w.add(LineDocument(lineId: e.key, position: pos++, bookId: 1, text: e.value));
      }
      w.commit();
      w.close();
      index.close();
    });

    tearDownAll(() {
      try {
        tmp.deleteSync(recursive: true);
      } catch (_) {}
    });

    String run(SeforimIndex index, SearchOptions o) {
      final s = index.search(o);
      final ids = [for (final h in s.allHits()) h.lineId];
      return '$ids ${s.groupTerms()}';
    }

    final cases = <String, List<WordSpec>>{
      'alpha beta': [WordSpec('alpha'), WordSpec('beta')],
      'bet* gamma': [WordSpec('bet*', wildcard: 'bet*'), WordSpec('gamma')],
      'beta~1': [WordSpec('beta', options: WordOptions(fuzzyDistance: 1))],
      'alpha | delta': [
        WordSpec('alpha', alternatives: [WordSpec('delta')])
      ],
      '"alpha beta" gamma': [WordSpec('alpha', phrase: 0), WordSpec('beta', phrase: 0), WordSpec('gamma')],
    };
    cases.forEach((query, terms) {
      test(query, () {
        final index = SeforimIndex.open(tmp.path);
        try {
          final a = run(index, SearchOptions(terms: ftsTerms(query)));
          final b = run(index, SearchOptions(terms: terms));
          expect(b, a);
          expect(a, isNot(startsWith('[] ')));
        } finally {
          index.close();
        }
      });
    });

    test('exclude word = the negative query', () {
      final index = SeforimIndex.open(tmp.path);
      try {
        final a = run(index, SearchOptions(terms: [...ftsTerms('alpha'), ...ftsNegative('delta')]));
        final b = run(index, SearchOptions(terms: [WordSpec('alpha'), WordSpec('delta', exclude: true)]));
        expect(b, a);
        expect(a, isNot(startsWith('[] ')));
      } finally {
        index.close();
      }
    });

    test('gap_to_next = an ordered proximity', () {
      final index = SeforimIndex.open(tmp.path);
      try {
        final a = run(index, SearchOptions(terms: ftsTerms('alpha gamma'), proximity: Proximity.ordered([2])));
        final b = run(index, SearchOptions(terms: [WordSpec('alpha', gapToNext: 2), WordSpec('gamma')]));
        expect(b, a);
      } finally {
        index.close();
      }
    });
  });
}

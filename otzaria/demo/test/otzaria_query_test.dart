import 'dart:io';

import 'package:otzaria_search/otzaria_query.dart';
import 'package:otzaria_search/otzaria_search.dart' show SeforimIndex, LineDocument, HitReference, SearchOptions;
import 'package:test/test.dart';

import 'terms_view.dart';

void main() {
  test('a user regex goes to the engine whole, with no options', () {
    const re = '/\u05E9\u05DC\u05D5?\u05DD \u05E2\u05D5\u05DC\u05DD/';
    final s = OtzariaSearch(query: ' $re ', distance: 3, wordMatchMode: WordMatchMode.mostWords).toOptions().toJson();
    expect(termsOf(s).map((t) => t['regex']), ['\u05E9\u05DC\u05D5?\u05DD', '\u05E2\u05D5\u05DC\u05DD']);
    expect(s.containsKey('query'), isFalse);
    expect(s.containsKey('proximity'), isFalse);
    expect(s.containsKey('word_match'), isFalse);
    expect(isUserRegex('/a/ /b/'), isFalse);
    expect(isUserRegex('//'), isFalse);
    expect(isUserRegex('/ ab/'), isTrue);
    // an invalid pattern is searched as words, with the options
    final bad = OtzariaSearch(query: '/a(b c/', distance: 3).toOptions().toJson();
    expect(termsOf(bad).any((t) => t.containsKey('regex')), isFalse);
    expect(bad.containsKey('proximity'), isTrue);
  });

  test('settings pass through: one-letter words are words', () {
    // the one-letter word is a slot of its own, with its own gaps, and the
    // engine counts it for wordMatch
    final s = OtzariaSearch(
      query: 'משה ו תורה',
      distance: 2,
      wordMatchMode: WordMatchMode.mostWords,
      customSpacing: {0: 1},
    ).toOptions().toJson();
    expect(termsQuery(s), 'משה ו תורה');
    expect(s['word_match'], {'mode': 'most_words'});
    // a partial mode has no distance or order
    expect(s.containsKey('proximity'), isFalse);
    final all = OtzariaSearch(
      query: 'משה ו תורה',
      distance: 2,
      customSpacing: {0: 1},
    ).toOptions().toJson();
    expect(all['proximity'], {
      'mode': 'ordered',
      'gaps': [1, 2]
    });
  });

  test('partial modes: a repeated word counts once, its options and alternatives merged', () {
    const a = 'אב', b = 'גד', x = 'הו', y = 'זח';
    final s = OtzariaSearch(
      query: '$a $b $a',
      wordMatchMode: WordMatchMode.atLeast,
      wordMatchCount: 2,
      wordOptions: {
        2: {OtzariaOption.prefixes}
      },
      alternativeWords: {
        0: [x],
        2: [y, x]
      },
    ).toOptions().toJson();
    expect(termsQuery(s), '$a $b');
    expect(s['word_match'], {'mode': 'at_least', 'count': 2});
    expect(s.containsKey('proximity'), isFalse);
    // Otzaria's prefix window by each root's length (2 letters: 4), sent by the profile
    expect(termsWords(s), {
      '0': {
        'advanced_prefixes': true,
        'prefix_max_letters': 4,
        'alternatives': [
          {'text': x, 'prefix_max_letters': 4},
          {'text': y, 'prefix_max_letters': 4}
        ]
      }
    });
    // all words: the repeated word stays (ordered phrase)
    expect(OtzariaSearch(query: '$a $b $a').toOptions().toJson().let(termsQuery), '$a $b $a');
  });

  test('quoted phrases stay quoted; an acronym quotes nothing', () {
    const a = 'אב', b = 'גד', c = 'הו', d = 'זח';
    const acronym = 'רמב"ם';
    String q(String query, [SearchMode mode = SearchMode.advanced]) =>
        OtzariaSearch(query: query, mode: mode).toOptions().toJson().let(termsQuery);
    expect(q('"$a $b"'), '"$a $b"');
    expect(q('$a ״$b $c״ $d'), '$a "$b $c" $d');
    expect(q('„$a“ $b “$c $d”'), '"$a" $b "$c $d"');
    expect(q('$acronym $a'), '$acronym $a');
    expect(q('"$acronym $a" $b'), '"$acronym $a" $b');
    expect(q('"$a $b'), '$a $b');
    // fuzzy mode writes ~N on every word; Otzaria's plain fuzzy query has
    // no phrases (build_fuzzy_query_from_terms), so the quotes go
    expect(q('"$a $b" $c', SearchMode.fuzzy), '$a~1 $b~1 $c~1');
  });

  test('a paired reading keeps its second reading (engine rule)', () {
    final s = OtzariaSearch(query: '(אב) [גד] הו', distance: 0).toOptions().toJson();
    expect(termsQuery(s), 'גד הו');
    expect(s['proximity'], {
      'mode': 'ordered',
      'gaps': [0]
    });
  });

  test('negative words have their own options and alternatives', () {
    const torah = 'תורה';
    const beracha = 'ברכה';
    const shalom = 'שלום';
    // no negative options given: every negative word takes the global set
    final inherit = OtzariaSearch(
      query: torah,
      globalOptions: {OtzariaOption.grammaticalPrefixes: true},
      negativeQuery: '$beracha $shalom',
    ).toOptions().toJson();
    expect(inherit['grammar_prefixes'], isTrue);
    final inheritEx = inherit['exclude'] as Map<String, Object?>;
    expect(termsQuery(inherit, negative: true), '$beracha $shalom');
    expect(inheritEx.containsKey('query'), isFalse);
    expect(termsWords(inherit, negative: true), isEmpty);
    // Otzaria's negativeSearchOptions: each word its full set (word 0 none,
    // so prefixes off for it); negativeAlternativeWords join word 0's slot
    final own = OtzariaSearch(
      query: torah,
      globalOptions: {OtzariaOption.grammaticalPrefixes: true},
      negativeQuery: '$beracha $shalom',
      negativeWordOptions: {
        1: {OtzariaOption.grammaticalPrefixes, OtzariaOption.fullOrDefective}
      },
      negativeAlternativeWords: {
        0: [torah]
      },
    ).toOptions().toJson();
    expect(own['grammar_prefixes'], isTrue);
    expect(termsWords(own, negative: true), {
      '0': {
        'alternatives': [torah],
        'grammar_prefixes': false
      },
      // ktiv through grammatical prefixes: Otzaria's 16 forms, sent by the profile
      '1': {'ktiv_male_haser': true, 'ktiv_max_variants': 16},
    });
  });

  test('exact mode sends no word match', () {
    final s = OtzariaSearch(query: 'משה תורה', mode: SearchMode.exact).toOptions().toJson();
    expect(s.containsKey('word_match'), isFalse);
    expect(s['proximity'], {
      'mode': 'ordered',
      'gaps': [0]
    });
  });

  test('exact mode allows Otzaria exactWordOptionKeys only (issue #9 CB04)', () {
    expect(OtzariaOption.exactAllowed, {
      OtzariaOption.grammaticalPrefixes,
      OtzariaOption.grammaticalSuffixes,
      OtzariaOption.fullOrDefective,
      OtzariaOption.partial,
      OtzariaOption.typoTolerance,
    });
  });

  // Engine scanner word counts (FtsLib / Otzaria word model: runs of letters,
  // marks and ASCII digits; quotes stay only between letters; Otzaria's
  // transparent chars `*[]^$\+.~` ` and bidi / zero-width chars join).
  test('words split as the engine scanner does (issue #9 CB05)', () {
    const a = '\u05D0\u05D1', b = '\u05D2\u05D3', c = '\u05D4\u05D5';
    final cases = <String, List<String>>{
      '$a,$b': [a, b],
      '$a.$b;$c': ['$a$b', c],
      '$a[$b]$c': ['$a$b$c'],
      '$a\u200F $b\u200E$c': [a, '$b$c'],
      '$a*$b~$c': ['$a$b$c'],
      '\u05D6\u2019\u05DC $a\u2018': ["\u05D6'\u05DC", "$a'"], // a trailing geresh stays (as in Otzaria)
      '$a:$b!$c?': [a, b, c],
      '$a($b)': [a, b],
      '$a\u05C3 $b\u05C0$c': [a, b, c], // sof pasuq, paseq
      '$a\u2013$b \u00A0$c': [a, b, c], // en dash, nbsp
      '${a}5,$b': ['${a}5', b],
      '\u05D0"\u05D1, $b': ['\u05D0"\u05D1', b],
      '$a/$b+$c': [a, '$b$c'],
    };
    cases.forEach((q, want) => expect(splitQueryWords(q), want, reason: q.codeUnits.toString()));
  });

  test('sanitizer folds space entities and presentation forms (issue #9 CB06)', () {
    const a = '\u05D0\u05D1', b = '\u05D2\u05D3';
    expect(splitQueryWords('$a&nbsp;$b'), [a, b]);
    expect(splitQueryWords('$a&NBSP;$b&#160;$a&ensp;$b&#xa0;$a'), [a, b, a, b, a]);
    // any numeric entity of a space / separator, decimal or hex, any case
    expect(splitQueryWords('$a&#8194;$b&#x2002;$a&#X2003;$b&#xA0;$a&#32;$b&#x3000;$a&#x2028;$b'),
        [a, b, a, b, a, b, a, b]);
    // trailing ';' optional
    expect(splitQueryWords('$a&#xa0$b&nbsp$a&#160$b&emsp$a'), [a, b, a, b, a]);
    // every numeric entity decodes to its char: comma separates, letters join
    expect(splitQueryWords('$a&#44;$b&#x2C$a'), [a, b, a]);
    expect(splitQueryWords('$a&#65;&#x42;$b'), ['${a}AB$b']);
    expect(splitQueryWords('$a&#x05D0;'), ['$aא']);
    // decoded before folding: a presentation form and a maqaf are handled
    expect(splitQueryWords('&#xFB2E;'), splitQueryWords('אַ'));
    expect(splitQueryWords('$a&#x05BE;$b'), [a, b]);
    // invalid code points stay as text (digits remain a word)
    expect(splitQueryWords('$a&#xD800;$b'), [a, 'xD800', b]);
    expect(splitQueryWords('$a&#99999999;$b'), [a, '99999999', b]);
    // a decoded control char separates; a decoded quote follows the quote rules
    expect(splitQueryWords('$a&#0;$b&#9;$a'), [a, b, a]);
    expect(splitQueryWords('&#34;$a&#34;'), splitQueryWords('"$a"'));
    // any other named entity separates, as in the engine's scanner
    expect(splitQueryWords('$a&amp;$b&quot;$a&AMP;$b'), [a, b, a, b]);
    // U+FB2E (alef + patah) -> U+05D0 U+05B7; U+FB31 (bet + dagesh) -> U+05D1 U+05BC
    expect(splitQueryWords('\uFB2E\uFB31'), ['\u05D0\u05B7\u05D1\u05BC']);
  });

  test('the engine takes the demo terms (phrase, negative, edge stars, fuzzy, regex)', () {
    final dir = Directory.systemTemp.createTempSync('otz_terms_');
    try {
      final index = SeforimIndex.create(dir.path);
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      final texts = ['alpha beta gamma', 'alpha gamma beta', 'xalpha betax', 'alpha delta', 'alphx beta'];
      for (var i = 0; i < texts.length; i++) {
        w.add(LineDocument(lineId: i, position: i, bookId: 1, text: texts[i]));
      }
      w.commit();
      w.close();
      List<int> ids(OtzariaSearch r) => [for (final h in index.search(r.toOptions()).allHits()) h.lineId];
      expect(ids(OtzariaSearch(query: '"alpha beta"')), [0]);
      expect(ids(OtzariaSearch(query: 'alpha', negativeQuery: 'delta', distance: 5)), [0, 1]);
      // edge stars = the walk options (Otzaria's affix walks, not any letters)
      expect(ids(OtzariaSearch(query: '*alpha beta*', distance: 5)), containsAll([0, 1]));
      expect(ids(OtzariaSearch(query: 'alpha', mode: SearchMode.fuzzy)), [0, 1, 2, 3, 4]);
      expect(ids(OtzariaSearch(query: '/alph./')), [0, 1, 3, 4]);
      expect(ids(OtzariaSearch(query: 'alpha gamma', customSpacing: {0: 1})), [0, 1]);
      index.close();
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  test('the profile decides: regex proximity, negative spacing, scope, cross-line, several-word alternatives', () {
    const a = 'אב', b = 'גד', c = 'הו', d = 'זח';
    // a user regex of the words kind takes the distance / order as any search
    final re = OtzariaSearch(query: '/$a $b./', distance: 3).toOptions().toJson();
    expect(re['proximity'], {'mode': 'ordered', 'gaps': [3]});
    expect(re.containsKey('cross_line'), isFalse);
    expect(OtzariaSearch(query: '/$a $b./', distance: 2, anyOrder: true).toOptions().toJson()['proximity'],
        {'mode': 'any_order', 'distance': 2});
    expect(OtzariaSearch(query: '/$a./', distance: 2).toOptions().toJson().containsKey('proximity'), isFalse);
    expect(
        OtzariaSearch(query: '/$a $b/', distance: 2, scope: ProximityScope.sameParagraph)
            .toOptions()
            .toJson()
            .containsKey('proximity'),
        isFalse);
    // negativeCustomSpacing: per pair, a missing pair the negative distance
    final neg = OtzariaSearch(
            query: a, negativeQuery: '$b $c $d', distance: 1, negativeDistance: 4, negativeCustomSpacing: {1: 0})
        .toOptions()
        .toJson();
    expect((neg['exclude'] as Map)['proximity'], {'mode': 'ordered', 'gaps': [4, 0]});
    final negPlain = OtzariaSearch(query: a, negativeQuery: '$b $c', distance: 1, negativeDistance: 4).toOptions().toJson();
    expect((negPlain['exclude'] as Map)['proximity'], {'mode': 'ordered', 'gaps': [4]});
    // cross-line: on, off for fuzzy, any order, vocalized, paragraph / section scope
    bool cross(OtzariaSearch s) => s.toOptions().toJson()['cross_line'] == true;
    expect(cross(OtzariaSearch(query: '$a $b', distance: 2)), isTrue);
    expect(cross(OtzariaSearch(query: '$a $b', crossLine: false)), isFalse);
    expect(cross(OtzariaSearch(query: '$a $b', mode: SearchMode.fuzzy)), isFalse);
    expect(cross(OtzariaSearch(query: '$a $b', anyOrder: true)), isFalse);
    expect(cross(OtzariaSearch(query: '$a $b', anyOrder: true, customSpacing: {0: 1})), isTrue);
    expect(cross(OtzariaSearch(query: '$a $b', globalOptions: {OtzariaOption.nikud: true})), isFalse);
    expect(
        cross(OtzariaSearch(query: '$a $b', wordOptions: {
          1: {OtzariaOption.teamim}
        })),
        isFalse);
    expect(cross(OtzariaSearch(query: '$a $b', scope: ProximityScope.sameParagraph)), isFalse);
    expect(cross(OtzariaSearch(query: '$a $b', scope: ProximityScope.sameSection)), isFalse);
    // scope: a paragraph has no distance, a section is the engine's rule
    final para = OtzariaSearch(query: '$a $b', distance: 2, scope: ProximityScope.sameParagraph).toOptions().toJson();
    expect(para.containsKey('proximity'), isFalse);
    final sect = OtzariaSearch(query: '$a $b', distance: 2, scope: ProximityScope.sameSection).toOptions().toJson();
    expect(sect['same_section'], isTrue);
    // a several-word alternative: a phrase in its word's place where the engine takes it
    final alt = OtzariaSearch(query: '$a $b', distance: 1, alternativeWords: {
      0: ['$c $d']
    });
    expect(alt.toOptions().toJson()['alternatives_as_phrases'], isTrue);
    final one = OtzariaSearch(query: a, alternativeWords: {
      0: ['$c $d']
    });
    expect(one.toOptions().toJson()['alternatives_as_phrases'], isTrue);
    final anyOrder = OtzariaSearch(query: '$a $b', anyOrder: true, alternativeWords: {
      0: ['$c $d']
    });
    expect(anyOrder.toOptions().toJson().containsKey('alternatives_as_phrases'), isFalse);
    expect(anyOrder.warnings, isNotEmpty);
    expect(
        OtzariaSearch(query: '$a $b', alternativeWords: {
          0: [c]
        }).toOptions().toJson().containsKey('alternatives_as_phrases'),
        isFalse);
    // in-book line ranges and the reference style ride on the options
    final book = OtzariaSearch(query: a, lineRanges: [(7, 10, 20)]).toOptions();
    expect(book.toJson()['line_ranges'], [
      [7, 10, 20]
    ]);
    expect(book.hitReference, HitReference.tocPath);
    expect(OtzariaSearch(query: '/$a $b/', lineRanges: [(7, 0, 1)]).toOptions().toJson()['line_ranges'], [
      [7, 0, 1]
    ]);
    expect(SearchOptions().hitReference, HitReference.heRef);
  });

  test('otzariaWord: fuzzy is set on the word itself (a word-object alternative inherits no kind flag)', () {
    expect(otzariaWord('ab', fuzzy: 1).toJson(), {'text': 'ab', 'fuzzy_distance': 1});
    expect(otzariaWord('a*b', fuzzy: 1).toJson(), {'text': 'a*b', 'wildcard': 'a*b'});
    expect(otzariaWord('*ab*').toJson(), {'text': 'ab', 'part_of_word': true});
  });
}

extension<T> on T {
  R let<R>(R Function(T) f) => f(this);
}

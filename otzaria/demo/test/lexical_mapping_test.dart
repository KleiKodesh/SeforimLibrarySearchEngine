import 'dart:io';

import 'package:otzaria_search/otzaria_query.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';

import 'terms_view.dart';

// Issue #10: the demo's mapping of Otzaria's fuzzy mode onto the package's
// LexicalDb (its own tests live in the package), on a tiny
// synthetic lexical.db (Otzaria's own dictionary.rs fixture, in part).
const schema = '''
CREATE TABLE base (id INTEGER PRIMARY KEY AUTOINCREMENT, value TEXT NOT NULL UNIQUE);
CREATE TABLE surface (id INTEGER PRIMARY KEY AUTOINCREMENT, value TEXT NOT NULL UNIQUE, base_id INTEGER NOT NULL REFERENCES base(id), notes TEXT);
CREATE TABLE variant (id INTEGER PRIMARY KEY AUTOINCREMENT, value TEXT NOT NULL UNIQUE);
CREATE TABLE surface_variant (surface_id INTEGER NOT NULL REFERENCES surface(id), variant_id INTEGER NOT NULL REFERENCES variant(id), PRIMARY KEY (surface_id, variant_id));
''';

// he lamed kaf family
const hlk = 'הלכ', hlkFinal = 'הלך';
const halachti = 'הלכתי';
const holech = 'הולכ', holechFinal = 'הולך';
// a blacklisted pair of the shipped list: token "lachtoch", base "ken"
const ken = 'כן', veken = 'וכן';
const lachtoch = 'לחתוך';
// rambam with gershayim and without
const rambamQ = 'רמב"ם', rambam = 'רמבם';
const haRambamQ = 'ה$rambamQ', leRambamQ = 'ל$rambamQ';
const haRambam = 'ה$rambam', haRambamG = 'הרמב״ם';
// a one-letter "form" (dropped) in the shin-vav-bet family
const shuv = 'שוב', tashuv = 'תשוב', tav = 'ת\'';

late Directory dir;
late LexicalDb dict;

void main() {
  setUpAll(() {
    dir = Directory.systemTemp.createTempSync('lexical');
    final path = '${dir.path}/lexical.db';
    final db = sqlite3.open(path);
    db.execute(schema);
    final base = db.prepare('INSERT INTO base (id, value) VALUES (?, ?)');
    final surface = db.prepare('INSERT INTO surface (id, value, base_id) VALUES (?, ?, ?)');
    for (final (id, v) in [(1, hlk), (5, ken), (6, shuv), (9, rambamQ), (10, rambam)]) {
      base.execute([id, v]);
    }
    for (final (id, v, b) in [
      (1, halachti, 1), (2, holech, 1), //
      (40, veken, 5), (41, lachtoch, 5),
      (50, tashuv, 6), (51, tav, 6),
      (80, haRambamQ, 9), (81, leRambamQ, 9),
      (90, haRambam, 10), (91, haRambamG, 10),
    ]) {
      surface.execute([id, v, b]);
    }
    base.close();
    surface.close();
    db.close();
    dict = LexicalDb.open(path);
  });
  tearDownAll(() {
    dict.close();
    dir.deleteSync(recursive: true);
  });

  test('fuzzy mode feeds the forms as lexical forms, unmarked when blacklisted', () {
    OtzariaSearch s(String q, SearchMode mode) =>
        OtzariaSearch(query: q, mode: mode, magicDictionary: dict, distance: 2);
    var o = s(halachti, SearchMode.fuzzy).toOptions();
    var w = o.terms[0].options;
    expect(w.lexicalForms, [hlkFinal, holechFinal]); // exact words, no ~N
    expect(w.unmarkedLexicalForms, isEmpty);
    expect(w.alternatives, isEmpty);
    expect(w.maxExpandedTerms, isNull);
    expect(o.toJson()['lexical_fuzzy'], true);
    w = s(lachtoch, SearchMode.fuzzy).toOptions().terms[0].options;
    expect(w.lexicalForms, isEmpty);
    expect(w.unmarkedLexicalForms, [ken, veken]);
    // only the fuzzy mode, as Otzaria
    expect(s(halachti, SearchMode.advanced).toOptions().terms[0].options.toJson(), isEmpty);
    expect(s(halachti, SearchMode.exact).toOptions().terms[0].options.toJson(), isEmpty);
    expect(s(halachti, SearchMode.advanced).toOptions().toJson()['lexical_fuzzy'], isNull);
    // Otzaria's fuzzy query has no distance: words anywhere
    expect(s('$halachti $shuv', SearchMode.fuzzy).toOptions().proximity, isNull);
    // a maqaf joins two index tokens: each is looked up on its own
    o = s('$halachti־$shuv', SearchMode.fuzzy).toOptions();
    expect(termsQuery(o.toJson()), '$halachti~1 $shuv~1');
    expect(o.terms[0].options.lexicalForms, [hlkFinal, holechFinal]);
    expect(o.terms[1].options.lexicalForms, [tashuv]);
    // the whole query quoted: Otzaria's lexical fuzzy phrase, every word
    // fuzzy with its forms, in order within 1 word, 256 terms per word
    o = s('"$halachti $lachtoch"', SearchMode.fuzzy).toOptions();
    expect(termsQuery(o.toJson()), '$halachti~1 $lachtoch~1');
    expect(o.terms[0].options.lexicalForms, [hlkFinal, holechFinal]);
    expect(o.terms[0].options.maxExpandedTerms, 256 - 3);
    expect(o.terms[1].options.unmarkedLexicalForms, [ken, veken]);
    expect(o.terms[1].options.maxExpandedTerms, 256 - 3);
    expect(o.proximity!.toJson(), {'mode': 'ordered', 'gaps': [1]});
    // a quoted part of a longer query: Otzaria's lexical fuzzy phrase in the
    // engine, each word with its forms and the 256-term budget
    o = s('"$halachti $lachtoch" $shuv', SearchMode.fuzzy).toOptions();
    expect(termsQuery(o.toJson()), '"$halachti~1 $lachtoch~1" $shuv~1');
    expect(o.terms[0].options.lexicalForms, [hlkFinal, holechFinal]);
    expect(o.terms[0].options.maxExpandedTerms, 256 - 3);
    expect(o.terms[1].options.unmarkedLexicalForms, [ken, veken]);
    expect(o.terms[2].options.lexicalForms, [tashuv]);
    expect(o.terms[2].options.maxExpandedTerms, isNull);
    expect(o.proximity, isNull);
    // without a dictionary the fuzzy query ignores quotes, as Otzaria's
    o = OtzariaSearch(query: '"$halachti $holech"', mode: SearchMode.fuzzy).toOptions();
    expect(termsQuery(o.toJson()), '$halachti~1 $holech~1');
    expect(o.proximity, isNull);
  });

  test("the negative query's rule: negativeDistance ?? distance, sent by the profile", () {
    Map<String, dynamic>? exclude(OtzariaSearch s) => s.toOptions().toJson()['exclude'] as Map<String, dynamic>?;
    final q = '$halachti $shuv';
    // the positive distance and order (no inheritance in the engine: the profile sends it)
    var e = exclude(OtzariaSearch(query: q, distance: 3, anyOrder: true, customSpacing: {0: 5}, negativeQuery: '$holech $ken'));
    expect(e!['proximity'], {'mode': 'any_order', 'distance': 3});
    expect(e.containsKey('proximity_base'), isFalse);
    // its own distance
    e = exclude(OtzariaSearch(query: q, distance: 3, negativeDistance: 1, negativeQuery: '$holech $ken'));
    expect(e!['proximity'], {'mode': 'ordered', 'gaps': [1]});
    // one negative word or the paragraph scope: no rule (anywhere in the line)
    e = exclude(OtzariaSearch(query: q, distance: 3, negativeQuery: holech));
    expect(e!.containsKey('proximity'), isFalse);
  });
}

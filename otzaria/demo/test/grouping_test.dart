import 'dart:convert';
import 'dart:math';

import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:test/test.dart';

/// FNV-1a 64 of [s]'s UTF-8 bytes, as an unsigned value in a Dart int.
int _fnv(String s) {
  var h = 0xcbf29ce484222325;
  for (final b in utf8.encode(s)) {
    h = (h ^ b) * 0x100000001b3;
  }
  return h;
}

void main() {
  test('keys: section 0 stays alone', () {
    expect(groupKey(Grouping.sameSection, tocEntryId: 5, lineId: 1), (0, 5));
    expect(groupKey(Grouping.sameSection, tocEntryId: 0, lineId: 7), (2, 7));
  });

  test('groups keep catalog order of their first member', () {
    final g = groupInOrder<(int, int)>([(1, 10), (2, 20), (3, 10), (4, 0), (5, 0)],
        (h) => groupKey(Grouping.sameSection, tocEntryId: h.$2, lineId: h.$1));
    expect([for (final x in g) x.members.map((m) => m.$1).toList()], [
      [1, 3],
      [2],
      [4],
      [5],
    ]);
  });

  test('identical text keys: the line hash, 0 alone', () {
    expect(groupKey(Grouping.identicalText, tocEntryId: 5, lineId: 1, textKey: 99), (1, 99));
    expect(groupKey(Grouping.identicalText, tocEntryId: 5, lineId: 7), (2, 7));
  });

  // Otzaria 7.6.2 line_dedup_hash: letters and digits only, after HTML,
  // presentation forms and points; 0 under 12 Hebrew letters
  test('line hash: as 7.6.2 normalizes the line', () {
    const plain = 'אמר רבי יוחנן משום רבי שמעון';
    final h = lineDedupHash(plain);
    expect(h, _fnv(plain.replaceAll(' ', '')));
    // points, cantillation, punctuation, spaces, tags and entities take no part
    expect(lineDedupHash('<b>אָמַר</b> רַבִּי&nbsp;יוֹחָנָן, מִשּׁוּם: רבי  "שמעון".'), h);
    // a presentation form is its letters (U+FB2A = shin with its dot)
    expect(lineDedupHash(plain.replaceFirst('ש', '\u{FB2A}')), h);
    // digits and other letters take part (lower-cased)
    expect(lineDedupHash('$plain 100'), isNot(h));
    expect(lineDedupHash('$plain Abc'), lineDedupHash('$plain aBC'));
    expect(lineDedupHash('$plain abc'), _fnv('${plain.replaceAll(' ', '')}abc'));
    // spelling changes the hash
    expect(lineDedupHash(plain.replaceFirst('יוחנן', 'יוחנן ז')), isNot(h));
    // under 12 Hebrew letters: no hash
    expect(lineDedupHash('אמר רבי יוחנן'), 0);
    expect(lineDedupHash('Hello world, a long latin line'), 0);
  });

  // Catches: the one-pass hash reading a tag, an entity, a presentation form, a
  // mark or a character past 16 bits otherwise than the line's plain text has it.
  test('line hash: as the plain text gives it, on random lines', () {
    final random = Random(5);
    const pieces = [
      'א', 'ש', 'ת', 'ל', 'ו', 'אמר רבי ', 'משום ', '\u05B0', '\u05BC', '\u0591', '\u05BE', '\u05C0', '\u05F3', '\u05F4', //
      '\u05F2', '\u{FB1E}', '\u{FB1F}', '\u{FB2A}', '\u{FB2C}', '\u{FB4F}', '\u{FB37}', '<b>', '</b>', '<br>', '<sup>', //
      '</sup>', '<', '>', '<a href="x;y&z">', '&nbsp;', '&thinsp;', '&amp;', '&', ';', '&;', 'x', 'Z', '7', ' ', '.', //
      '\u00E9', '\u00C9', '\u0130', '\u0660', '\u2070', '\u2013', '\u201D', '\u200F', '\u{1D400}', '\u{10400}', '\uD835',
    ];
    var long = 0;
    for (var n = 0; n < 20000; n++) {
      final line = [for (var i = random.nextInt(40); i >= 0; i--) pieces[random.nextInt(pieces.length)]].join();
      final plain = normalizePdfTextForIndexing(line);
      final kept = [
        for (final r in plain.runes)
          if (RegExp(r'^[\p{Alphabetic}\p{N}]$', unicode: true).hasMatch(String.fromCharCode(r)))
            r >= 0x5D0 && r <= 0x5EA ? String.fromCharCode(r) : String.fromCharCode(r).toLowerCase()
      ].join();
      final letters = kept.runes.where((r) => r >= 0x5D0 && r <= 0x5EA).length;
      expect(lineDedupHash(line), letters < 12 ? 0 : _fnv(kept), reason: line);
      if (letters >= 12) long++;
    }
    expect(long, inInclusiveRange(1000, 19000));
  });
}

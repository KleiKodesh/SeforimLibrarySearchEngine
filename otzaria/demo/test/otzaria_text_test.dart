// Otzaria's text / query helpers (pure Dart, lib/otzaria_text*.dart) and book stamps
// against otzaria_search_engine 7.2.0's own output on the same inputs. The goldens
// (dev/otzaria-text/) were written by the old engine and checked against the former
// Rust port; the user-regex analysis and line matcher come from the engine's C ABI
// (se_regex_plan, se_line_regex_*).
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:sqlite3/sqlite3.dart';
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

Map<String, dynamic> _json(String path) => jsonDecode(File(path).readAsStringSync()) as Map<String, dynamic>;

String _hex(int v) => fingerprintHex(v);

List<Object> _matches(List<HighlightMatch> ms) => [
      for (final m in ms)
        [m.start, m.end, [for (final r in m.wordRanges) [r.start, r.end]]]
    ];

void main() {
  const shared = '../../dev/otzaria-text';
  setUpAll(() => SeforimNative.load(_nativePath()));

  Map<String, dynamic>? pattern(HighlightPattern? p, List<String> texts) => p == null
      ? null
      : {
          'combined': p.combinedPattern,
          'words': p.wordPatterns,
          'eligible': p.wordBoundaryEligible,
          'crossLine': p.matcher.allowsCrossLine(),
          'find': [for (final t in texts) _matches(p.matcher.findMatches(t, requireTokenBoundaries: p.wordBoundaryEligible))],
          'findNoBounds': [for (final t in texts) _matches(p.matcher.findMatches(t))],
          'findWords': [
            for (final t in texts) _matches(p.matcher.findWordMatches(t, requireTokenBoundaries: p.wordBoundaryEligible))
          ],
        };

  HighlightPattern? highlightCase(Map<String, dynamic> c) => generateHighlightPattern(
        query: c['query'] as String,
        distance: c['distance'] as int,
        customSpacing: (c['customSpacing'] as Map).cast<String, String>(),
        alternativeWords: {
          for (final e in (c['alternativeWords'] as Map).entries) int.parse(e.key as String): (e.value as List).cast<String>()
        },
        searchOptions: {
          for (final e in (c['searchOptions'] as Map).entries) e.key as String: (e.value as Map).cast<String, bool>()
        },
        anyOrder: c['anyOrder'] as bool,
      );

  test('query helpers equal the old engine', () {
    final input = _json('$shared/inputs.json');
    final golden = _json('$shared/golden.json');
    final texts = (input['texts'] as List).cast<String>();
    final queries = (input['queries'] as List).cast<String>();
    for (var i = 0; i < queries.length; i++) {
      final q = queries[i];
      final g = golden['queries'][i] as Map<String, dynamic>;
      expect(sanitizeQuery(q), g['sanitize'], reason: 'sanitize $i');
      expect(splitQueryWords(q), g['split'], reason: 'split $i');
      expect([for (final s in queryWordSpans(q)) [s.word, s.start, s.end]], g['spans'], reason: 'spans $i');
      expect(generateLiteralHighlightPattern(q), g['literal'], reason: 'literal $i');
      expect(pattern(generateSmartHighlightPattern(query: q, exact: true), texts), g['smartExact'], reason: 'smartExact $i');
      expect(pattern(generateSmartHighlightPattern(query: q, exact: false), texts), g['smartFuzzy'],
          reason: 'smartFuzzy $i');
    }
  });

  test('highlight patterns and their matchers equal the old engine', () {
    final input = _json('$shared/inputs.json');
    final golden = _json('$shared/golden.json');
    final texts = (input['texts'] as List).cast<String>();
    final cases = (input['highlight'] as List).cast<Map<String, dynamic>>();
    for (var i = 0; i < cases.length; i++) {
      expect(pattern(highlightCase(cases[i]), texts), golden['highlight'][i], reason: 'highlight $i');
    }
  });

  test('7.6.2: highlight matchers, bold-only and PDF-page variants equal otzaria_search_engine 7.6.2', () {
    // golden-762.json: 7.6.2's own output (dev/otzaria-text/golden-762/golden_762.rs)
    final input = _json('$shared/inputs.json');
    final extra = _json('$shared/inputs-762.json');
    final golden = _json('$shared/golden-762.json');
    final texts = (input['texts'] as List).cast<String>();
    final bold = (extra['bold'] as List).cast<String>();
    final pdf = (extra['pdf'] as List).cast<String>();
    final modes = [
      for (final m in extra['pdfModes'] as List)
        (m[0] == null ? null : WordMatchMode.values.byName(m[0] as String), m[1] as int?)
    ];
    final sourceRanges = (extra['sourceRanges'] as List).cast<Map<String, dynamic>>();
    Map<String, dynamic>? full(HighlightPattern? p) {
      final base = pattern(p, texts);
      if (p == null || base == null) return null;
      final m = p.matcher, b = p.wordBoundaryEligible;
      return {
        ...base,
        'bold': [for (final t in bold) _matches(m.findMatchesInBold(t, requireTokenBoundaries: b))],
        'boldNoBounds': [for (final t in bold) _matches(m.findMatchesInBold(t))],
        'boldWords': [for (final t in bold) _matches(m.findWordMatchesInBold(t, requireTokenBoundaries: b))],
        'boldRanges': [
          for (final c in sourceRanges)
            () {
              final t = bold[c['text'] as int];
              final r = [for (final x in c['ranges'] as List) HighlightRange(x[0] as int, x[1] as int)];
              return [
                _matches(m.findMatchesInBold(t, requireTokenBoundaries: b, sourceRanges: r)),
                _matches(m.findWordMatchesInBold(t, requireTokenBoundaries: b, sourceRanges: r)),
              ];
            }()
        ],
        'pdf': [
          for (final t in pdf)
            [
              for (final (mode, count) in modes)
                _matches(m.findPdfWordMatches(t, requireTokenBoundaries: b, wordMatchMode: mode, wordMatchCount: count))
            ]
        ],
        'pdfNoBounds': [for (final t in pdf) _matches(m.findPdfWordMatches(t))],
      };
    }

    final queries = (input['queries'] as List).cast<String>();
    for (var i = 0; i < queries.length; i++) {
      final g = golden['queries'][i] as Map<String, dynamic>;
      expect(full(generateSmartHighlightPattern(query: queries[i], lexicalMode: SemanticLexicalMode.exact)),
          g['smartExact'], reason: 'smartExact $i');
      expect(full(generateSmartHighlightPattern(query: queries[i], lexicalMode: SemanticLexicalMode.fuzzy)),
          g['smartFuzzy'], reason: 'smartFuzzy $i');
    }
    final cases = (input['highlight'] as List).cast<Map<String, dynamic>>();
    for (var i = 0; i < cases.length; i++) {
      expect(full(highlightCase(cases[i])), golden['highlight'][i], reason: 'highlight $i');
    }
  });

  test('highlighting speed (printed; numbers that count come from CI)', () {
    final input = _json('$shared/inputs.json');
    final texts = (input['texts'] as List).cast<String>();
    final cases = (input['highlight'] as List).cast<Map<String, dynamic>>();
    var n = 0;
    final both = Stopwatch()..start();
    for (var r = 0; r < 200; r++) {
      for (final c in cases) {
        final p = highlightCase(c);
        if (p == null) continue;
        for (final t in texts) {
          n += p.matcher.findMatches(t, requireTokenBoundaries: p.wordBoundaryEligible).length;
        }
      }
    }
    both.stop();
    final patterns = [for (final c in cases) highlightCase(c)].whereType<HighlightPattern>().toList();
    final find = Stopwatch()..start();
    for (var r = 0; r < 200; r++) {
      for (final p in patterns) {
        for (final t in texts) {
          n += p.matcher.findMatches(t, requireTokenBoundaries: p.wordBoundaryEligible).length;
        }
      }
    }
    find.stop();
    print('TIMING dart: build+find 200 rounds ${both.elapsedMilliseconds} ms; '
        'find only 200 rounds ${find.elapsedMilliseconds} ms ($n matches)');
    expect(n, greaterThan(0));
  });

  test('user regex plan and matcher equal the old engine', () {
    final input = _json('$shared/inputs.json');
    final golden = _json('$shared/golden.json');
    final texts = (input['texts'] as List).cast<String>();
    final regex = (input['regex'] as List).cast<String>();
    for (var i = 0; i < regex.length; i++) {
      final g = golden['regex'][i] as Map<String, dynamic>;
      final plan = parseUserRegex(regex[i]);
      expect(plan.kind.name, g['kind'], reason: 'kind $i');
      expect(plan.pattern, g['pattern'], reason: 'pattern $i');
      expect(plan.words, g['words'], reason: 'words $i');
      final m = prepareUserRegexMatcher(regex[i]);
      expect(m == null ? null : [for (final t in texts) _matches(m.findMatches(t))], g['find'], reason: 'find $i');
      if (m == null) continue;
      // a user regex paints phrase matches only, whatever the caller asks, never across lines
      final bounds = List.filled(8, false);
      expect([for (final t in texts) _matches(m.findWordMatches(t, requireTokenBoundaries: bounds))], g['find'],
          reason: 'findWords $i');
      expect([for (final t in texts) _matches(m.findMatches(t, requireTokenBoundaries: bounds))], g['find'],
          reason: 'find with bounds $i');
      expect(m.allowsCrossLine(), isFalse, reason: 'crossLine $i');
    }
  });

  test('a nested quantifier in a user regex runs in linear time', () {
    final m = prepareUserRegexMatcher('/(\u05d0+)+\u05d1/')!;
    final line = '${'\u05d0' * 60}\u05d2 ${'\u05d0' * 3}\u05d1';
    final watch = Stopwatch()..start();
    final found = m.findMatches(line);
    expect(watch.elapsedMilliseconds, lessThan(2000));
    expect([for (final f in found) [f.start, f.end]], [[62, 66]]);
  });

  test('stamps equal the old engine', () {
    final input = _json('$shared/inputs.json')['fingerprints'] as Map<String, dynamic>;
    final golden = _json('$shared/golden.json')['fingerprints'] as Map<String, dynamic>;
    final content = (input['content'] as List).cast<String>();
    expect([for (final t in content) _hex(contentFingerprint(t))], golden['content']);
    expect([for (final b in input['contentBytes'] as List) _hex(contentFingerprintBytes((b as List).cast<int>()))],
        golden['contentBytes']);
    expect([
      for (final m in (input['metadata'] as List).cast<Map<String, dynamic>>())
        _hex(bookMetadataFingerprint(m['title'] as String, m['topics'] as String, (m['facets'] as List?)?.cast<String>()))
    ], golden['metadata']);
    expect([
      for (final m in (input['book'] as List).cast<Map<String, dynamic>>())
        _hex(bookFingerprint(
            m['text'] as String, m['title'] as String, m['topics'] as String, (m['facets'] as List?)?.cast<String>()))
    ], golden['book']);
  });

  test('library book textHash equals the old engine (rows, BOM, data URIs, notes)', () {
    final spec = _json('$shared/books.json');
    final golden = _json('$shared/books_golden.json');
    final tmp = Directory.systemTemp.createTempSync('se_otzaria_books_');
    try {
      final path = '${tmp.path}/seforim.db';
      final w = sqlite3.open(path);
      w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
          'orderIndex INTEGER)');
      w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER)');
      w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content TEXT)');
      w.execute('CREATE TABLE line_note (lineId INTEGER, noteIndex INTEGER, charPos INTEGER, hasMarker INTEGER, body TEXT)');
      var lineId = 0;
      final books = (spec['books'] as List).cast<Map<String, dynamic>>();
      for (final b in books) {
        w.execute('INSERT INTO book VALUES (?, 1, ?, ?)', [b['id'], b['title'], b['id']]);
        final ids = <int>[];
        final rows = b['rows'] as List;
        for (var i = 0; i < rows.length; i++) {
          ids.add(++lineId);
          final r = rows[i] as String?;
          if (r == null) {
            w.execute('INSERT INTO line VALUES (?, ?, ?, NULL)', [lineId, b['id'], i]);
          } else {
            w.execute('INSERT INTO line VALUES (?, ?, ?, CAST(? AS TEXT))',
                [lineId, b['id'], i, Uint8List.fromList(base64.decode(r))]);
          }
        }
        for (final n in (b['notes'] as List).cast<List>()) {
          w.execute('INSERT INTO line_note VALUES (?, ?, ?, ?, ?)', [ids[n[0] as int], n[1], n[2], n[3], n[4]]);
        }
      }
      w.close();
      final db = SeforimDb.open(path);
      try {
        String? fp(int id, [String? title]) {
          final v = db.bookContentFingerprint(id, dbTitle: title);
          return v == null ? null : _hex(v);
        }

        expect([for (final b in books) fp(b['id'] as int)], golden['books']);
        expect([for (final c in (spec['titleChecks'] as List).cast<List>()) fp(c[0] as int, c[1] as String)],
            golden['titleChecks']);
      } finally {
        db.close();
      }
    } finally {
      tmp.deleteSync(recursive: true);
    }
  });
}

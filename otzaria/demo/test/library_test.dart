// The host library (seforim_db.dart): index build from seforim.db with
// progress, the ready-made search (texts, snippets, highlights), counts,
// find in a book, line locations.
import 'dart:io';

import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:otzaria_search/otzaria_query.dart';
import 'package:otzaria_search/otzaria_search.dart';
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';
import 'support/recording_source.dart';
import 'support/search_rows.dart';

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
  late String dbPath, idx;
  final native = _nativePath();

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_library_');
    dbPath = '${tmp.path}/seforim.db';
    idx = '${tmp.path}/idx';
    final w = sqlite3.open(dbPath);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    // catalog order: book 2 then book 1
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 2, 100), (2, 1, 'two', 1, 200)");
    var id = 1;
    for (final b in [1, 2]) {
      for (var k = 0; k < 5; k++) {
        w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, ?)',
            [id++, b, k, 'w$k alpha beta gamma delta epsilon zeta eta theta alpha', 'ref $b:$k', k < 3 ? 10 + b : null]);
      }
    }
    w.close();
  });

  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  test('build with progress, then search, counts, find in book', () async {
    expect(SeforimLibrary.needsBuild(idx), isTrue);
    final progress = await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, nativePath: native).toList();
    expect(progress.last.stage, IndexBuildStage.done);
    expect(progress.last.done, 10);
    expect(progress.any((p) => p.stage == IndexBuildStage.indexing && p.total == 10), isTrue);
    expect(SeforimLibrary.needsBuild(idx), isFalse);

    // nothing changed: done at once (no update lock, no writer), no rebuild
    final again = await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, nativePath: native).toList();
    expect(again.single.stage, IndexBuildStage.done);
    expect(again.single.message, 'index is current');

    final lib = await openSeforimLibrary(idx, dbPath: dbPath, nativePath: native);
    try {
      final (w3, hits) = await searchRows(lib, SearchOptions(terms: ftsTerms('w3')));
      expect(hits.map((h) => h.lineId), [9, 4]); // catalog order: book 2 first
      expect((w3.complete, w3.hitCount, w3.length), (true, 2, 2));
      final h = hits.first;
      expect(h.bookTitle, 'two');
      expect(h.lineIndex, 3);
      expect(h.reference, 'ref 2:3');
      expect(h.text, startsWith('w3 alpha'));
      expect(h.highlights, [(0, 2)]);

      // rows further down + counts from the same search
      final more = await lib.search(SearchOptions(terms: ftsTerms('alpha'))).last;
      expect((await lib.rows(more, 3, 4)).map((h) => h.hitIndex), [3, 4, 5, 6]);
      expect(more.counts!.total, 10);
      expect(more.counts!.byBook, {1: 5, 2: 5});

      // matched terms for highlighting; all-matches marks every occurrence
      final (all, first) =
          await searchRows(lib, SearchOptions(terms: ftsTerms('alpha')), maxRows: 1, matchMode: SnippetMatchMode.allMatches);
      expect(all.terms, contains('alpha'));
      expect(first.single.highlights.length, 2);

      // grouping by section: book 2 lines 0-2 (section 12) are one group
      final (g, reps) = await searchRows(lib, SearchOptions(terms: ftsTerms('alpha')), grouping: Grouping.sameSection);
      expect(g.groupCount, 6); // 2 sections + 4 lines without one
      expect(reps.first.groupSize, 3);
      expect(reps.first.siblings.map((x) => x.lineIndex), [1, 2]);
      expect(g.counts!.total, 10);

      // a line regex (Otzaria's line kind): only the lines the texts pass,
      // rows are passing hits, exact counts from the texts
      final (rx, rxRows) = await searchRows(lib, SearchOptions(lineRegex: r'/^w[12] /'));
      expect(rxRows.map((h) => h.lineId), [7, 8, 2, 3]);
      expect(rx.counts!.total, 4);
      expect(rx.counts!.byBook, {1: 2, 2: 2});
      expect((await lib.rows(rx, 1, 2)).map((h) => h.lineId), [8, 2]);
      expect((await lib.counts(SearchOptions(lineRegex: r'/^w3 alpha/'))).total, 2);

      final c = await lib.counts(SearchOptions(terms: ftsTerms('alpha')));
      expect(c.exact, isTrue);
      expect(c.total, 10);
      expect(c.byBook, {1: 5, 2: 5});

      final found = await lib.findInBook(1, ['alpha']);
      expect(found.map((m) => m.lineIndex), [0, 1, 2, 3, 4]);
      expect(found.first.matches.length, 2);

      expect(lib.source.lineLocations([7]), {7: (bookId: 2, lineIndex: 1)});

      // user documents (issue #44): a text file and a PDF's pages, searched
      // with the library, texts and pages from the user index
      await lib.openUserIndex('${tmp.path}/user', create: true);
      final txt = UserDocuments.fromText('c:/notes.txt', 'first line\nomega alpha here\n<h2>head</h2>\nlast');
      final pdf = UserDocuments.fromPdfPages('c:/a.pdf', 's1',
          const [PdfPageText(0, 'cover page'), PdfPageText(4, 'x\nomega on page five')]);
      await lib.updateUserDocuments(put: [txt, pdf]);
      final docs = await lib.documents();
      expect(docs.map((d) => d.key), containsAll(['c:/notes.txt', 'c:/a.pdf']));
      final (_, u) = await searchRows(lib, SearchOptions(terms: ftsTerms('omega')));
      expect(u.length, 2);
      expect(u.every((h) => h.userSource != null), isTrue);
      final onPdf = u.firstWhere((h) => h.userSource!.key == 'c:/a.pdf');
      expect(onPdf.userSource!.locator, 4);
      expect(onPdf.text, 'omega on page five');
      expect(onPdf.bookTitle, 'c:/a.pdf');
      expect(onPdf.highlights, [(0, 5)]);
      final onTxt = u.firstWhere((h) => h.userSource!.key == 'c:/notes.txt');
      expect(onTxt.lineIndex, 1);
      expect(onTxt.before, 'first line'); // short row: same-document context
      // 7.6.2's reference of a text book's line: the heading trail; none for a
      // PDF page (the host's) or a text line before any heading
      final trail = UserDocuments.fromText('c:/trail.txt',
          '<h1>Book</h1>\nintro\n<h2>Chapter A</h2>\nkappa one\n<h2>Chapter  B</h2>\nkappa two\n<h3>Sub</h3>\nkappa three');
      final early = UserDocuments.fromText('c:/early.txt', 'kappa first\n<h1>Later</h1>');
      await lib.updateUserDocuments(put: [trail, early]);
      final (_, kappa) =
          await searchRows(lib, SearchOptions(terms: ftsTerms('kappa'))..hitReference = HitReference.tocPath);
      expect({for (final h in kappa) h.text: h.reference}, {
        'kappa one': 'Book, Chapter A',
        'kappa two': 'Book, Chapter B',
        'kappa three': 'Book, Chapter B, Sub',
        'kappa first': '',
      });
      final (_, byPath) =
          await searchRows(lib, SearchOptions(terms: ftsTerms('omega'))..hitReference = HitReference.tocPath);
      final pdfRef = byPath.firstWhere((h) => h.userSource!.key == 'c:/a.pdf');
      expect(pdfRef.reference, '');
      // the host's reference of a PDF page (7.6.2's app built it), kept for its lines
      await lib.updateUserDocuments(put: [
        UserDocuments.fromPdfPages('c:/r.pdf', 's1', const [
          PdfPageText(0, 'sigma cover', reference: 'Doc, עמוד 1'),
          PdfPageText(1, 'x\nsigma here', reference: 'Doc, Part, עמוד 2'),
        ])
      ]);
      final (_, sigma) =
          await searchRows(lib, SearchOptions(terms: ftsTerms('sigma'))..hitReference = HitReference.tocPath);
      expect({for (final h in sigma) h.text: h.reference}, {'sigma cover': 'Doc, עמוד 1', 'sigma here': 'Doc, Part, עמוד 2'});
      expect(sigma.firstWhere((h) => h.text == 'sigma here').userSource!.reference, 'Doc, Part, עמוד 2');
      expect(headingTrailReference(['<h2>a</h2>', '<h3>b</h3>', '<h2>c</h2>', 'x', '<h3> d </h3>']), 'c, x, d');
      // identical text (Otzaria 7.6.2's line hash): the same line in other
      // documents merges, points / punctuation / tags aside; a short line or a
      // different one stays alone; the rows are groups
      await lib.updateUserDocuments(put: [
        UserDocuments.fromText('c:/id1.txt', 'tau amar rabbi yochanan\nאמר רבי יוחנן משום רבי שמעון tau\ntau short'),
        UserDocuments.fromText('c:/id2.txt', '<b>אָמַר</b> רַבִּי יוֹחָנָן, מִשּׁוּם רבי שמעון: tau\ntau short'),
        UserDocuments.fromText('c:/id3.txt', 'אמר רבי יוחנן משום רבי שמעון בן tau'),
      ]);
      final (idList, idGroups) = await searchRows(
          lib, SearchOptions(terms: ftsTerms('tau'), sources: SearchSources.peers),
          grouping: Grouping.identicalText);
      expect(idList.groupCount, 5); // the merged pair, id3's line, two short lines, id1's first line
      final merged = idGroups.firstWhere((h) => h.groupSize == 2);
      expect({merged.userSource!.key, merged.siblings.single.userSource!.key}, {'c:/id1.txt', 'c:/id2.txt'});
      expect(idGroups.where((h) => h.text == 'tau short').length, 2); // too short for a hash: never merged
      expect(idList.counts!.total, 6);
      expect((await lib.rows(idList, 1, 1)).single.lineId, idGroups[1].lineId);
      final (_, libOnly) = await searchRows(lib, SearchOptions(terms: ftsTerms('omega'), sources: SearchSources.own));
      expect(libOnly, isEmpty);
      await lib.updateUserDocuments(delete: ['c:/notes.txt'], threads: 1, lowPriority: true); // economy mode
      final (_, left) = await searchRows(lib, SearchOptions(terms: ftsTerms('omega')));
      expect(left.single.userSource!.key, 'c:/a.pdf');
      final mixed = await lib.counts(SearchOptions(terms: ftsTerms('alpha')));
      expect(mixed.total, 10); // the deleted document is gone
    } finally {
      await lib.close();
    }
  });

  // A line regex: the texts decide the candidates. The hit count is passing
  // hits, not candidates; only the rows shown get their references and places.
  test('line regex rows: the lines shown only, hit count', () async {
    final rec = RecordingSource(SeforimDb.open(dbPath));
    final lib = await SeforimLibrary.open(idx, source: rec, opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
    try {
      final list = await lib.search(SearchOptions(lineRegex: r'/^w[12] /')).last;
      expect((list.length, list.hitCount), (4, 4), reason: 'passing hits, not the candidates');
      expect([rec.refs, rec.locations], [isEmpty, isEmpty]);
      rec.texts.clear();
      expect((await lib.rows(list, 2, 1)).single.lineId, 2);
      expect([rec.texts, rec.refs, rec.locations], [{2}, {2}, {2}]);
    } finally {
      await lib.close();
    }
  });

  // Straight from seforim.db (no wrapping source) a line regex is counted
  // from each line's bytes: the same hits, texts and counts as through a
  // source that hands texts.
  test('line regex: counted from bytes, the same rows as from texts', () async {
    Future<List<Object>> run(SeforimLibrary lib, String q) async {
      final (list, rows) = await searchRows(lib, SearchOptions(lineRegex: q), window: 3);
      return [list.hitCount, for (final h in rows) (h.lineId, h.text)];
    }

    final bytes = await openSeforimLibrary(idx, dbPath: dbPath, nativePath: native);
    final texts = await SeforimLibrary.open(idx, source: RecordingSource(SeforimDb.open(dbPath)), opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
    try {
      for (final q in [r'/^w[12] /', r'/alpha$/', r'/w\d alpha\s+\S+\s+gamma/', r'/^w9 /']) {
        expect(await run(bytes, q), await run(texts, q), reason: q);
      }
    } finally {
      await bytes.close();
      await texts.close();
    }
  });

  // One batch of library lines, footnotes, an unreadable row, an empty line and
  // user documents: each line is read on its own path, the rows and totals are
  // the ones read from texts.
  test('line regex: library, footnote and user lines in one batch, the same as from texts', () async {
    final db = '${tmp.path}/mixed.db', dir = '${tmp.path}/mixed-idx';
    final w = sqlite3.open(db);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
        'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 1), (2, 1, 'two', 2, 2)");
    // Hebrew words (the offsets are not the bytes') beside the plain ones
    const he = '\u05E9\u05DE\u05E2';
    for (var k = 0; k < 60; k++) {
      final text = k == 7 ? '' : (k % 3 == 0 ? 'x w1 alpha $he' : 'w1 alpha $he $k');
      w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, NULL)', [k + 1, k < 40 ? 1 : 2, k < 40 ? k : k - 40, text, 'ref $k']);
      if (k % 4 == 0) {
        w.execute('INSERT INTO line_note VALUES (?, 0, 1, 1, ?)', [k + 1, k % 8 == 0 ? 'w1 alpha note $he $k' : 'x w1 alpha note']);
      }
    }
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    // a row changed under the index: still a candidate, its text unreadable
    final bad = sqlite3.open(db);
    bad.execute("UPDATE line SET content = x'7731' WHERE id = 5");
    bad.close();

    final bytes = await openSeforimLibrary(dir, dbPath: db, nativePath: native);
    final texts = await SeforimLibrary.open(dir, source: RecordingSource(SeforimDb.open(db)), opener: SeforimDb.opener(db), closeSource: true, nativePath: native);
    try {
      for (final (lib, name) in [(bytes, 'a'), (texts, 'b')]) {
        await lib.openUserIndex('${tmp.path}/mixed-user-$name', create: true);
        await lib.updateUserDocuments(put: [
          UserDocuments.fromText('c:/u.txt', 'w1 alpha user $he\nx w1 alpha\nw1 alpha last'),
        ]);
      }
      Future<List<Object?>> run(SeforimLibrary lib, SearchOptions o) async {
        final (list, rows) = await searchRows(lib, o, window: 7);
        return [
          for (final h in rows)
            (h.lineId, h.bookId, h.text, h.reference, h.before, h.after, h.userSource?.key, '${h.highlights}'),
          list.hitCount,
          list.counts!.total,
          list.truncated,
        ];
      }

      for (final q in ['/^w1 alpha/', '/w1 .* $he/', '/^w1 alpha .*$he/', '/^w9 /']) {
        for (final maxHits in [null, 10, 40]) {
          final o = SearchOptions(lineRegex: q, maxHits: maxHits);
          expect(await run(bytes, o), await run(texts, o), reason: '$q, max $maxHits');
        }
      }
      final (_, all) = await searchRows(bytes, SearchOptions(lineRegex: '/^w1 alpha/'));
      expect(all.where((h) => isVirtualId(h.lineId)), isNotEmpty);
      expect(all.where((h) => h.userSource != null).length, 2);
      expect(all.where((h) => h.userSource == null && !isVirtualId(h.lineId)), isNotEmpty);
    } finally {
      await bytes.close();
      await texts.close();
    }
  });

  // maxHits (Otzaria's profile sends its 100,000 for a line regex): at most that
  // many matching lines; the counts stop there and the last list says truncated.
  // Without it, every matching line.
  test('line regex: at most maxHits matching lines, the list truncated', () async {
    final db = '${tmp.path}/many.db', dir = '${tmp.path}/many-idx';
    final w = sqlite3.open(db);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 1)");
    w.execute('BEGIN');
    final insert = w.prepare('INSERT INTO line VALUES (?, 1, ?, ?, NULL, NULL)');
    for (var k = 0; k < 1010; k++) {
      insert.execute([k + 1, k, 'w1 alpha']);
    }
    insert.close();
    w.execute('COMMIT');
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    final lib = await openSeforimLibrary(dir, dbPath: db, nativePath: native);
    try {
      SearchOptions capped() => SearchOptions(lineRegex: r'/^w1 alpha$/', maxHits: 1000);
      final (list, rows) = await searchRows(lib, capped());
      expect(list.counts!.total, 1000);
      expect((rows.length, list.hitCount, list.complete, list.truncated), (1000, 1000, true, true));
      // maxRows cuts the rows, not the totals
      final cut = await lib.search(capped(), maxRows: 50).last;
      expect((cut.length, cut.counts!.total), (50, 1000));
      // no maxHits: every line
      final every = await lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/')).last;
      expect((every.hitCount, every.truncated), (1010, false));
      // the Otzaria profile's line regex sends its cap
      expect(userRegexOptions(r'/^w1 alpha$/').maxHits, otzariaMaxLineHits);
      expect(isRegexSearch(userRegexOptions(r'/^w1 alpha$/')), isFalse);
      expect(isRegexSearch(userRegexOptions(r'/w1/')), isTrue);
    } finally {
      await lib.close();
    }
  }, timeout: const Timeout(Duration(minutes: 3)));

  // Grouped, the same maxHits: the lines counted as they are kept, so the
  // one section holds 1,000 lines beside the total 1,000 (not every passing
  // line).
  test('line regex grouped: at most maxHits matching lines', () async {
    final db = '${tmp.path}/many-grouped.db', dir = '${tmp.path}/many-grouped-idx';
    final w = sqlite3.open(db);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 1)");
    w.execute('BEGIN');
    final insert = w.prepare('INSERT INTO line VALUES (?, 1, ?, ?, NULL, 1)');
    for (var k = 0; k < 1050; k++) {
      insert.execute([k + 1, k, 'w1 alpha']);
    }
    insert.close();
    w.execute('COMMIT');
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    final rec = RecordingSource(SeforimDb.open(db));
    final lib = await SeforimLibrary.open(dir, source: rec, opener: SeforimDb.opener(db), closeSource: true, nativePath: native);
    try {
      final (list, groups) = await searchRows(lib, SearchOptions(lineRegex: r'/^w1 alpha$/', maxHits: 1000),
          grouping: Grouping.sameSection);
      expect(groups.length, 1);
      expect(groups.single.groupSize, 1000);
      expect(groups.single.siblings.length, mergedSiblingsCap);
      expect((list.counts!.total, list.groupCount, list.truncated, list.complete), (1000, 1, true, true));
      expect(rec.largestRead, lessThanOrEqualTo(4096), reason: 'the candidates are read in chunks');
    } finally {
      await lib.close();
    }
  }, timeout: const Timeout(Duration(minutes: 3)));
}

// The host library (seforim_db.dart): index build from seforim.db with
// progress, the ready-made search (texts, snippets, highlights), counts,
// find in a book, line locations.
import 'dart:async';
import 'dart:io';

import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:otzaria_search/otzaria_query.dart';
import 'package:otzaria_search/otzaria_search.dart';
import 'package:sqlite3/sqlite3.dart';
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

/// A data source that records which lines the search read.
class _Recording implements SeforimDataSource {
  _Recording(this.inner);
  final SeforimDataSource inner;
  final texts = <int>{}, refs = <int>{}, locations = <int>{};
  var textReads = 0, largestRead = 0;
  @override
  FutureOr<Map<int, String>> lineTexts(Iterable<int> ids) {
    textReads++;
    if (ids.length > largestRead) largestRead = ids.length;
    texts.addAll(ids);
    return inner.lineTexts(ids);
  }

  @override
  FutureOr<Map<int, SnippetText>> snippetTexts(Iterable<int> lineIds, Iterable<int> shortLineIds) =>
      inner.snippetTexts(lineIds, shortLineIds);
  @override
  FutureOr<Map<int, LineLocation>> lineLocations(Iterable<int> ids) {
    locations.addAll(ids);
    return inner.lineLocations(ids);
  }

  @override
  FutureOr<Map<int, String>> heRefs(Iterable<int> ids) {
    refs.addAll(ids);
    return inner.heRefs(ids);
  }

  @override
  FutureOr<Map<int, String>> bookTitles() => inner.bookTitles();
  @override
  FutureOr<Map<int, int>> sectionsOf(Iterable<int> ids) => inner.sectionsOf(ids);
  @override
  List<int> catalogBookOrder() => inner.catalogBookOrder();
  @override
  int bookLineCount(int bookId) => inner.bookLineCount(bookId);
  @override
  Map<int, int> bookLineCounts() => inner.bookLineCounts();
  @override
  Iterable<DbLine> bookLines(int bookId) => inner.bookLines(bookId);
  @override
  bool get hasNotes => inner.hasNotes;
  @override
  void checkNoteIds() => inner.checkNoteIds();
  @override
  String fingerprint() => inner.fingerprint();
  @override
  Map<int, int>? bookContentHashes() => inner.bookContentHashes();
  @override
  void close() => inner.close();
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
      final pages = await lib.search(SearchOptions(terms: ftsTerms('w3')), pageSize: 1).toList();
      final hits = [for (final p in pages) ...p.results];
      expect(hits.map((h) => h.lineId), [9, 4]); // catalog order: book 2 first
      expect(pages.last.complete, isTrue);
      expect(pages.last.hitCount, 2);
      final h = hits.first;
      expect(h.bookTitle, 'two');
      expect(h.lineIndex, 3);
      expect(h.reference, 'ref 2:3');
      expect(h.text, startsWith('w3 alpha'));
      expect(h.highlights, [(0, 2)]);

      // load more + limit + counts from the same search
      final more = await lib.search(SearchOptions(terms: ftsTerms('alpha')), pageSize: 2, offset: 3, limit: 4, withCounts: true).toList();
      expect([for (final p in more) ...p.results].map((h) => h.position), [3, 4, 5, 6]);
      expect(more.last.complete, isTrue);
      expect(more.last.counts!.total, 10);
      expect(more.last.counts!.byBook, {1: 5, 2: 5});

      // matched terms for highlighting; all-matches marks every occurrence
      final all = await lib.search(SearchOptions(terms: ftsTerms('alpha')), limit: 1, matchMode: SnippetMatchMode.allMatches).toList();
      expect(all.expand((p) => p.terms), contains('alpha'));
      expect(all.first.results.first.highlights.length, 2);

      // grouping by section: book 2 lines 0-2 (section 12) are one group
      final g = await lib.search(SearchOptions(terms: ftsTerms('alpha')), grouping: Grouping.sameSection, withCounts: true).toList();
      final reps = [for (final p in g) ...p.results];
      expect(g.last.groupCount, 6); // 2 sections + 4 lines without one
      expect(reps.first.groupSize, 3);
      expect(reps.first.siblings.map((x) => x.lineIndex), [1, 2]);
      expect(g.last.counts!.total, 10);

      // a line regex (Otzaria's line kind): only the lines the texts pass,
      // offset counts passing hits, exact counts from the texts
      final rx = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), pageSize: 1, withCounts: true).toList();
      expect([for (final p in rx) ...p.results].map((h) => h.lineId), [7, 8, 2, 3]);
      expect(rx.last.counts!.total, 4);
      expect(rx.last.counts!.byBook, {1: 2, 2: 2});
      final rxMore = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), offset: 1, limit: 2).toList();
      expect([for (final p in rxMore) ...p.results].map((h) => h.lineId), [8, 2]);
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
      final u = [for (final p in await lib.search(SearchOptions(terms: ftsTerms('omega'))).toList()) ...p.results];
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
      final kappa = [
        for (final p in await lib.search(SearchOptions(terms: ftsTerms('kappa'))..hitReference = HitReference.tocPath).toList())
          ...p.results
      ];
      expect({for (final h in kappa) h.text: h.reference}, {
        'kappa one': 'Book, Chapter A',
        'kappa two': 'Book, Chapter B',
        'kappa three': 'Book, Chapter B, Sub',
        'kappa first': '',
      });
      final pdfRef = [
        for (final p in await lib.search(SearchOptions(terms: ftsTerms('omega'))..hitReference = HitReference.tocPath).toList())
          ...p.results
      ].firstWhere((h) => h.userSource!.key == 'c:/a.pdf');
      expect(pdfRef.reference, '');
      // the host's reference of a PDF page (7.6.2's app built it), kept for its lines
      await lib.updateUserDocuments(put: [
        UserDocuments.fromPdfPages('c:/r.pdf', 's1', const [
          PdfPageText(0, 'sigma cover', reference: 'Doc, עמוד 1'),
          PdfPageText(1, 'x\nsigma here', reference: 'Doc, Part, עמוד 2'),
        ])
      ]);
      final sigma = [
        for (final p in await lib.search(SearchOptions(terms: ftsTerms('sigma'))..hitReference = HitReference.tocPath).toList())
          ...p.results
      ];
      expect({for (final h in sigma) h.text: h.reference}, {'sigma cover': 'Doc, עמוד 1', 'sigma here': 'Doc, Part, עמוד 2'});
      expect(sigma.firstWhere((h) => h.text == 'sigma here').userSource!.reference, 'Doc, Part, עמוד 2');
      expect(headingTrailReference(['<h2>a</h2>', '<h3>b</h3>', '<h2>c</h2>', 'x', '<h3> d </h3>']), 'c, x, d');
      // identical text (Otzaria 7.6.2's line hash): the same line in other
      // documents merges, points / punctuation / tags aside; a short line or a
      // different one stays alone; pages and the offset count groups
      await lib.updateUserDocuments(put: [
        UserDocuments.fromText('c:/id1.txt', 'tau amar rabbi yochanan\nאמר רבי יוחנן משום רבי שמעון tau\ntau short'),
        UserDocuments.fromText('c:/id2.txt', '<b>אָמַר</b> רַבִּי יוֹחָנָן, מִשּׁוּם רבי שמעון: tau\ntau short'),
        UserDocuments.fromText('c:/id3.txt', 'אמר רבי יוחנן משום רבי שמעון בן tau'),
      ]);
      Future<List<ResultPage>> tau({int offset = 0, int pageSize = 50}) => lib
          .search(SearchOptions(terms: ftsTerms('tau'), sources: SearchSources.peers),
              grouping: Grouping.identicalText, offset: offset, pageSize: pageSize, withCounts: true)
          .toList();
      final idPages = await tau();
      final idGroups = [for (final p in idPages) ...p.results];
      expect(idPages.last.groupCount, 5); // the merged pair, id3's line, two short lines, id1's first line
      final merged = idGroups.firstWhere((h) => h.groupSize == 2);
      expect({merged.userSource!.key, merged.siblings.single.userSource!.key}, {'c:/id1.txt', 'c:/id2.txt'});
      expect(idGroups.where((h) => h.text == 'tau short').length, 2); // too short for a hash: never merged
      expect(idPages.last.counts!.total, 6);
      final paged = await tau(offset: 1, pageSize: 1);
      expect([for (final p in paged) ...p.results].map((h) => h.lineId), idGroups.skip(1).map((h) => h.lineId));
      expect(paged.last.groupCount, 5);
      final libOnly = [for (final p in await lib.search(SearchOptions(terms: ftsTerms('omega'), sources: SearchSources.own)).toList()) ...p.results];
      expect(libOnly, isEmpty);
      await lib.updateUserDocuments(delete: ['c:/notes.txt'], threads: 1, lowPriority: true); // economy mode
      final left = [for (final p in await lib.search(SearchOptions(terms: ftsTerms('omega'))).toList()) ...p.results];
      expect(left.single.userSource!.key, 'c:/a.pdf');
      final mixed = await lib.counts(SearchOptions(terms: ftsTerms('alpha')));
      expect(mixed.total, 10); // the deleted document is gone
    } finally {
      await lib.close();
    }
  });

  // A line regex: the texts decide the candidates. Only passing lines get
  // their references and places; the page's hit count is passing hits, not
  // candidates; a limit reads no candidate past what it needs.
  test('line regex pages: passing lines only, hit count, limit', () async {
    final rec = _Recording(SeforimDb.open(dbPath));
    final lib = await SeforimLibrary.open(idx, source: rec, closeSource: true, nativePath: native);
    try {
      final pages = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), pageSize: 50).toList();
      expect([for (final p in pages) ...p.results].map((h) => h.lineId), [7, 8, 2, 3]);
      expect(pages.last.hitCount, 4, reason: 'passing hits, not the candidates');
      expect(rec.refs, {7, 8, 2, 3});
      expect(rec.locations, {7, 8, 2, 3});
      rec.texts.clear();
      final one = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), pageSize: 50, limit: 1).toList();
      expect([for (final p in one) ...p.results].map((h) => h.lineId), [7]);
      // catalog order: book 2 (lines 6..10) first; the word positions leave
      // out the lines whose first word is not w1 / w2 (line 6), line 7 passes
      expect(rec.texts, {7});
      // an offset is read with the page: never past the hit wanted, in fewer
      // reads than one candidate at a time
      rec.texts.clear();
      rec.textReads = 0;
      final third = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), pageSize: 50, offset: 2, limit: 1).toList();
      expect([for (final p in third) ...p.results].map((h) => h.lineId), [2]);
      expect(rec.texts, {7, 8, 2});
      expect(rec.textReads, lessThan(7));
    } finally {
      await lib.close();
    }
  });

  // Straight from seforim.db (no wrapping source) a line regex is counted
  // from each line's bytes: the same hits, texts and counts as through a
  // source that hands texts.
  test('line regex: counted from bytes, the same pages as from texts', () async {
    Future<List<(int, String, int)>> run(SeforimLibrary lib, String q, {int offset = 0, int limit = 0}) async {
      final pages = await lib.search(SearchOptions(lineRegex: q), pageSize: 3, offset: offset, limit: limit).toList();
      return [
        for (final p in pages)
          for (final h in p.results) (h.lineId, h.text, p.hitCount)
      ];
    }

    final bytes = await openSeforimLibrary(idx, dbPath: dbPath, nativePath: native);
    final texts = await SeforimLibrary.open(idx, source: _Recording(SeforimDb.open(dbPath)), closeSource: true, nativePath: native);
    try {
      for (final q in [r'/^w[12] /', r'/alpha$/', r'/w\d alpha\s+\S+\s+gamma/', r'/^w9 /']) {
        expect(await run(bytes, q), await run(texts, q), reason: q);
        expect(await run(bytes, q, offset: 1, limit: 2), await run(texts, q, offset: 1, limit: 2), reason: q);
      }
    } finally {
      await bytes.close();
      await texts.close();
    }
  });

  // One batch of library lines, footnotes, an unreadable row, an empty line and
  // user documents: each line is read on its own path, the pages and totals are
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
    final texts = await SeforimLibrary.open(dir, source: _Recording(SeforimDb.open(db)), closeSource: true, nativePath: native);
    try {
      for (final (lib, name) in [(bytes, 'a'), (texts, 'b')]) {
        await lib.openUserIndex('${tmp.path}/mixed-user-$name', create: true);
        await lib.updateUserDocuments(put: [
          UserDocuments.fromText('c:/u.txt', 'w1 alpha user $he\nx w1 alpha\nw1 alpha last'),
        ]);
      }
      Future<List<Object?>> run(SeforimLibrary lib, SearchOptions o, int pageSize, int offset, int limit) async {
        final pages =
            await lib.search(o, pageSize: pageSize, offset: offset, limit: limit, withCounts: true).toList();
        return [
          for (final p in pages)
            for (final h in p.results)
              (h.lineId, h.bookId, h.text, h.reference, h.before, h.after, h.userSource?.key, '${h.highlights}', p.hitCount),
          pages.last.counts?.total,
          pages.last.truncated,
        ];
      }

      for (final q in ['/^w1 alpha/', '/w1 .* $he/', '/^w1 alpha .*$he/', '/^w9 /']) {
        for (final maxHits in [null, 10, 40]) {
          final o = SearchOptions(lineRegex: q, maxHits: maxHits);
          for (final (size, offset, limit) in [(50, 0, 0), (3, 0, 0), (7, 5, 20), (200, 0, 0)]) {
            expect(await run(bytes, o, size, offset, limit), await run(texts, o, size, offset, limit),
                reason: '$q, page $size, offset $offset, limit $limit, max $maxHits');
          }
        }
      }
      final all = [
        for (final p in await bytes.search(SearchOptions(lineRegex: '/^w1 alpha/'), pageSize: 200).toList()) ...p.results
      ];
      expect(all.where((h) => isVirtualId(h.lineId)), isNotEmpty);
      expect(all.where((h) => h.userSource != null).length, 2);
      expect(all.where((h) => h.userSource == null && !isVirtualId(h.lineId)), isNotEmpty);
    } finally {
      await bytes.close();
      await texts.close();
    }
  });

  // A line regex's reads follow the pass rate: 45 of the first 50
  // candidates pass, so the page's last 5 need a few more candidates, not
  // the next doubled chunk of 100 (each text read past the page is wasted).
  test('line regex: the reads follow the pass rate', () async {
    final db = '${tmp.path}/rate.db', dir = '${tmp.path}/rate-idx';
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
    for (var k = 0; k < 1000; k++) {
      insert.execute([k + 1, k, k >= 45 && k < 50 ? 'x w1 alpha' : 'w1 alpha']);
    }
    insert.close();
    w.execute('COMMIT');
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    final rec = _Recording(SeforimDb.open(db));
    final lib = await SeforimLibrary.open(dir, source: rec, closeSource: true, nativePath: native);
    try {
      final first = await lib.search(SearchOptions(lineRegex: r'/^w1 alpha/'), pageSize: 50).first;
      final read = rec.texts.length;
      expect(first.results.length, 50);
      expect(read, lessThan(100), reason: 'texts read for the first page');
    } finally {
      await lib.close();
    }
  });

  // A large offset is read over rounds of at most 4096 texts (the search
  // can be cancelled between them), never in one read of the whole offset.
  test('line regex: a large offset is read in bounded rounds', () async {
    final db = '${tmp.path}/offset.db', dir = '${tmp.path}/offset-idx';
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
    for (var k = 0; k < 10000; k++) {
      insert.execute([k + 1, k, 'w1 alpha']);
    }
    insert.close();
    w.execute('COMMIT');
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    final rec = _Recording(SeforimDb.open(db));
    final lib = await SeforimLibrary.open(dir, source: rec, closeSource: true, nativePath: native);
    try {
      final pages =
          await lib.search(SearchOptions(lineRegex: r'/^w1 alpha/'), pageSize: 50, offset: 9000, limit: 10).toList();
      expect([for (final p in pages) ...p.results].map((h) => h.lineId), [for (var i = 9001; i <= 9010; i++) i]);
      expect(rec.largestRead, lessThanOrEqualTo(4096));
      expect(rec.texts.length, 9010, reason: 'never past the hits wanted');
    } finally {
      await lib.close();
    }
  });

  // maxHits (Otzaria's profile sends its 100,000 for a line regex): at most that
  // many matching lines; the counts stop there and the last page says truncated.
  // Without it, every matching line.
  test('line regex: at most maxHits matching lines, the last page truncated', () async {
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
      final pages = await lib.search(capped(), pageSize: 50, limit: 50, withCounts: true).toList();
      expect(pages.last.counts!.total, 1000);
      expect(pages.last.truncated, isTrue);
      expect(pages.first.results.length, 50);
      // paging every result (no counts asked): the same cap, the hits shown
      final all = await lib.search(capped(), pageSize: 4096).toList();
      expect(all.fold<int>(0, (n, p) => n + p.results.length), 1000);
      expect((all.last.hitCount, all.last.complete, all.last.truncated), (1000, true, true));
      // no maxHits: every line
      final every = await lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/'), pageSize: 4096).toList();
      expect((every.last.hitCount, every.last.truncated), (1010, false));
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
    final rec = _Recording(SeforimDb.open(db));
    final lib = await SeforimLibrary.open(dir, source: rec, closeSource: true, nativePath: native);
    try {
      final pages = await lib
          .search(SearchOptions(lineRegex: r'/^w1 alpha$/', maxHits: 1000), grouping: Grouping.sameSection, withCounts: true)
          .toList();
      final groups = [for (final p in pages) ...p.results];
      expect(groups.length, 1);
      expect(groups.single.groupSize, 1000);
      expect(groups.single.siblings.length, mergedSiblingsCap);
      expect((pages.last.counts!.total, pages.last.groupCount, pages.last.truncated, pages.last.complete),
          (1000, 1, true, true));
      expect(rec.largestRead, lessThanOrEqualTo(4096), reason: 'the candidates are read in chunks');
    } finally {
      await lib.close();
    }
  }, timeout: const Timeout(Duration(minutes: 3)));

  // Grouped line regex: a paused listener pauses the paging, and a cancel
  // ends the stream with SearchCancelledException, as ungrouped.
  test('line regex grouped: paused between pages, a cancel ends it with an error', () async {
    final db = '${tmp.path}/grouped-cancel.db', dir = '${tmp.path}/grouped-cancel-idx';
    final w = sqlite3.open(db);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    for (var b = 1; b <= 30; b++) {
      w.execute("INSERT INTO book VALUES ($b, 1, 'b$b', $b, $b)");
      w.execute("INSERT INTO line VALUES ($b, $b, 0, 'w1 alpha', NULL, NULL)");
    }
    w.close();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), dir, nativePath: native).toList();
    final rec = _Recording(SeforimDb.open(db));
    final lib = await SeforimLibrary.open(dir, source: rec, closeSource: true, nativePath: native);
    try {
      final token = SearchCancelToken();
      final pages = StreamIterator(lib.search(SearchOptions(lineRegex: r'/^w1 alpha/'),
          grouping: Grouping.sameSection, pageSize: 1, cancel: token));
      expect(await pages.moveNext(), isTrue);
      expect(pages.current.results.single.lineId, 1);
      // paused: at most the page already on its way, the rest wait (else
      // they would be queued before the cancel and the stream would end
      // without the error)
      await Future<void>.delayed(const Duration(milliseconds: 200));
      token.cancel();
      var more = 0;
      Object? error;
      try {
        while (await pages.moveNext()) {
          more++;
        }
      } catch (e) {
        error = e;
      }
      expect(more, lessThanOrEqualTo(1));
      expect(error, isA<SearchCancelledException>());
      await pages.cancel();
    } finally {
      await lib.close();
    }
  });

  // The host takes the first page and closes the library at once (the
  // search still reading its next chunk): no error escapes.
  test('closing the library while a search reads past its first page', () async {
    for (var round = 0; round < 20; round++) {
      final lib = await openSeforimLibrary(idx, dbPath: dbPath, nativePath: native);
      final first = await lib.search(SearchOptions(lineRegex: r'/^w[12] /'), pageSize: 1).first;
      expect(first.results, isNotEmpty);
      await lib.close();
    }
    await Future<void>.delayed(const Duration(milliseconds: 200));
  });
}

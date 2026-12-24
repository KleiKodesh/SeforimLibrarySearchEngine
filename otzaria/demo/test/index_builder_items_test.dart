// The library build and update for a host (issue #53 items): the host's book
// order, a resumed build, a bad row skipped, the database stamped as of the
// build's start, a damaged index rebuilt, a current index not held up by
// another program's update lock, user paths with their POSIX root, TOC-path
// references and in-book line ranges.
import 'dart:convert';
import 'dart:io';

import 'package:otzaria_search/otzaria_query.dart';
import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';

String? _nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null && env.isNotEmpty) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/${SeforimNative.defaultFileName}');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

/// Books 1..3 (catalog order 2, 1, 3), 4 lines each: `alpha bN kK`, with a
/// TOC: book 1's lines 0-1 under "one, first", lines 2-3 under "one, second".
void _createDb(String path) {
  final w = sqlite3.open(path);
  w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
      'orderIndex INTEGER)');
  w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
      'contentHash INTEGER)');
  w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
      'heRef TEXT, tocEntryId INTEGER)');
  w.execute('CREATE TABLE tocText (id INTEGER PRIMARY KEY, text TEXT NOT NULL UNIQUE)');
  w.execute('CREATE TABLE tocEntry (id INTEGER PRIMARY KEY, bookId INTEGER NOT NULL, parentId INTEGER, '
      'textId INTEGER, level INTEGER, lineId INTEGER)');
  w.execute('CREATE TABLE line_toc (lineId INTEGER PRIMARY KEY, tocEntryId INTEGER)');
  w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
  w.execute("INSERT INTO book VALUES (1, 1, 'one', 2, 100), (2, 1, 'two', 1, 200), (3, 1, 'three', 3, 300)");
  var id = 1;
  for (final b in [1, 2, 3]) {
    for (var k = 0; k < 4; k++) {
      w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, NULL)', [id++, b, k, 'alpha b$b k$k', 'ref $b:$k']);
    }
  }
  w.execute("INSERT INTO tocText VALUES (1, 'one'), (2, 'first'), (3, 'second')");
  w.execute('INSERT INTO tocEntry VALUES (1, 1, NULL, 1, 1, 1), (2, 1, 1, 2, 2, 1), (3, 1, 1, 3, 2, 3)');
  w.execute('INSERT INTO line_toc VALUES (1, 2), (2, 2), (3, 3), (4, 3)');
  w.close();
}

void main() {
  final native = _nativePath();
  late Directory tmp;
  late String dbPath;
  var n = 0;

  setUpAll(() => SeforimNative.load(native));
  setUp(() {
    tmp = Directory.systemTemp.createTempSync('se_dart_builder_items_');
    dbPath = '${tmp.path}/seforim.db';
    _createDb(dbPath);
  });
  tearDown(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  void sql(String s) {
    final w = sqlite3.open(dbPath);
    w.execute(s);
    w.close();
  }

  List<(int, int)> positions(SeforimIndex index, String q) {
    final s = index.search(SearchOptions(terms: ftsTerms(q)));
    return [for (final h in s.hits(0, 1000)) (h.position, h.lineId)];
  }

  String idx() => '${tmp.path}/idx${n++}';

  test('the host book order: build, per-book update and repack follow it', () {
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    // host order 3, 1 (book 2 left out: after them)
    buildIndexFromDb(db, dir, bookOrder: [3, 1]);
    var index = SeforimIndex.open(dir);
    expect([for (final (_, id) in positions(index, 'alpha')) id], [9, 10, 11, 12, 1, 2, 3, 4, 5, 6, 7, 8]);
    final payload = jsonDecode(index.info().payload!) as Map;
    expect(payload['books'], isNotNull, reason: 'the build records each book');
    // nothing changed: no update to do (in the host's order); seforim.db's
    // catalog order is another order: work
    expect(bookUpdateNeeded(index, db, bookOrder: [3, 1]), isFalse);
    expect(bookUpdateNeeded(index, db), isTrue);
    // book 1 grows: the repack keeps the host order
    sql("INSERT INTO line VALUES (20, 1, 4, 'alpha b1 k4', NULL, NULL); UPDATE book SET contentHash = 101 WHERE id = 1");
    expect(bookUpdateNeeded(index, db), isTrue);
    final r = updateChangedBooks(index, db, bookOrder: [3, 1]);
    expect((r.changed, r.repack), (1, true));
    index.waitBackgroundMerge();
    expect(positions(index, 'alpha'),
        [(0, 9), (1, 10), (2, 11), (3, 12), (4, 1), (5, 2), (6, 3), (7, 4), (8, 20), (9, 5), (10, 6), (11, 7), (12, 8)]);
    // the host's order changes with no content change: work, a repack into it
    expect(bookUpdateNeeded(index, db, bookOrder: [3, 1]), isFalse);
    expect(bookUpdateNeeded(index, db, bookOrder: [1, 3]), isTrue);
    final again = updateChangedBooks(index, db, bookOrder: [1, 3]);
    expect((again.changed, again.linesWritten, again.repack, again.mergeStarted), (0, 0, true, true));
    index.waitBackgroundMerge();
    expect(positions(index, 'alpha'),
        [(0, 1), (1, 2), (2, 3), (3, 4), (4, 20), (5, 9), (6, 10), (7, 11), (8, 12), (9, 5), (10, 6), (11, 7), (12, 8)]);
    expect(bookUpdateNeeded(index, db, bookOrder: [1, 3]), isFalse);
    index.close();
    db.close();
    index = SeforimIndex.open(dir);
    expect(index.info().numLines, 13);
    index.close();
    expect(indexBookOrder(SeforimDb.open(dbPath), [3, 99, 1]), [3, 1, 2]);
  });

  test('a cancelled build keeps its committed books and the next one resumes', () {
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    var books = 0;
    expect(
        () => buildIndexFromDb(db, dir, linesPerCommit: 1, cancelled: () => books++ == 2),
        throwsA(isA<IndexBuildCancelled>()));
    var index = SeforimIndex.open(dir, noMerge: true);
    final resume = (jsonDecode(index.info().payload!) as Map)['resume'] as Map;
    expect((resume['books'], resume['position']), (2, 8));
    expect(index.info().numLines, 8);
    index.close();
    expect(SeforimIndexBuilder.needsBuild(dir), isTrue);
    final reports = <IndexBuildProgress>[];
    buildIndexFromDb(db, dir, linesPerCommit: 1, onProgress: reports.add);
    // it started after the two committed books
    expect(reports.firstWhere((p) => p.stage == IndexBuildStage.indexing).done, 8);
    expect(SeforimIndexBuilder.needsBuild(dir), isFalse);
    index = SeforimIndex.open(dir);
    expect(positions(index, 'alpha'),
        [(0, 5), (1, 6), (2, 7), (3, 8), (4, 1), (5, 2), (6, 3), (7, 4), (8, 9), (9, 10), (10, 11), (11, 12)]);
    expect(index.info().numLines, 12);
    index.close();
    // another database: no resume, a fresh build
    expect(
        () => buildIndexFromDb(db, dir, linesPerCommit: 1, cancelled: () => books++ == 4),
        throwsA(isA<IndexBuildCancelled>()));
    sql("UPDATE line SET content = 'alpha changed' WHERE id = 12");
    final fresh = <IndexBuildProgress>[];
    buildIndexFromDb(SeforimDb.open(dbPath), dir, onProgress: fresh.add);
    expect(fresh.firstWhere((p) => p.stage == IndexBuildStage.indexing).done, 0);
    db.close();
  });

  test('a row that cannot be read is indexed empty and reported; the build goes on', () {
    final dir = idx();
    // a BLOB row in a database without zstd_dict cannot be decoded
    final w = sqlite3.open(dbPath);
    w.execute('UPDATE line SET content = ? WHERE id = 6', [
      [1, 2, 3]
    ]);
    w.close();
    final db = SeforimDb.open(dbPath);
    final skipped = <SkippedLine>[];
    final reports = <IndexBuildProgress>[];
    buildIndexFromDb(db, dir, onSkip: skipped.add, onProgress: reports.add);
    expect([for (final s in skipped) (s.bookId, s.lineId)], [(2, 6)]);
    expect(reports.last.message, '1 lines skipped (indexed empty)');
    final index = SeforimIndex.open(dir);
    // its position stays reserved; every other line is found
    expect(positions(index, 'alpha').length, 11);
    expect(index.info().numLines, 12);
    index.close();
    db.close();
  });

  test('the database is stamped as of the build start: a change during the build is updated next', () {
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    final before = db.fingerprint();
    var changed = false;
    buildIndexFromDb(db, dir, onProgress: (p) {
      if (!changed && p.stage == IndexBuildStage.indexing) {
        changed = true;
        sleep(const Duration(milliseconds: 20));
        sql("UPDATE line SET content = 'alpha omega' WHERE id = 12; UPDATE book SET contentHash = 301 WHERE id = 3");
      }
    });
    final index = SeforimIndex.open(dir);
    final payload = jsonDecode(index.info().payload!) as Map;
    expect(payload['db'], before);
    expect(db.fingerprint(), isNot(before));
    expect(bookUpdateNeeded(index, db), isTrue);
    final r = updateChangedBooks(index, db);
    expect(r.changed, 1);
    index.waitBackgroundMerge();
    expect(index.search(SearchOptions(terms: ftsTerms('omega'))).hits(0, 10).map((h) => h.lineId), [12]);
    index.close();
    db.close();
  });

  test('a segment without its positions file needs a build', () {
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    buildIndexFromDb(db, dir);
    db.close();
    expect(SeforimIndexBuilder.needsBuild(dir), isFalse);
    final pos = Directory(dir).listSync().whereType<File>().where((f) => f.path.endsWith('.pos')).toList();
    expect(pos, hasLength(1));
    pos.single.deleteSync();
    expect(SeforimIndexBuilder.needsBuild(dir), isTrue);
  });

  test('a current index is done at once while another program holds the update lock; an update does not wait for its merge',
      () async {
    final dir = idx();
    await SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList();
    final ready = File('${tmp.path}/ready');
    final child = await Process.start(
        Platform.resolvedExecutable, ['run', 'test/support/lock_hold_child.dart', native ?? '', dir, ready.path]);
    final out = StringBuffer();
    child.stdout.listen((b) => out.write(String.fromCharCodes(b)));
    child.stderr.listen((b) => out.write(String.fromCharCodes(b)));
    try {
      final start = DateTime.now();
      while (!ready.existsSync()) {
        expect(DateTime.now().difference(start).inSeconds < 120, isTrue, reason: 'the child never took the lock: $out');
        await Future<void>.delayed(const Duration(milliseconds: 50));
      }
      final p = await SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native)
          .toList()
          .timeout(const Duration(seconds: 30));
      expect(p.single.message, 'index is current');
    } finally {
      File('${ready.path}.stop').writeAsStringSync('1');
      await child.exitCode.timeout(const Duration(minutes: 1));
    }
    // a grown book: the update ends with done, the repack runs on behind it
    sql("INSERT INTO line VALUES (20, 2, 4, 'alpha b2 k4', NULL, NULL); UPDATE book SET contentHash = 201 WHERE id = 2");
    final p = await SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList();
    expect(p.last.stage, IndexBuildStage.done);
    expect(p.last.message, contains('repack started'));
    final index = SeforimIndex.open(dir, noMerge: true);
    final start = DateTime.now();
    while (index.backgroundMergePending) {
      expect(DateTime.now().difference(start).inSeconds < 60, isTrue, reason: 'the merge never ended');
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
    index.reload();
    expect(positions(index, 'alpha').map((e) => e.$1), List.generate(13, (i) => i));
    index.close();
  }, timeout: const Timeout(Duration(minutes: 4)));

  test('user paths keep their POSIX root; older keys are found under both forms', () async {
    expect(normalizeUserPath('/home/u/a.pdf'), '/home/u/a.pdf');
    expect(normalizeUserPath('//home//u/a.pdf'), '/home/u/a.pdf');
    expect(normalizeUserPath(r'C:\books\a.pdf'), 'C:/books/a.pdf');
    expect(normalizeUserPath('home/u/a.pdf'), 'home/u/a.pdf');
    expect(userKeyView('home/u/a.pdf', posix: true), '/home/u/a.pdf');
    expect(userKeyView('home/u/a.pdf', posix: false), 'home/u/a.pdf');
    expect(userKeyView('C:/books/a.pdf', posix: true), 'C:/books/a.pdf');
    expect(userKeyView('/home/u/a.pdf', posix: true), '/home/u/a.pdf');

    final dir = idx();
    buildIndexFromDb(SeforimDb.open(dbPath), dir);
    final lib = await SeforimLibrary.open(dir, source: SeforimDb.open(dbPath), closeSource: true, nativePath: native);
    try {
      await lib.openUserIndex('${tmp.path}/user', create: true);
      // an older key: the path stored without its root
      await lib.updateUserDocuments(put: [const UserDocument('home/u/a.txt', 's1', [UserDocumentLine('alpha user')])]);
      final docs = await lib.documents();
      if (!Platform.isWindows) {
        expect(docs.single.key, '/home/u/a.txt');
        final src = await lib.lineSources([userIdBase + ((docs.single.bookId - userIdBase) << userLineBits)]);
        expect(src.single?.key, '/home/u/a.txt');
      }
      // put again under the rooted path: the same document, replaced
      await lib.updateUserDocuments(put: [const UserDocument('/home/u/a.txt', 's2', [UserDocumentLine('alpha again')])]);
      expect((await lib.documents()).map((d) => (d.key, d.stamp)), [('/home/u/a.txt', 's2')]);
      // deleted by its rooted path
      await lib.updateUserDocuments(delete: ['/home/u/a.txt']);
      expect(await lib.documents(), isEmpty);
    } finally {
      await lib.close();
    }
  });

  test('in-book line ranges = the full search filtered; TOC-path references', () async {
    final dir = idx();
    buildIndexFromDb(SeforimDb.open(dbPath), dir);
    final db = SeforimDb.open(dbPath);
    expect(db.tocPaths([1, 3, 5]), {1: 'one, first', 3: 'one, second'});
    final lib = await SeforimLibrary.open(dir, source: db, closeSource: true, nativePath: native);
    try {
      Future<List<SearchHit>> run(SearchOptions o) async =>
          [for (final p in await lib.search(o).toList()) ...p.results];
      final all = await run(OtzariaSearch(query: 'alpha').toOptions());
      expect(all, hasLength(12));
      final ranged = await run(OtzariaSearch(query: 'alpha', lineRanges: [(1, 1, 2), (3, 3, 9)]).toOptions());
      bool inRange(SearchHit h) =>
          (h.bookId == 1 && h.lineIndex >= 1 && h.lineIndex <= 2) || (h.bookId == 3 && h.lineIndex >= 3);
      expect(ranged.map((h) => h.lineId), all.where(inRange).map((h) => h.lineId));
      expect(ranged.map((h) => h.lineId), [2, 3, 12]);
      // the limit counts after the range
      final limited = await lib.search(OtzariaSearch(query: 'alpha', lineRanges: [(3, 0, 3)]).toOptions(), limit: 2).toList();
      expect([for (final p in limited) ...p.results].map((h) => h.lineId), [9, 10]);
      // references: the profile's TOC path (a line without one keeps its heRef); ours the heRef
      expect({for (final h in ranged) h.lineId: h.reference}, {2: 'one, first', 3: 'one, second', 12: 'ref 3:3'});
      final plain = await run(SearchOptions(terms: ftsTerms('alpha'), lineRanges: [(1, 1, 1)]));
      expect(plain.single.reference, 'ref 1:1');
    } finally {
      await lib.close();
    }
  });
}

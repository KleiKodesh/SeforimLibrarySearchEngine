// The library build and update for a host (issue #53 items): the host's book
// order, a resumed build, a bad row skipped, a failing source passed on, the database stamped as of the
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
import 'support/search_rows.dart';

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

void _createFresh(String path) {
  if (File(path).existsSync()) File(path).deleteSync();
  _createDb(path);
}

/// Three footnotes on line 1.
const _notes = 'CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
    'hasMarker INTEGER, body TEXT, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID; '
    "INSERT INTO line_note VALUES (1, 0, 5, 0, 'gamma zero'), (1, 1, 5, 0, 'gamma one'), (1, 2, 5, 0, 'gamma two')";

/// seforim.db whose reads fail from some point on: after [given] lines every
/// read of lines throws [error]; with [failNotes], every read of notes does.
class _FailingDb extends SeforimSqlDb {
  _FailingDb(String path, int given, {this.failNotes = false})
      : _left = given,
        super(path, SqliteSeforimConnection.open);
  int _left;
  final bool failNotes;
  final error = StateError('the source is gone');
  @override
  Iterable<DbLine> bookLines(int bookId) sync* {
    if (_left == 0) throw error;
    for (final l in super.bookLines(bookId)) {
      if (_left == 0) throw error;
      _left--;
      yield l;
    }
  }

  @override
  Map<int, List<LineNote>> lineNoteRows(Iterable<int> lineIds) =>
      failNotes ? throw error : super.lineNoteRows(lineIds);
}

/// seforim.db whose lines tell that the file was replaced.
class _ReplacedDb extends SeforimSqlDb {
  _ReplacedDb(String path) : super(path, SqliteSeforimConnection.open);
  static SeforimDataSourceOpener opener(String path) => () => _ReplacedDb(path);
  @override
  Iterable<DbLine> bookLines(int bookId) => throw SeforimDbReplacedException(path);
}

/// A connection that runs [onBegin] before each of its transactions.
class _HookedConnection extends SqliteSeforimConnection {
  _HookedConnection(super.path, this.onBegin) : super.open();
  final void Function() onBegin;
  @override
  void execute(String sql) {
    if (sql == 'BEGIN') onBegin();
    super.execute(sql);
  }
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

  test('a build cancelled in its merge or sidecar keeps the complete index, finished later', () {
    for (final stage in [IndexBuildStage.merging, IndexBuildStage.fmSidecar]) {
      final dir = idx();
      final db = SeforimDb.open(dbPath);
      final token = SearchCancelToken();
      expect(
          // reported right before the native call
          () => buildIndexFromDb(db, dir, linesPerCommit: 1, cancel: token, onProgress: (p) {
                if (p.stage == stage) token.cancel();
              }),
          throwsA(isA<IndexBuildCancelled>()));
      db.close();
      expect(SeforimIndexBuilder.needsBuild(dir), isFalse, reason: 'nothing to build again');
      final all = [(0, 5), (1, 6), (2, 7), (3, 8), (4, 1), (5, 2), (6, 3), (7, 4), (8, 9), (9, 10), (10, 11), (11, 12)];
      var index = SeforimIndex.open(dir, noMerge: true);
      expect(index.info().numLines, 12);
      expect(positions(index, 'alpha'), all);
      expect(index.hasFmSidecar, isFalse);
      index.close();
      // an app's open merges what was left; the sidecar needs the one segment
      index = SeforimIndex.open(dir);
      index.waitBackgroundMerge();
      expect(index.buildFmSidecar(), isTrue);
      expect(positions(index, 'alpha'), all);
      index.close();
    }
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

  test('a source that fails mid-build ends the build with its error: no book is recorded', () async {
    // bookLineDocuments reads plain lines and lines of parts in two loops of its own
    for (final options in const [IndexOptions(), IndexOptions(textParts: true)]) {
      for (final given in [4, 6, 8]) {
        final dir = idx();
        final db = _FailingDb(dbPath, given);
        final skipped = <SkippedLine>[];
        expect(() => buildIndexFromDb(db, dir, options: options, linesPerCommit: 1, onSkip: skipped.add),
            throwsA(same(db.error)),
            reason: 'after $given lines');
        expect(skipped, isEmpty);
        // nothing is recorded as built
        expect(SeforimIndexBuilder.needsBuild(dir, options: options), isTrue);
        final index = SeforimIndex.open(dir, noMerge: true);
        expect(index.info().numLines, 0);
        index.close();
        db.close();
        // the source works again: the whole library is built
        final good = SeforimDb.open(dbPath);
        buildIndexFromDb(good, dir, options: options);
        final built = SeforimIndex.open(dir);
        expect(positions(built, 'alpha').length, 12);
        expect(bookUpdateNeeded(built, good), isFalse);
        built.close();
        good.close();
      }
    }
    // the host's stream ends with the error, not with done
    final path = dbPath;
    final reports = <IndexBuildProgress>[];
    Object? error;
    try {
      await for (final p in SeforimIndexBuilder.ensure(() => _FailingDb(path, 4), idx(), nativePath: native)) {
        reports.add(p);
      }
    } catch (e) {
      error = e;
    }
    expect('$error', contains('the source is gone'));
    expect([for (final p in reports) p.stage], isNot(contains(IndexBuildStage.done)));
  });

  test('a source that fails mid-update ends the update with its error: the failed books stay pending', () {
    final dir = idx();
    var db = SeforimDb.open(dbPath);
    buildIndexFromDb(db, dir);
    db.close();
    sql("UPDATE line SET content = content || ' omega'; UPDATE book SET contentHash = contentHash + 1");
    final index = SeforimIndex.open(dir, noMerge: true);
    // catalog order 2, 1, 3: book 2 is read, book 1 fails after two lines
    final failing = _FailingDb(dbPath, 6);
    expect(() => updateChangedBooks(index, failing, linesPerCommit: 1), throwsA(same(failing.error)));
    failing.close();
    final payload = jsonDecode(index.info().payload!) as Map;
    expect(payload['pending'], [1, 3]);
    expect([for (final b in ['1', '2', '3']) (payload['books'] as Map)[b][0]], [100, 201, 300]);
    // the failed book keeps its old lines
    expect(positions(index, 'alpha').length, 12);
    expect([for (final (_, id) in positions(index, 'omega')) id], [5, 6, 7, 8]);
    db = SeforimDb.open(dbPath);
    expect(bookUpdateNeeded(index, db), isTrue);
    expect(updateChangedBooks(index, db).changed, 2);
    index.waitBackgroundMerge();
    expect(positions(index, 'omega').length, 12);
    expect(bookUpdateNeeded(index, db), isFalse);
    index.close();
    db.close();
  });

  // the values SQLite keeps but a line cannot have: TEXT that is not UTF-8,
  // a lineIndex and a section that are not integers
  const badRows = [
    "UPDATE line SET content = CAST(x'61ff62' AS TEXT) WHERE id = 2",
    "UPDATE line SET lineIndex = 'x' WHERE id = 2",
    "UPDATE line SET lineIndex = 1.5 WHERE id = 2",
    "UPDATE line SET lineIndex = x'ff' WHERE id = 2",
    'UPDATE line SET lineIndex = NULL WHERE id = 2',
    "UPDATE line_toc SET tocEntryId = 'x' WHERE lineId = 2",
  ];

  test('a row that cannot be decoded, in any column: an empty line, the rest of its book is kept', () async {
    for (final bad in badRows) {
      _createFresh(dbPath);
      sql(bad);
      for (final options in const [IndexOptions(), IndexOptions(textParts: true)]) {
        final dir = idx();
        final db = SeforimDb.open(dbPath);
        final skipped = <SkippedLine>[];
        buildIndexFromDb(db, dir, options: options, onSkip: skipped.add);
        expect([for (final s in skipped) (s.bookId, s.lineId)], [(1, 2)], reason: bad);
        expect(SeforimIndexBuilder.needsBuild(dir, options: options), isFalse);
        final index = SeforimIndex.open(dir);
        expect(index.info().numLines, 12, reason: bad);
        expect({for (final (_, id) in positions(index, 'alpha')) id}, {1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12}, reason: bad);
        expect(bookUpdateNeeded(index, db), isFalse);
        index.close();
        // a direct read names the line
        expect(() => db.bookLines(1).toList(), throwsA(isA<FormatException>().having((e) => e.message, 'message', contains('line 2'))));
        db.close();
      }
      // the same row met by an update
      final dir = idx();
      _createFresh(dbPath);
      var db = SeforimDb.open(dbPath);
      buildIndexFromDb(db, dir);
      db.close();
      sql("$bad; UPDATE line SET content = 'alpha omega' WHERE id = 3; UPDATE book SET contentHash = 101 WHERE id = 1");
      db = SeforimDb.open(dbPath);
      final index = SeforimIndex.open(dir);
      final r = updateChangedBooks(index, db);
      expect([for (final s in r.skipped) (s.bookId, s.lineId)], [(1, 2)], reason: bad);
      index.waitBackgroundMerge();
      expect({for (final (_, id) in positions(index, 'alpha')) id}, {1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12}, reason: bad);
      expect([for (final (_, id) in positions(index, 'omega')) id], [3]);
      expect(bookUpdateNeeded(index, db), isFalse);
      index.close();
      db.close();
    }
  });

  test('a bad row does not fail the reads of the rows beside it (search texts, snippets)', () {
    sql("UPDATE line SET content = CAST(x'61ff62' AS TEXT) WHERE id = 2");
    final db = SeforimDb.open(dbPath);
    expect(db.lineTexts([1, 2, 3]).keys, [1, 3]);
    expect(db.unreadableLineIds, {2});
    expect(db.lineBytes([1, 2, 3], {}).keys, [1, 3]);
    expect(db.snippetTexts([1], [3])[3]!.before, 'alpha b1 k0');
    expect(db.readLine(2).status, LineStatus.unreadable);
    expect(() => db.lineTexts([2], strict: true), throwsFormatException);
    db.close();
  });

  test('a bad value does not fail the search reads: it is empty, the rest is served', () {
    const bad = "CAST(x'61ff62' AS TEXT)";
    sql('UPDATE line SET lineIndex = 2.5 WHERE id = 3');
    sql("UPDATE line SET lineIndex = 'x' WHERE id = 8");
    sql('UPDATE line SET heRef = $bad WHERE id = 2');
    sql('UPDATE book SET title = $bad WHERE id = 2');
    sql('UPDATE tocText SET text = $bad WHERE id = 2');
    sql("UPDATE line_toc SET tocEntryId = 'x' WHERE lineId = 4");
    final db = SeforimDb.open(dbPath);
    final texts = db.snippetTexts([], [2, 3, 8]);
    String row(int id) => '${texts[id]!.before}|${texts[id]!.text}|${texts[id]!.after}';
    expect(row(2), 'alpha b1 k0|alpha b1 k1|alpha b1 k3');
    expect(row(3), '|alpha b1 k2|');
    expect(row(8), '|alpha b2 k3|');
    expect(db.lineLocations([2, 3, 8]),
        {2: (bookId: 1, lineIndex: 1), 3: (bookId: 1, lineIndex: 0), 8: (bookId: 2, lineIndex: 0)});
    expect(db.heRefs([1, 2, 3]), {1: 'ref 1:0', 2: '', 3: 'ref 1:2'});
    expect(db.bookTitles(), {1: 'one', 2: '', 3: 'three'});
    expect(db.sectionsOf([3, 4]), {3: 3});
    expect(db.tocPaths([1, 3, 4]), {1: 'one', 3: 'one, second'});
    db.close();
  });

  test('a read that fails on a value lets the file go', () {
    sql("UPDATE line SET heRef = CAST(x'61ff62' AS TEXT) WHERE id = 2");
    final db = SqliteReadConnection.open(dbPath);
    expect(() => db.select('SELECT heRef FROM line ORDER BY id'), throwsFormatException);
    sql("UPDATE line SET heRef = 'again' WHERE id = 2"); // not: database is locked
    expect(db.select('SELECT heRef FROM line ORDER BY id'), hasLength(12));
    db.close();
  });

  test('a note that cannot be decoded is left out and reported; its line and the other notes are kept', () {
    for (final (bad, reported) in [
      ("UPDATE line_note SET body = CAST(x'61ff62' AS TEXT) WHERE noteIndex = 1", noteLineId(1, 1)),
      ("UPDATE line_note SET charPos = 'x' WHERE noteIndex = 1", noteLineId(1, 1)),
      ("UPDATE line_note SET noteIndex = 'x' WHERE noteIndex = 1", 1),
    ]) {
      _createFresh(dbPath);
      sql(_notes);
      sql(bad);
      for (final parts in [true, false]) {
        // a charPos is read for lines of parts only
        if (!parts && bad.contains('charPos')) continue;
        final options = IndexOptions(textParts: parts);
        final dir = idx();
        final db = SeforimDb.open(dbPath);
        final skipped = <SkippedLine>[];
        buildIndexFromDb(db, dir, options: options, onSkip: skipped.add);
        expect([for (final s in skipped) s.lineId], [reported], reason: '$bad $parts');
        final index = SeforimIndex.open(dir);
        expect([for (final q in ['zero', 'one', 'two']) positions(index, q).length], [1, 0, 1], reason: '$bad $parts');
        expect(positions(index, 'alpha'), hasLength(12));
        index.close();
        db.close();
      }
    }
  });

  test('a source that fails in a book partly given to the writer, or in its notes', () {
    // book 1 (second): 1504 lines, past the writer's batches of 1000
    final w = sqlite3.open(dbPath)..execute('BEGIN');
    for (var k = 4; k < 1504; k++) {
      w.execute("INSERT INTO line VALUES (?, 1, ?, 'alpha more', NULL, NULL)", [100 + k, k]);
    }
    w
      ..execute('COMMIT')
      ..close();
    sql(_notes);
    for (final options in const [IndexOptions(), IndexOptions(textParts: true)]) {
      for (final failNotes in [false, if (options.textParts) true]) {
        final dir = idx();
        final db = _FailingDb(dbPath, 1300, failNotes: failNotes);
        expect(() => buildIndexFromDb(db, dir, options: options, linesPerCommit: 1), throwsA(same(db.error)));
        db.close();
        expect(SeforimIndexBuilder.needsBuild(dir, options: options), isTrue);
        final index = SeforimIndex.open(dir, noMerge: true);
        expect(index.info().numLines, 0);
        index.close();
      }
    }
    // an update: the book keeps its old lines
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    buildIndexFromDb(db, dir);
    db.close();
    sql("UPDATE line SET content = 'omega' WHERE bookId = 1; UPDATE book SET contentHash = 101 WHERE id = 1");
    final index = SeforimIndex.open(dir, noMerge: true);
    final failing = _FailingDb(dbPath, 1300);
    expect(() => updateChangedBooks(index, failing), throwsA(same(failing.error)));
    failing.close();
    index.reload();
    expect(positions(index, 'omega'), isEmpty);
    expect(index.search(SearchOptions(terms: ftsTerms('alpha'))).hitCount, 1512);
    index.close();
  });

  test('a cancel stays a cancel, its committed books kept, when the file is gone', () {
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    var books = 0;
    expect(
        () => buildIndexFromDb(db, dir, linesPerCommit: 1, cancelled: () {
              if (books++ < 2) return false;
              File(dbPath).deleteSync();
              return true;
            }),
        throwsA(isA<IndexBuildCancelled>()));
    db.close();
    final index = SeforimIndex.open(dir, noMerge: true);
    expect(index.info().numLines, 8);
    index.close();
  }, testOn: '!windows'); // an open file cannot be deleted there

  test('a database replaced mid-build or mid-update stops it; the same one with a new write time does not', () async {
    final other = '${tmp.path}/other.db';
    void replace() {
      // the same shape and size, other books' hashes
      _createDb(other);
      final w = sqlite3.open(other);
      w.execute("UPDATE line SET content = replace(content, 'alpha', 'omega'); UPDATE book SET contentHash = contentHash + 1");
      w.close();
      File(other).renameSync(dbPath);
    }

    for (final options in const [IndexOptions(), IndexOptions(textParts: true)]) {
      _createFresh(dbPath);
      final dir = idx();
      final db = SeforimDb.open(dbPath);
      var books = 0;
      expect(
          () => buildIndexFromDb(db, dir, options: options, linesPerCommit: 1, cancelled: () {
                if (++books == 2) replace();
                return false;
              }),
          throwsA(isA<SeforimDbReplacedException>()));
      expect(SeforimIndexBuilder.needsBuild(dir, options: options), isTrue);
      // the next build is all of the new database
      buildIndexFromDb(db, dir, options: options);
      final index = SeforimIndex.open(dir);
      expect(positions(index, 'alpha'), isEmpty);
      expect(positions(index, 'omega'), hasLength(12));
      expect(bookUpdateNeeded(index, db), isFalse);

      // an update: stopped, then the whole of the database that is there
      _createFresh(dbPath);
      books = 0;
      expect(
          () => updateChangedBooks(index, db, linesPerCommit: 1, cancelled: () {
                if (++books == 2) replace();
                return false;
              }),
          throwsA(isA<SeforimDbReplacedException>()));
      expect(bookUpdateNeeded(index, db), isTrue);
      updateChangedBooks(index, db);
      index.waitBackgroundMerge();
      expect(positions(index, 'alpha'), isEmpty);
      expect(positions(index, 'omega'), hasLength(12));
      index.close();

      // touched: the same database, read on
      books = 0;
      final touched = idx();
      buildIndexFromDb(db, touched, options: options, cancelled: () {
        if (++books == 2) File(dbPath).setLastModifiedSync(DateTime.now().add(const Duration(seconds: 7)));
        return false;
      });
      expect(SeforimIndexBuilder.needsBuild(touched, options: options), isFalse);
      db.close();
    }
  }, testOn: '!windows'); // an open file cannot be replaced there

  test('commits between the reads that compare the two connections are no replacement; nor is a failed read', () {
    var commits = 0;
    Object? fail;
    final db = SeforimSqlDb(
        dbPath,
        (p) => _HookedConnection(p, () {
              if (fail case final e?) {
                fail = null;
                throw e;
              }
              if (commits == 0) return;
              commits--;
              sql('UPDATE book SET contentHash = contentHash + 1');
            }));
    db.oneDatabase(true);
    sql('UPDATE book SET contentHash = contentHash + 1');
    commits = 4; // one before each read of the first two comparisons
    expect(db.bookTitles(), {1: 'one', 2: 'two', 3: 'three'});
    expect(commits, 0);
    expect(db.bookContentHashes(), {1: 105, 2: 205, 3: 305});

    // a read that fails (another program holds the file) is passed on as it is
    sql('UPDATE book SET contentHash = contentHash + 1');
    final busy = StateError('busy');
    fail = busy;
    expect(db.bookTitles, throwsA(same(busy)));
    expect(db.bookTitles(), hasLength(3));
    db.close();
  });

  test('a cancel ends a comparison that commits keep repeating, in a build and in an update', () {
    var commits = 0;
    final db = SeforimSqlDb(
        dbPath,
        (p) => _HookedConnection(p, () {
              if (commits == 0) return;
              commits--;
              sql('UPDATE book SET contentHash = contentHash + 1');
            }));
    // from the second book on another program commits; cancelled soon after
    bool Function() cancelled() {
      var calls = 0;
      return () {
        if (++calls == 2) {
          sql('UPDATE book SET contentHash = contentHash + 1');
          commits = 200;
        }
        return calls >= 4;
      };
    }

    final dir = idx();
    expect(() => buildIndexFromDb(db, dir, cancelled: cancelled()), throwsA(isA<IndexBuildCancelled>()));
    expect(commits, greaterThan(0), reason: 'stopped while it compared');
    commits = 0;

    buildIndexFromDb(db, dir);
    sql('UPDATE book SET contentHash = contentHash + 1');
    final index = SeforimIndex.open(dir, noMerge: true);
    expect(() => updateChangedBooks(index, db, cancelled: cancelled()), throwsA(isA<BookUpdateCancelled>()));
    expect(commits, greaterThan(0), reason: 'stopped while it compared');
    commits = 0;
    updateChangedBooks(index, db);
    index.waitBackgroundMerge();
    expect(bookUpdateNeeded(index, db), isFalse);
    index.close();
    db.close();
  });

  test('a content hash that is no integer reads as none: the build and the updates go on', () {
    for (final bad in ["'x'", '1.5', "x'ff'", "CAST(x'61ff62' AS TEXT)"]) {
      _createFresh(dbPath);
      sql('UPDATE book SET contentHash = $bad WHERE id = 2');
      final db = SeforimDb.open(dbPath);
      final hashes = db.bookContentHashes()!;
      expect(hashes[2], 0, reason: bad);
      expect([hashes[1], hashes[3]], everyElement(greaterThan(0)));
      final dir = idx();
      buildIndexFromDb(db, dir);
      final index = SeforimIndex.open(dir, noMerge: true);
      expect(positions(index, 'alpha'), hasLength(12), reason: bad);
      expect(bookUpdateNeeded(index, db), isFalse);
      // another book's change is taken with the bad value there; its own once
      // the hash is good
      sql('UPDATE book SET contentHash = 1001 WHERE id = 1');
      expect(updateChangedBooks(index, db).changed, 1);
      sql('UPDATE book SET contentHash = 2002 WHERE id = 2');
      expect(updateChangedBooks(index, db).changed, 1);
      index.waitBackgroundMerge();
      expect(bookUpdateNeeded(index, db), isFalse);
      index.close();
      db.close();
    }
  });

  test('without content hashes a replacement of the same shape is read on, and the next update rebuilds', () {
    const noHash = 'ALTER TABLE book DROP COLUMN contentHash';
    sql(noHash);
    final dir = idx();
    final db = SeforimDb.open(dbPath);
    var books = 0;
    buildIndexFromDb(db, dir, linesPerCommit: 1, cancelled: () {
      if (++books == 2) {
        final other = '${tmp.path}/other.db';
        _createDb(other);
        final w = sqlite3.open(other);
        w.execute("UPDATE line SET content = replace(content, 'alpha', 'omega'); $noHash");
        w.close();
        File(other)
          ..setLastModifiedSync(DateTime.now().add(const Duration(seconds: 7)))
          ..renameSync(dbPath);
      }
      return false;
    });
    final index = SeforimIndex.open(dir, noMerge: true);
    expect(positions(index, 'omega'), isNotEmpty);
    expect(bookUpdateNeeded(index, db), isTrue);
    expect(updateChangedBooks(index, db).applicable, isFalse, reason: 'the whole index is built again');
    index.close();
    buildIndexFromDb(db, dir);
    final again = SeforimIndex.open(dir);
    expect(positions(again, 'omega'), hasLength(12));
    expect(bookUpdateNeeded(again, db), isFalse);
    again.close();
    db.close();
  }, testOn: '!windows'); // an open file cannot be replaced there

  test('ensure: a replaced database reaches the listener as its own type', () async {
    await expectLater(SeforimIndexBuilder.ensure(_ReplacedDb.opener(dbPath), idx(), nativePath: native).toList(),
        throwsA(isA<SeforimDbReplacedException>()));
  });

  test('ensure: a source that fails in its update ends the stream with the error; the next one finishes', () async {
    final dir = idx();
    final path = dbPath;
    await SeforimIndexBuilder.ensure(SeforimDb.opener(path), dir, nativePath: native).toList();
    sql("UPDATE line SET content = content || ' omega'; UPDATE book SET contentHash = contentHash + 1");
    final stages = <IndexBuildStage>[];
    Object? error;
    try {
      await for (final p in SeforimIndexBuilder.ensure(() => _FailingDb(path, 6), dir, nativePath: native)) {
        stages.add(p.stage);
      }
    } catch (e) {
      error = e;
    }
    expect('$error', contains('the source is gone'));
    expect(stages, [IndexBuildStage.updating]);
    final p = await SeforimIndexBuilder.ensure(SeforimDb.opener(path), dir, nativePath: native).toList();
    expect(p.last.stage, IndexBuildStage.done);
    final index = SeforimIndex.open(dir, noMerge: true);
    expect(positions(index, 'omega'), hasLength(12));
    index.close();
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
    final lib = await SeforimLibrary.open(dir, source: SeforimDb.open(dbPath), opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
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
    final lib = await SeforimLibrary.open(dir, source: db, opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
    try {
      Future<List<SearchHit>> run(SearchOptions o) async =>
          (await searchRows(lib, o)).$2;
      final all = await run(OtzariaSearch(query: 'alpha').toOptions());
      expect(all, hasLength(12));
      final ranged = await run(OtzariaSearch(query: 'alpha', lineRanges: [(1, 1, 2), (3, 3, 9)]).toOptions());
      bool inRange(SearchHit h) =>
          (h.bookId == 1 && h.lineIndex >= 1 && h.lineIndex <= 2) || (h.bookId == 3 && h.lineIndex >= 3);
      expect(ranged.map((h) => h.lineId), all.where(inRange).map((h) => h.lineId));
      expect(ranged.map((h) => h.lineId), [2, 3, 12]);
      // maxRows counts after the range
      final (_, limited) =
          await searchRows(lib, OtzariaSearch(query: 'alpha', lineRanges: [(3, 0, 3)]).toOptions(), maxRows: 2);
      expect(limited.map((h) => h.lineId), [9, 10]);
      // references: the profile's TOC path (a line without one keeps its heRef); ours the heRef
      expect({for (final h in ranged) h.lineId: h.reference}, {2: 'one, first', 3: 'one, second', 12: 'ref 3:3'});
      final plain = await run(SearchOptions(terms: ftsTerms('alpha'), lineRanges: [(1, 1, 1)]));
      expect(plain.single.reference, 'ref 1:1');
    } finally {
      await lib.close();
    }
  });
}

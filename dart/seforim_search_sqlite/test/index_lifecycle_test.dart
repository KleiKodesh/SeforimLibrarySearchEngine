import 'dart:convert';
// The index lifecycle of the host package: typed status (missing / building /
// ready / outdated / unreadable), no delete on a failed build, resume after
// the last committed book, a book that cannot be read skipped and recorded,
// then written by the per-book update.
import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search_sqlite/seforim_search_sqlite.dart';
import 'package:seforim_search/seforim_search.dart';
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

/// A data source that fails on purpose: [failLines] books cannot be read;
/// with [failCount] their line count fails too (a fatal build error).
class _Faulty implements SeforimDataSource {
  _Faulty(this.db, {this.failLines = const {}, this.failCount = false});
  final SeforimDataSource db;
  Set<int> failLines;
  bool failCount;
  final read = <int>[];

  @override
  Iterable<DbLine> bookLines(int bookId) {
    read.add(bookId);
    if (failLines.contains(bookId)) throw StateError('cannot read book $bookId');
    return db.bookLines(bookId);
  }

  @override
  int bookLineCount(int bookId) {
    if (failCount && failLines.contains(bookId)) throw StateError('io error');
    return db.bookLineCount(bookId);
  }

  @override
  FutureOr<Map<int, String>> lineTexts(Iterable<int> ids) => db.lineTexts(ids);
  @override
  FutureOr<Map<int, SnippetText>> snippetTexts(Iterable<int> l, Iterable<int> s) => db.snippetTexts(l, s);
  @override
  FutureOr<Map<int, LineLocation>> lineLocations(Iterable<int> ids) => db.lineLocations(ids);
  @override
  FutureOr<Map<int, String>> heRefs(Iterable<int> ids) => db.heRefs(ids);
  @override
  FutureOr<Map<int, String>> bookTitles() => db.bookTitles();
  @override
  FutureOr<Map<int, int>> sectionsOf(Iterable<int> ids) => db.sectionsOf(ids);
  @override
  List<int> catalogBookOrder() => db.catalogBookOrder();
  @override
  Map<int, int> bookLineCounts() => db.bookLineCounts();
  @override
  bool get hasNotes => db.hasNotes;
  @override
  FutureOr<List<SemanticRow>> semanticRows(List<int> lineIds) => db.semanticRows(lineIds);
  @override
  ({List<int> ids, List<Uint8List> rows, List<VectorBookNote> notes}) bookChunkRows(int bookId) =>
      db.bookChunkRows(bookId);
  @override
  void checkNoteIds() => db.checkNoteIds();
  @override
  String fingerprint() => db.fingerprint();
  @override
  Map<int, int>? bookContentHashes() => db.bookContentHashes();
  @override
  void close() => db.close();
}

void main() {
  late Directory tmp;
  late String dbPath;
  final native = _nativePath();
  var n = 0;
  String freshDir() => '${tmp.path}/idx${n++}';

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_lifecycle_');
    dbPath = '${tmp.path}/seforim.db';
    final w = sqlite3.open(dbPath);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
        'heRef TEXT, tocEntryId INTEGER)');
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    // catalog order: 3, 2, 1
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 3, 100), (2, 1, 'two', 2, 200), (3, 1, 'three', 1, 300)");
    var id = 1;
    for (final b in [1, 2, 3]) {
      for (var k = 0; k < 4; k++) {
        w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, ?)', [id++, b, k, 'w$k b$b alpha beta', 'ref $b:$k', null]);
      }
    }
    w.close();
  });

  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  test('missing, then ready', () {
    final dir = freshDir();
    expect(SeforimIndexBuilder.status(dir).state, IndexState.missing);
    expect(SeforimIndexBuilder.needsBuild(dir), isTrue);
    final db = SeforimDb.open(dbPath);
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.ready);
    expect(st.lines, 12);
    expect(st.skippedBooks, isEmpty);
    expect(SeforimIndexBuilder.needsBuild(dir), isFalse);
  });

  test('a failed build keeps its commits (building), a new build resumes', () {
    final dir = freshDir();
    // book 1 (last in catalog order) fails fatally: no line count either
    final bad = _Faulty(SeforimDb.open(dbPath), failLines: {1}, failCount: true);
    try {
      expect(() => buildIndexFromDb(bad, dir, linesPerCommit: 1), throwsA(isA<StateError>()));
    } finally {
      bad.close();
    }
    expect(Directory(dir).existsSync(), isTrue, reason: 'never deleted on an error');
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.building);
    expect(st.searchable, isTrue);
    expect(st.lines, 8); // books 3 and 2 committed
    expect(st.building!['books'], 2);
    expect(SeforimIndexBuilder.needsBuild(dir), isTrue);

    final good = _Faulty(SeforimDb.open(dbPath));
    try {
      buildIndexFromDb(good, dir, linesPerCommit: 1);
    } finally {
      good.close();
    }
    expect(good.read, [1], reason: 'resumed after the committed books');
    final done = SeforimIndexBuilder.status(dir);
    expect(done.state, IndexState.ready);
    expect(done.lines, 12);
  });

  test('a cancelled build commits its finished books and resumes', () {
    final dir = freshDir();
    final db = _Faulty(SeforimDb.open(dbPath));
    try {
      expect(
          () => buildIndexFromDb(db, dir, cancelled: () => db.read.length >= 2),
          throwsA(isA<IndexBuildCancelled>()));
    } finally {
      db.close();
    }
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.building);
    expect(st.lines, 8);
  });

  test('an unreadable book is skipped, recorded, then written by the update', () async {
    final dir = freshDir();
    final db = _Faulty(SeforimDb.open(dbPath), failLines: {2});
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.ready);
    expect(st.skippedBooks.keys, [2]);
    expect(st.skippedBooks[2], contains('cannot read book 2'));
    expect(st.lines, 8);

    final progress = await SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList();
    expect(progress.last.stage, IndexBuildStage.done);
    final after = SeforimIndexBuilder.status(dir);
    expect(after.state, IndexState.ready);
    expect(after.skippedBooks, isEmpty);
    expect(after.lines, 12);
  });

  test('unreadable is not a reason to rebuild', () async {
    final dir = freshDir();
    final db = SeforimDb.open(dbPath);
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    // a damaged file (as after an IO error): not a format question
    File('$dir/meta.json').writeAsStringSync('{not json');
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.unreadable);
    expect(st.error, isNotNull);
    expect((st.error as SeforimEngineException).code, SeforimErrorCode.other);
    expect(SeforimIndexBuilder.needsBuild(dir), isFalse);
    await expectLater(SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList(),
        throwsA(isA<IndexUnreadable>()));
    expect(File('$dir/meta.json').readAsStringSync(), '{not json');
  });

  test('an index of another format is outdated (rebuilt), not unreadable', () async {
    final dir = freshDir();
    final db = SeforimDb.open(dbPath);
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    // the engine refuses an index without its schema spec (an older format)
    File('$dir/schema_spec.json').deleteSync();
    // the engine's typed error code, not its message
    expect(() => SeforimIndex.open(dir),
        throwsA(isA<SeforimEngineException>().having((e) => e.code, 'code', SeforimErrorCode.needsRebuild)));
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.outdated);
    expect(st.reason, 'format');
    expect((st.error as SeforimEngineException).code, SeforimErrorCode.needsRebuild);
    expect(SeforimIndexBuilder.needsBuild(dir), isTrue);
    final progress = await SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList();
    expect(progress.last.stage, IndexBuildStage.done);
    expect(SeforimIndexBuilder.status(dir).state, IndexState.ready);
  });

  test('an index written by a newer engine is unreadable (newer_engine), never rebuilt', () async {
    final dir = freshDir();
    final db = SeforimDb.open(dbPath);
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    final stampFile = File('$dir/index_stamp.json');
    final stamp = jsonDecode(stampFile.readAsStringSync()) as Map<String, dynamic>;
    stamp['format_generation'] = (stamp['format_generation'] as int) + 1;
    stampFile.writeAsStringSync(jsonEncode(stamp));
    expect(() => SeforimIndex.open(dir),
        throwsA(isA<SeforimEngineException>().having((e) => e.code, 'code', SeforimErrorCode.newerEngine)));
    final st = SeforimIndexBuilder.status(dir);
    expect(st.state, IndexState.unreadable);
    expect(st.reason, 'newer_engine');
    expect(isIndexFromNewerEngine(st.error!), isTrue);
    await expectLater(SeforimIndexBuilder.ensure(SeforimDb.opener(dbPath), dir, nativePath: native).toList(),
        throwsA(isA<IndexUnreadable>()));
    expect(stampFile.existsSync(), isTrue);
    // an older stamp: outdated for its format (rebuilt)
    stamp['format_generation'] = (stamp['format_generation'] as int) - 2;
    stampFile.writeAsStringSync(jsonEncode(stamp));
    expect(SeforimIndexBuilder.status(dir).state, IndexState.outdated);
  });

  test('IndexBuildRecord reads the build record', () {
    final dir = freshDir();
    final db = _Faulty(SeforimDb.open(dbPath), failLines: {2});
    try {
      buildIndexFromDb(db, dir);
    } finally {
      db.close();
    }
    var idx = SeforimIndex.open(dir);
    var r = IndexBuildRecord.of(idx)!;
    expect(r.building, isFalse);
    expect(r.format, indexSchemaVersion.toString());
    expect(r.lines, 12, reason: 'positions reserved for the skipped book');
    expect(r.pendingBooks, [2]);
    expect(r.skippedBooks.keys, [2]);
    expect(r.indexedBooks, isNull, reason: 'no per-book record before an update');
    expect(r.isBookIndexed(1), isNull);
    final src = SeforimDb.open(dbPath);
    try {
      updateChangedBooks(idx, src);
    } finally {
      src.close();
    }
    idx.close();
    idx = SeforimIndex.open(dir);
    r = IndexBuildRecord.of(idx)!;
    idx.close();
    expect(r.indexedBooks, {1, 2, 3});
    expect(r.isBookIndexed(2), isTrue);
    expect(r.isBookIndexed(9), isFalse);
    expect(r.bookTextHashes, {1: 100, 2: 200, 3: 300});
    expect(r.pendingBooks, isEmpty);
    expect(IndexBuildRecord.parse('{"building":true,"books":2,"format":"x"}')!.booksCommitted, 2);
    expect(IndexBuildRecord.parse('not json'), isNull);
  });
}

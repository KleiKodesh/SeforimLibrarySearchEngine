// Roadmap G5: several seforim.db-shaped databases (Otzaria's seforim.db, attached
// databases, user_books.db) read and searched as one library through
// CompositeSeforimDataSource: composite ids, every read sent to its part, the index
// build and the per-book update over all parts.
import 'dart:async';
import 'dart:io';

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

/// A seforim.db-shaped database: books (id, title, catalog order, contentHash) and their
/// lines (id, text, heRef, tocEntryId); [notes]: line_note rows (lineId, noteIndex, body).
void _createDb(String path, List<(int, String, int, int)> books, List<(int, int, int, String, int)> lines,
    {List<(int, int, String)> notes = const []}) {
  final w = sqlite3.open(path);
  w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
      'orderIndex INTEGER)');
  w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
      'contentHash INTEGER)');
  w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
      'heRef TEXT, tocEntryId INTEGER)');
  w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
  for (final (id, title, order, hash) in books) {
    w.execute('INSERT INTO book VALUES (?, 1, ?, ?, ?)', [id, title, order, hash]);
  }
  for (final (id, book, index, text, toc) in lines) {
    w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, ?)', [id, book, index, text, 'ref $id', toc == 0 ? null : toc]);
  }
  if (notes.isNotEmpty) {
    w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
        'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
    for (final (line, index, body) in notes) {
      w.execute('INSERT INTO line_note VALUES (?, ?, 0, 1, ?)', [line, index, body]);
    }
  }
  w.close();
}

/// A part answering every display read with a Future (a host whose reads are async).
class _Async implements SeforimDataSource {
  _Async(this.inner);
  final SeforimDataSource inner;
  @override
  Future<Map<int, String>> lineTexts(Iterable<int> ids) async => await inner.lineTexts(ids);
  @override
  Future<Map<int, SnippetText>> snippetTexts(Iterable<int> lineIds, Iterable<int> shortLineIds) async =>
      await inner.snippetTexts(lineIds, shortLineIds);
  @override
  Future<Map<int, LineLocation>> lineLocations(Iterable<int> ids) async => await inner.lineLocations(ids);
  @override
  Future<Map<int, String>> heRefs(Iterable<int> ids) async => await inner.heRefs(ids);
  @override
  Future<Map<int, String>> bookTitles() async => await inner.bookTitles();
  @override
  Future<Map<int, int>> sectionsOf(Iterable<int> ids) async => await inner.sectionsOf(ids);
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
  late String mainDb, attachedDb, userDb;
  final native = _nativePath();

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_composite_');
    mainDb = '${tmp.path}/seforim.db';
    attachedDb = '${tmp.path}/attached.db';
    userDb = '${tmp.path}/user_books.db';
    // the same book and line ids in every database: only the slot tells them apart
    _createDb(mainDb, [(1, 'main one', 2, 10), (2, 'main two', 1, 20)], [
      (1, 1, 0, 'omega main first', 5),
      (2, 1, 1, 'plain main second', 5),
      (3, 2, 0, 'omega main third', 0),
    ]);
    _createDb(attachedDb, [(1, 'attached one', 1, 30)], [
      (1, 1, 0, 'omega attached first', 5),
      (2, 1, 1, 'plain attached second', 0),
    ]);
    _createDb(userDb, [(1, 'user one', 1, 40)], [
      (1, 1, 0, 'omega user first', 0),
      (2, 1, 1, 'plain user second', 0),
    ], notes: [(2, 0, 'omega user note')]);
  });

  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  test('composite ids: slot shift, notes re-encoded, 0 kept, overflow named', () {
    expect(compositeLineId(0, 7), 7);
    expect(compositeLineId(3, 7), (3 << 30) + 7);
    expect(splitCompositeLineId((3 << 30) + 7), (slot: 3, localId: 7));
    final note = noteLineId(9, 4);
    final c = compositeLineId(63, note);
    expect(noteSourceOf(c), (sourceLineId: (63 << 30) + 9, noteIndex: 4));
    expect(splitCompositeLineId(c), (slot: 63, localId: note));
    expect(compositeBookId(7, notesBookId(2)), notesBookId((7 << 30) + 2));
    expect(splitCompositeBookId(notesBookId((7 << 30) + 2)), (slot: 7, localId: notesBookId(2)));
    expect(compositeSectionId(5, 0), 0);
    expect(compositeSectionId(5, 11), (5 << 30) + 11);
    expect(() => compositeLineId(2, 1 << 30), throwsA(isA<StateError>().having((e) => e.message, 'message', contains('slot 2'))));
    expect(() => compositeBookId(64, 1), throwsRangeError);
    expect(() => CompositeSeforimDataSource([]), throwsArgumentError);
    final a = SeforimDb.open(mainDb), b = SeforimDb.open(attachedDb);
    expect(() => CompositeSeforimDataSource([CompositePart(1, a), CompositePart(1, b)], closeParts: false),
        throwsArgumentError);
    a.close();
    b.close();
  });

  test('reads go to the part of each id and come back with composite ids', () async {
    final src = CompositeSeforimDataSource(
        [CompositePart(0, SeforimDb.open(mainDb)), CompositePart(3, SeforimDb.open(attachedDb)), CompositePart(7, SeforimDb.open(userDb))]);
    final a1 = compositeLineId(3, 1), a2 = compositeLineId(3, 2);
    final u1 = compositeLineId(7, 1), u2 = compositeLineId(7, 2), un = compositeLineId(7, noteLineId(2, 0));
    final ab = compositeBookId(3, 1), ub = compositeBookId(7, 1), unb = compositeBookId(7, notesBookId(1));
    expect(src.hasNotes, isTrue);
    src.checkNoteIds();
    // parts in the order given, each part's own catalog order (main: book 2 first)
    expect(src.catalogBookOrder(), [2, 1, ab, ub, unb]);
    expect(await src.bookTitles(), {1: 'main one', 2: 'main two', ab: 'attached one', ub: 'user one',
      unb: '${SeforimSqlDb.notesTitlePrefix} user one'});
    expect(src.lineTexts([1, a1, u1, un, compositeLineId(9, 1), compositeLineId(3, 99)]),
        {1: 'omega main first', a1: 'omega attached first', u1: 'omega user first', un: 'omega user note'});
    expect(src.lineLocations([3, a2, un]),
        {3: (bookId: 2, lineIndex: 0), a2: (bookId: ab, lineIndex: 1), un: (bookId: unb, lineIndex: 0)});
    expect(src.heRefs([2, a1, un]), {2: 'ref 2', a1: 'ref 1', un: 'ref 2'});
    // sections: the same TOC id 5 in two databases stays two sections
    expect(src.sectionsOf([1, 2, a1, a2]), {1: 5, 2: 5, a1: compositeSectionId(3, 5)});
    final sn = (await src.snippetTexts([a2, un], [u2]));
    expect(sn.keys.toSet(), {a2, un, u2});
    expect((sn[a2]!.lineId, sn[a2]!.text, sn[a2]!.before), (a2, 'plain attached second', ''));
    expect((sn[u2]!.lineId, sn[u2]!.before), (u2, 'omega user first'));
    expect(src.bookLineCount(ab), 2);
    expect(src.bookLineCount(unb), 1);
    expect(src.bookLineCount(compositeBookId(9, 1)), 0);
    expect(src.bookLineCounts(), {1: 2, 2: 1, ab: 2, ub: 2, unb: 1});
    final feed = [for (final b in src.catalogBookOrder()) ...src.bookLines(b)];
    expect([for (final l in feed) l.id], [3, 1, 2, a1, a2, u1, u2, un]);
    expect([for (final l in feed) l.bookId], [2, 1, 1, ab, ab, ub, ub, unb]);
    expect(feed[3].tocEntryId, compositeSectionId(3, 5));
    expect(feed[4].tocEntryId, 0);
    expect(noteSourceOf(feed.last.id)!.sourceLineId, u2);
    expect(src.bookContentHashes(), {1: 10, 2: 20, ab: 30, ub: 40});
    expect(src.fingerprint(), startsWith('composite:0='));
    expect(src.fingerprint(), contains(';3='));
    expect(src.unreadableLineIds, isEmpty);
    src.close();
    src.close(); // idempotent
  });

  test('a part answering with Futures: the composite answers with a Future', () async {
    final src = CompositeSeforimDataSource(
        [CompositePart(0, SeforimDb.open(mainDb)), CompositePart(4, _Async(SeforimDb.open(attachedDb)))]);
    final a1 = compositeLineId(4, 1);
    final texts = src.lineTexts([1, a1]);
    expect(texts, isA<Future>());
    expect(await texts, {1: 'omega main first', a1: 'omega attached first'});
    expect(src.lineTexts([1]), isNot(isA<Future>())); // only the synchronous part asked
    expect((await src.bookTitles())[compositeBookId(4, 1)], 'attached one');
    src.close();
  });

  test('one index over every part: build, search, per-book update of an attached database', () async {
    final idx = '${tmp.path}/idx';
    final opener = CompositeSeforimDataSource.opener([
      (slot: 0, open: SeforimDb.opener(mainDb)),
      (slot: 3, open: SeforimDb.opener(attachedDb)),
      (slot: 7, open: SeforimDb.opener(userDb)),
    ]);
    final progress = await SeforimLibrary.buildOrUpdateIndex(opener, idx, nativePath: native).toList();
    expect(progress.last.stage, IndexBuildStage.done);
    expect(progress.last.done, 8);

    Future<List<SearchHit>> search(SeforimLibrary lib, String q) async =>
        (await searchRows(lib, SearchOptions(terms: ftsTerms(q)))).$2;

    var lib = await SeforimLibrary.open(idx, source: opener(), opener: opener, closeSource: true, nativePath: native);
    try {
      final hits = await search(lib, 'omega');
      expect([for (final h in hits) h.lineId],
          [3, 1, compositeLineId(3, 1), compositeLineId(7, 1), compositeLineId(7, noteLineId(2, 0))]);
      expect([for (final h in hits) h.bookTitle],
          ['main two', 'main one', 'attached one', 'user one', '${SeforimSqlDb.notesTitlePrefix} user one']);
      expect([for (final h in hits) h.text],
          ['omega main third', 'omega main first', 'omega attached first', 'omega user first', 'omega user note']);
      expect(hits[2].bookId, compositeBookId(3, 1));
      final c = await lib.counts(SearchOptions(terms: ftsTerms('omega')));
      expect(c.total, 5);
      expect(c.byBook[compositeBookId(3, 1)], 1);
    } finally {
      await lib.close();
    }

    // the attached database changes one book: the per-book update, not a rebuild
    final w = sqlite3.open(attachedDb);
    w.execute("UPDATE line SET content = 'sigma attached first' WHERE id = 1");
    w.execute('UPDATE book SET contentHash = 31 WHERE id = 1');
    w.close();
    final again = await SeforimLibrary.buildOrUpdateIndex(opener, idx, nativePath: native).toList();
    expect(again.first.stage, IndexBuildStage.updating);
    expect(again.last.stage, IndexBuildStage.done);
    lib = await SeforimLibrary.open(idx, source: opener(), opener: opener, closeSource: true, nativePath: native);
    try {
      expect([for (final h in await search(lib, 'sigma')) h.lineId], [compositeLineId(3, 1)]);
      expect((await search(lib, 'omega')).length, 4);
      expect([for (final h in await search(lib, 'plain')) h.lineId], [2, compositeLineId(3, 2), compositeLineId(7, 2)]);
    } finally {
      await lib.close();
    }
  });
}

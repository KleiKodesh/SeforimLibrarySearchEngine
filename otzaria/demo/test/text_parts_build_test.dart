// Lines built of parts in the host's index build (roadmap G13): with
// IndexOptions.textParts the build feeds each line with its footnotes as its
// parts (no notes-book lines), the per-book update does the same, and every
// text the library gives back is the line joined with its notes.
import 'dart:io';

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

const _inline = 'iota<sup class="footnote-marker">1</sup><i class="footnote">held inline</i>';
const _inSup = 'rho<sup class="footnote-marker"><i class="footnote">in sup</i></sup>';

/// Book 1 (lines 1..4) and book 2 (line 5); notes on lines 1 (two), 3, 4 and 5.
void _createDb(String path) {
  final w = sqlite3.open(path);
  w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
      'orderIndex INTEGER)');
  w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
      'contentHash INTEGER)');
  w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
      'heRef TEXT, tocEntryId INTEGER)');
  w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
  w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 10)");
  w.execute("INSERT INTO book VALUES (2, 1, 'two', 2, 20)");
  for (final (id, book, index, text) in [
    (1, 1, 0, 'alpha beta'),
    (2, 1, 1, 'alpha plain'),
    (3, 1, 2, _inline),
    (4, 1, 3, _inSup),
    (5, 2, 0, 'omega'),
  ]) {
    w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, NULL)', [id, book, index, text, 'ref $id']);
  }
  w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
      'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
  for (final (line, index, body) in [
    (1, 1, 'delta second'),
    (1, 0, 'gamma first'),
    (3, 0, 'kappa'),
    (4, 0, 'sigma'),
    (5, 0, 'zeta'),
  ]) {
    w.execute('INSERT INTO line_note VALUES (?, ?, 0, 1, ?)', [line, index, body]);
  }
  w.close();
}

void main() {
  late Directory tmp;
  late String dbPath;
  final native = _nativePath();

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_text_parts_build_');
    dbPath = '${tmp.path}/seforim.db';
    _createDb(dbPath);
  });
  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  Future<List<SearchHit>> search(SeforimLibrary lib, String q) async =>
      [for (final p in await lib.search(SearchOptions(terms: ftsTerms(q))).toList()) ...p.results];

  test('the parts rule: notes in noteIndex order, none for a line holding a body inline', () {
    expect(lineNoteParts('a', ['x', 'y']), ['x', 'y']);
    expect(lineNoteParts('a', const []), isNull);
    expect(lineNoteParts('a', null), isNull);
    expect(lineHoldsFootnoteBody(_inline), isTrue);
    expect(lineNoteParts(_inline, ['kappa']), isNull);
    expect(lineHoldsFootnoteBody(_inSup), isFalse); // a body inside a sup does not count
    expect(lineHoldsFootnoteBody('a <i class="footnote">open'), isFalse); // no closing tag
    expect(feedsBook(notesBookId(1), true), isFalse);
    expect(feedsBook(notesBookId(1), false), isTrue);
  });

  test('build: each line with its notes as one document, read back joined', () async {
    final idx = '${tmp.path}/parts';
    const options = IndexOptions(textParts: true);
    expect(SeforimIndexBuilder.needsBuild(idx, options: options), isTrue);
    final progress =
        await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, options: options, nativePath: native)
            .toList();
    expect(progress.last.stage, IndexBuildStage.done);
    expect(progress.last.done, 5); // the 5 lines, no notes-book lines
    expect(SeforimIndexBuilder.needsBuild(idx, options: options), isFalse);
    expect(SeforimIndexBuilder.needsBuild(idx, options: const IndexOptions()), isTrue);

    final joined = joinLineParts('alpha beta', ['gamma first', 'delta second']);
    final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(dbPath), closeSource: true, nativePath: native);
    try {
      expect((await lib.worker.info()).textParts, isTrue);
      // a note's word finds its line (no virtual notes line), the text is the joined one
      final gamma = await search(lib, 'gamma');
      expect([for (final h in gamma) h.lineId], [1]);
      expect(gamma.single.text, joined);
      final m = gamma.single.snippet!.marks.first;
      expect(joined.substring(m.start, m.start + m.length), 'gamma');
      // the line's words and its notes' together (all words), counted once
      expect([for (final h in await search(lib, 'beta delta')) h.lineId], [1]);
      expect([for (final h in await search(lib, 'alpha')) h.lineId], [1, 2]);
      expect((await lib.counts(SearchOptions(terms: ftsTerms('alpha')))).total, 2);
      // no phrase across two parts
      expect(await search(lib, '"beta gamma"'), isEmpty);
      expect([for (final h in await search(lib, '"gamma first"')) h.lineId], [1]);
      // a line already holding its body inline is left alone (Otzaria's rule)
      expect(await search(lib, 'kappa'), isEmpty);
      expect([for (final h in await search(lib, 'iota')) h.text], [_inline]);
      expect([for (final h in await search(lib, 'sigma')) h.text], [joinLineParts(_inSup, ['sigma'])]);
      expect([for (final h in await search(lib, 'zeta')) (h.lineId, h.bookId)], [(5, 2)]);
      // the readers a host calls give back the same joined texts
      expect((await lib.snippetTexts([1, 2], const []))[1]!.text, joined);
      expect((await lib.snippetTexts([1, 2], const []))[2]!.text, 'alpha plain');
      expect(await lib.withNotes({3: _inline, 5: 'omega'}), {3: _inline, 5: joinLineParts('omega', ['zeta'])});
    } finally {
      await lib.close();
    }

    // the synchronous readers (completeCounts and the demo)
    final db = SeforimDb.open(dbPath);
    try {
      expect(db.lineNotes([1, 2, 5, notesBookId(1)]), {
        1: ['gamma first', 'delta second'],
        5: ['zeta'],
      });
      expect(db.lineTextsWithNotes([1, 2]), {1: joined, 2: 'alpha plain'});
      expect(db.snippetTextsWithNotes([1], const [])[1]!.text, joined);
    } finally {
      db.close();
    }
  });

  test('without textParts the notes stay a notes book', () async {
    final idx = '${tmp.path}/plain';
    final progress = await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, nativePath: native).toList();
    expect(progress.last.done, 10);
    final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(dbPath), closeSource: true, nativePath: native);
    try {
      final gamma = await search(lib, 'gamma');
      expect([for (final h in gamma) h.lineId], [noteLineId(1, 0)]);
      expect(gamma.single.text, 'gamma first');
      expect(await search(lib, 'beta delta'), isEmpty);
      expect([for (final h in await search(lib, 'alpha')) h.text], ['alpha beta', 'alpha plain']);
    } finally {
      await lib.close();
    }
  });

  test('per-book update of an index of parts: a changed note re-indexed on its line', () async {
    final path = '${tmp.path}/update.db';
    File(dbPath).copySync(path);
    final idx = '${tmp.path}/update';
    const options = IndexOptions(textParts: true);
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native).toList();
    // record the per-book hashes (the first update after a build adopts them)
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native).toList();
    final w = sqlite3.open(path);
    w.execute("UPDATE line_note SET body = 'lambda' WHERE lineId = 5");
    w.execute("INSERT INTO line_note VALUES (2, 0, 0, 1, 'mu')");
    w.execute('UPDATE book SET contentHash = 11 WHERE id = 1');
    w.execute('UPDATE book SET contentHash = 21 WHERE id = 2');
    w.close();
    final again =
        await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native)
            .toList();
    expect(again.first.stage, IndexBuildStage.updating);
    expect(again.last.stage, IndexBuildStage.done);
    final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(path), closeSource: true, nativePath: native);
    try {
      expect([for (final h in await search(lib, 'lambda')) h.lineId], [5]);
      expect(await search(lib, 'zeta'), isEmpty);
      expect([for (final h in await search(lib, 'mu')) h.text], [joinLineParts('alpha plain', ['mu'])]);
      expect([for (final h in await search(lib, 'gamma')) h.lineId], [1]);
      expect((await lib.worker.info()).numLines, 5);
    } finally {
      await lib.close();
    }
  });

  test('composite source: notes per line under composite ids', () {
    final c = CompositeSeforimDataSource([CompositePart(0, SeforimDb.open(dbPath)), CompositePart(2, SeforimDb.open(dbPath))]);
    try {
      expect(c.lineNotes([1, compositeLineId(2, 5)]), {
        1: ['gamma first', 'delta second'],
        compositeLineId(2, 5): ['zeta'],
      });
      final docs = bookLineDocuments(c, compositeBookId(2, 1), 7, textParts: true).toList();
      expect([for (final d in docs) d.lineId], [for (final l in [1, 2, 3, 4]) compositeLineId(2, l)]);
      expect([for (final d in docs) d.position], [7, 8, 9, 10]);
      expect([for (final d in docs) d.parts], [
        ['gamma first', 'delta second'],
        null,
        null,
        ['sigma'],
      ]);
      expect(bookLineDocuments(c, notesBookId(compositeBookId(2, 1)), 0, textParts: true), isEmpty);
    } finally {
      c.close();
    }
  });
}

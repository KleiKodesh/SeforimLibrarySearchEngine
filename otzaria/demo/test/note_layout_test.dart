// Footnotes laid out as Otzaria 7.6.2 indexes them (roadmap G13, the one
// layout of an index of lines of parts): the line_note bodies put back by Otzaria's rule
// (rehydrateLineNotes), then every footnote marker and body cut out of the
// line into parts, one per run of adjacent ones (otzariaNoteParts); built,
// searched and read back.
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

const _m = '<sup class="footnote-marker">';
const _i = '<i class="footnote">';

/// Book 1: a marker inside a phrase with its note at its charPos (line 1), a
/// marker without a note (line 2), a line without footnotes (line 3); book 2:
/// two notes at one place (line 4).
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
    (1, 1, 0, 'alpha${_m}1</sup> beta'),
    (2, 1, 1, 'kappa${_m}7</sup> lambda'),
    (3, 1, 2, 'alpha plain'),
    (4, 2, 0, 'omega'),
  ]) {
    w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, NULL)', [id, book, index, text, 'ref $id']);
  }
  w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
      'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
  for (final (line, index, charPos, marker, body) in [
    (1, 0, 6, 1, 'gamma first'),
    (4, 0, 5, 0, 'zeta first'),
    (4, 1, 5, 0, 'theta second'),
  ]) {
    w.execute('INSERT INTO line_note VALUES (?, ?, ?, ?, ?)', [line, index, charPos, marker, body]);
  }
  w.close();
}

void main() {
  group('rehydrateLineNotes (Otzaria 7.6.2 inline_notes)', () {
    LineNote n(int at, bool marker, String body) => LineNote(at, marker, body);

    test('a body after its marker, one without a marker or charPos at the end', () {
      final line = 'a${_m}1</sup> b${_m}2</sup> c';
      expect(rehydrateLineNotes(line, [n(-1, true, 'first'), n(-1, false, 'extra'), n(-1, true, 'second')]),
          'a${_m}1</sup>${_i}first</i> b${_m}2</sup>${_i}second</i> c${_i}extra</i>');
      expect(rehydrateLineNotes(line, const []), isNull);
    });

    test('at its charPos: visible UTF-16 units, past inline closings, never inside a sup', () {
      final line = 'ab${_m}1</sup> <b>cd</b> ef';
      expect(rehydrateLineNotes(line, [n(3, true, 'x'), n(6, false, 'y')]),
          'ab${_m}1</sup>${_i}x</i> <b>cd</b>${_i}y</i> ef');
      // an entity is one unit; two bodies at one place keep their order
      expect(rehydrateLineNotes('x&amp;y', [n(2, false, 'p'), n(2, false, 'q')]), 'x&amp;${_i}p</i>${_i}q</i>y');
      // past the end: at the end; a closing block tag is not crossed
      expect(rehydrateLineNotes('ab', [n(99, false, 'z')]), 'ab${_i}z</i>');
      expect(rehydrateLineNotes('<p><b>ab</b></p>cd', [n(2, false, 'z')]), '<p><b>ab</b>${_i}z</i></p>cd');
      // a charPos inside a sup goes past the sup
      expect(rehydrateLineNotes('a${_m}12</sup> b', [n(2, true, 'z')]), 'a${_m}12</sup>${_i}z</i> b');
    });

    test('a line already holding a body outside a sup is left alone', () {
      expect(rehydrateLineNotes('a${_i}held</i>', [n(0, false, 'x')]), isNull);
      expect(rehydrateLineNotes('a<sup>1${_i}in sup</i></sup>', [n(-1, false, 'x')]),
          'a<sup>1${_i}in sup</i></sup>${_i}x</i>');
    });
  });

  group('otzariaNoteParts (Otzaria 7.6.2 note_spans / note_positions)', () {
    test('markers and bodies leave the line; adjacent ones are one part', () {
      final (text, parts) = otzariaNoteParts('alpha${_m}1</sup> beta', [const LineNote(6, true, 'gamma first')]);
      expect(text, 'alpha$_m </sup>$_i </i> beta');
      expect(parts, ['1 gamma first']);
      // a word between two markers: two parts
      expect(otzariaNoteParts('a${_m}1</sup> b ${_m}2</sup>', null).$2, ['1', '2']);
      // punctuation only between them: one part
      expect(otzariaNoteParts('a${_m}1</sup>, ${_m}2</sup> b', null).$2, ['1 2']);
      // a line with no footnote markup is unchanged, without parts
      expect(otzariaNoteParts('alpha plain', null), ('alpha plain', null));
      // a marker of another class, or a body inside a sup, is no cut
      expect(otzariaNoteParts('a<sup class="x">1</sup> b', null).$2, isNull);
      expect(otzariaNoteParts('a<sup>1${_i}in</i></sup> b', null).$2, isNull);
    });
  });

  group('an index of lines of parts (Otzaria\'s footnote layout)', () {
    late Directory tmp;
    late String dbPath;
    final native = _nativePath();
    const options = IndexOptions(textParts: true);

    setUpAll(() {
      SeforimNative.load(native);
      tmp = Directory.systemTemp.createTempSync('se_dart_note_layout_');
      dbPath = '${tmp.path}/seforim.db';
      _createDb(dbPath);
    });
    tearDownAll(() {
      try {
        tmp.deleteSync(recursive: true);
      } catch (_) {}
    });

    Future<List<SearchHit>> search(SeforimLibrary lib, String q) async =>
        (await searchRows(lib, SearchOptions(terms: ftsTerms(q)))).$2;

    test('build, search across a marker, read back the laid-out text', () async {
      final idx = '${tmp.path}/otzaria';
      expect(SeforimIndexBuilder.needsBuild(idx, options: options), isTrue);
      final progress =
          await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, options: options, nativePath: native)
              .toList();
      expect(progress.last.stage, IndexBuildStage.done);
      expect(progress.last.done, 4);
      expect(SeforimIndexBuilder.needsBuild(idx, options: options), isFalse);
      expect(SeforimIndexBuilder.needsBuild(idx, options: const IndexOptions()), isTrue);

      final line1 = otzariaNoteLayout('alpha${_m}1</sup> beta', [const LineNote(6, true, 'gamma first')]);
      final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(dbPath), opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
      try {
        final info = await lib.worker.info();
        expect((info.textParts, info.oldNoteLayout), (true, false));
        expect(info.payload, contains(noteLayoutPayload));
        // the words around a marker are adjacent (Otzaria's body positions)
        final phrase = await search(lib, '"alpha beta"');
        expect([for (final h in phrase) h.lineId], [1]);
        expect(phrase.single.text, line1);
        expect([for (final h in await search(lib, '"kappa lambda"')) h.lineId], [2]);
        // a marker's number and its note are one part, still the line's words
        expect([for (final h in await search(lib, '"1 gamma"')) h.lineId], [1]);
        expect([for (final h in await search(lib, '7')) h.lineId], [2]);
        expect([for (final h in await search(lib, 'beta gamma')) h.lineId], [1]);
        expect(await search(lib, '"beta gamma"'), isEmpty);
        // two bodies at one place: one part (a phrase runs from one into the other)
        expect([for (final h in await search(lib, '"first theta"')) h.lineId], [4]);
        expect((await lib.snippetTexts([1, 3], const []))[3]!.text, 'alpha plain');
        expect(await lib.withNotes({2: 'kappa${_m}7</sup> lambda'}), {2: otzariaNoteLayout('kappa${_m}7</sup> lambda', null)});
      } finally {
        await lib.close();
      }

      // the synchronous readers (completeCounts and the demo)
      final db = SeforimDb.open(dbPath);
      try {
        expect([for (final r in db.lineNoteRows([1, 3])[1]!) (r.charPos, r.hasMarker, r.body)], [(6, true, 'gamma first')]);
        expect(db.lineTextsWithNotes([1, 3]), {1: line1, 3: 'alpha plain'});
        expect(db.snippetTextsWithNotes([1], const [])[1]!.text, line1);
      } finally {
        db.close();
      }
    });

    test('an index of the removed appended layout is rebuilt', () async {
      final idx = '${tmp.path}/appended';
      await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, options: options, nativePath: native)
          .toList();
      // what an index built with the appended layout records: lines of parts,
      // no note_layout in its payload
      final index = SeforimIndex.open(idx);
      try {
        final payload = index.info().payload!;
        expect(payload, contains(',$noteLayoutPayload'));
        final w = index.openWriter();
        w.commit(payload.replaceFirst(',$noteLayoutPayload', ''));
        w.close();
        expect(index.info().oldNoteLayout, isTrue);
      } finally {
        index.close();
      }
      expect(SeforimIndexBuilder.needsBuild(idx), isTrue);
      expect(SeforimIndexBuilder.needsBuild(idx, options: options), isTrue);
      final plain = SeforimDb.open(dbPath);
      try {
        await expectLater(SeforimLibrary.open(idx, source: plain, opener: SeforimDb.opener(dbPath), nativePath: native), throwsA(isA<StateError>()));
      } finally {
        plain.close();
      }
      final again =
          await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), idx, options: options, nativePath: native)
              .toList();
      expect(again.last.stage, IndexBuildStage.done);
      expect(SeforimIndexBuilder.needsBuild(idx, options: options), isFalse);
      final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(dbPath), opener: SeforimDb.opener(dbPath), closeSource: true, nativePath: native);
      try {
        expect([for (final h in await search(lib, '"alpha beta"')) h.lineId], [1]);
      } finally {
        await lib.close();
      }
    });

    test('per-book update keeps the layout', () async {
      final path = '${tmp.path}/update.db';
      File(dbPath).copySync(path);
      final idx = '${tmp.path}/update';
      await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native).toList();
      await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native).toList();
      final w = sqlite3.open(path);
      w.execute("UPDATE line SET content = 'kappa${_m}8</sup> mu' WHERE id = 2");
      w.execute('UPDATE book SET contentHash = 11 WHERE id = 1');
      w.close();
      final again =
          await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(path), idx, options: options, nativePath: native)
              .toList();
      expect(again.first.stage, IndexBuildStage.updating);
      final lib = await SeforimLibrary.open(idx, source: SeforimDb.open(path), opener: SeforimDb.opener(path), closeSource: true, nativePath: native);
      try {
        expect((await lib.worker.info()).oldNoteLayout, isFalse);
        expect([for (final h in await search(lib, '"kappa mu"')) h.lineId], [2]);
        expect([for (final h in await search(lib, '"alpha beta"')) h.lineId], [1]);
      } finally {
        await lib.close();
      }
    });
  });
}

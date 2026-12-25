// Roadmap G11: the ready-made sqlite side needs no system libzstd. seforim.db's zstd
// frames decode through the engine's own zstd (C ABI se_zstd_*) by default; a host
// plugs in its own zstd (a library with zstd's C API, e.g. Otzaria's
// package:zstandard_native, or any ZstdFrameDecoder) and its own sqlite open, on the
// caller's isolate and on an index build's isolate. Runs on Linux, Windows and macOS
// (push-checks sss-bindings), with no libzstd on the library path required.
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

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

// Two zstd dictionaries (ids 4242 and 4343, trained on Latin word samples) and frames
// compressed with them (python zstandard 0.26; content size and dictionary id written).
const _dict4242 =
    'N6Qw7JIQAAAmENhKkg4MwzAMg9uLsREjt3yMc/licI4QQggh5BXJcWuttdZaawNTAChIeMh0kuILAAAEAEQKODBfKZQFYxIjBgAAAAAAAAAAAAAAAAAAAAAAAETT5qoNRAAAAAAAAAAAAAAAAAABAAAABAAAAAgAAAAgYWxwaGEgYmV0YSBldGEgbnUgb21pY3JvbiBwaSB0aGV0YSBvbWljcm9uIG11IHVwc2lsb24gbGluZSAxNCBnYW1tYSB1cHNpbG9uIGFscGhhIGFscGhhIGdhbW1hIGlvdGEgZXBzaWxvbiByaG8gIHNpZ21hIGxhbWJkYSBudSBiZXRhIGlvdGEgdXBzaWxvbiBlcHNpbG9uIHNpZ21hIHJhdSBlcHNpbG9uIGdhbW1hIGJldGEgcmhvIGFscGhhIHJobyBsYW1iZGEgbGluZSAxMHBzaWxvbiBrYXBwYSB4aSB1cHNpbG9uIGRlbHRhIGVwc2lsb24gemV0YSBldGEgdGF1ZXRhIHRhdSBsYW1iZGEgZXBzaWxvbiBsYW1iZGEgcmhvIHNpZ21hIHRoZXRhIGxpbmVwc2lsb24gdGhldGEgYWxwaGEgdGF1IGV0YSB6ZXRhIGthcHBhIG11IGRlbHRhIGFscGV0YSBkZWx0YSBzaWdtYSBhbHBoYSB4aSBnYW0=';
const _dict4343 =
    'N6Qw7PcQAAAmENhKkg4MwzAMg9uLsREjt3yMc/licI4QQggh5BXJcWuttdZaawNTAChIeMh0kuILAAAEAEQKODBfKZQFYxIjBgAAAAAAAAAAAAAAAAAAAAAAAETT5qoNRAAAAAAAAAAAAAAAAAABAAAABAAAAAgAAAAgYWxwaGEgYmV0YSBldGEgbnUgb21pY3JvbiBwaSB0aGV0YSBvbWljcm9uIG11IHVwc2lsb24gbGluZSAxNCBnYW1tYSB1cHNpbG9uIGFscGhhIGFscGhhIGdhbW1hIGlvdGEgZXBzaWxvbiByaG8gIHNpZ21hIGxhbWJkYSBudSBiZXRhIGlvdGEgdXBzaWxvbiBlcHNpbG9uIHNpZ21hIHJhdSBlcHNpbG9uIGdhbW1hIGJldGEgcmhvIGFscGhhIHJobyBsYW1iZGEgbGluZSAxMHBzaWxvbiBrYXBwYSB4aSB1cHNpbG9uIGRlbHRhIGVwc2lsb24gemV0YSBldGEgdGF1ZXRhIHRhdSBsYW1iZGEgZXBzaWxvbiBsYW1iZGEgcmhvIHNpZ21hIHRoZXRhIGxpbmVwc2lsb24gdGhldGEgYWxwaGEgdGF1IGV0YSB6ZXRhIGthcHBhIG11IGRlbHRhIGFscGV0YSBkZWx0YSBzaWdtYSBhbHBoYSB4aSBnYW0=';
const _text1 = 'alpha beta gamma delta epsilon zeta eta theta omega one';
const _text2 = 'שלום omega lambda mu nu xi omicron pi rho sigma two';
const _frame1With4242 = 'KLUv/SKSEDetAACTgAG6LtUTtLkEfAADA1yiqkPE6hY=';
const _frame2With4242 = 'KLUv/SKSEDcVAQCY16nXnNeV150gb21lZ211eGl3bwT8D0XlE8maRkgSrPwB';
const _frame1With4343 = 'KLUv/SL3EDetAACTgAG6LtUTtLkEfAADA1yiqkPE6hY=';

Uint8List _b(String b64) => base64.decode(b64);

// The host's plug-ins: top-level functions, so they go to an index build's isolate.
var hostOpens = 0, hostDecodes = 0;

Database _hostOpen(String path) {
  hostOpens++;
  return sqlite3.open(path, mode: OpenMode.readOnly);
}

/// A host decoder (here over the engine's, counting what it decodes).
class _CountingDecoder implements ZstdFrameDecoder {
  _CountingDecoder(this.inner);
  final ZstdFrameDecoder inner;
  @override
  Uint8List decode(Uint8List frame) {
    hostDecodes++;
    return inner.decode(frame);
  }

  @override
  void close() => inner.close();
}

ZstdFrameDecoder _hostZstd(List<Uint8List> dictionaries, {List<Uint8List> Function()? reload}) =>
    _CountingDecoder(EngineZstdDecoder(dictionaries, reload: reload));

/// A library with zstd's C API as a host has one (Otzaria: zstandard_native's); here a
/// libzstd if the machine has one, only to show the plug (null: none on this machine).
DynamicLibrary? _someZstdLibrary() {
  for (final c in Platform.isWindows
      ? ['libzstd.dll', r'C:\Program Files\Git\mingw64\bin\libzstd.dll']
      : Platform.isMacOS
          ? ['libzstd.1.dylib', '/opt/homebrew/lib/libzstd.dylib', '/usr/local/lib/libzstd.dylib']
          : ['libzstd.so.1', 'libzstd.so']) {
    try {
      return DynamicLibrary.open(c);
    } catch (_) {}
  }
  return null;
}

DynamicLibrary _openSomeZstdLibrary() => _someZstdLibrary()!;

void main() {
  late Directory tmp;
  late String dbPath;
  final native = _nativePath();

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_zstd_');
    dbPath = '${tmp.path}/seforim.db';
    // schema 6: line_content holds zstd frames (BLOB, and one base64 TEXT as old Otzaria rows)
    final w = sqlite3.open(dbPath);
    w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
        'orderIndex INTEGER)');
    w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
        'contentHash INTEGER)');
    w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, heRef TEXT, '
        'tocEntryId INTEGER)');
    w.execute('CREATE TABLE line_content (id INTEGER PRIMARY KEY, content)');
    w.execute('CREATE TABLE zstd_dict (id INTEGER PRIMARY KEY, dict BLOB)');
    w.execute('INSERT INTO zstd_dict (dict) VALUES (?)', [_b(_dict4242)]);
    w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
    w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 7)");
    for (var i = 1; i <= 3; i++) {
      w.execute("INSERT INTO line VALUES (?, 1, ?, 'ref', NULL)", [i, i - 1]);
    }
    w.execute('INSERT INTO line_content VALUES (1, ?)', [_b(_frame1With4242)]);
    w.execute('INSERT INTO line_content VALUES (2, ?)', [_frame2With4242]); // base64 text
    w.execute("INSERT INTO line_content VALUES (3, 'plain text line')");
    w.close();
  });

  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  test('engine decoder: frames of each dictionary, reload once, errors as FormatException', () {
    var reloads = 0;
    final dec = EngineZstdDecoder([_b(_dict4242)], reload: () {
      reloads++;
      return [_b(_dict4242), _b(_dict4343)];
    });
    expect(utf8.decode(dec.decode(_b(_frame1With4242))), _text1);
    expect(utf8.decode(dec.decode(_b(_frame2With4242))), _text2);
    expect(reloads, 0);
    expect(utf8.decode(dec.decode(_b(_frame1With4343))), _text1); // 4343 came with the reload
    expect(reloads, 1);
    // a frame of an unknown dictionary: reloads once more, then fails
    final unknown = Uint8List.fromList(_b(_frame1With4343));
    unknown[5] = 0x00; // dictionary id 4343 (0x10F7) -> 0x1000 (the two-byte id at offset 5: single segment)
    expect(() => dec.decode(unknown), throwsFormatException);
    expect(reloads, 2);
    // corrupt data with a known dictionary
    final corrupt = Uint8List.fromList(_b(_frame1With4242));
    for (var i = 10; i < corrupt.length; i++) {
      corrupt[i] ^= 0x5a;
    }
    expect(() => dec.decode(corrupt), throwsFormatException);
    expect(() => dec.decode(Uint8List.fromList([1, 2, 3, 4, 5, 6])), throwsFormatException);
    // the decoder is still good after errors
    expect(utf8.decode(dec.decode(_b(_frame2With4242))), _text2);
    dec.close();
    dec.close();
    expect(() => dec.decode(_b(_frame1With4242)), throwsStateError);
    expect(() => EngineZstdDecoder([Uint8List.fromList(List.filled(16, 7))]), throwsFormatException);
  });

  test('seforim.db opens with the engine zstd by default: no system library', () {
    final db = SeforimDb.open(dbPath);
    try {
      if (Platform.environment['ZSTD_LIB'] == null) {
        expect((db.connection as SqliteSeforimConnection).decoder, isA<EngineZstdDecoder>());
      }
      expect(db.lineTexts([1, 2, 3]), {1: _text1, 2: _text2, 3: 'plain text line'});
      expect(db.unreadableLineIds, isEmpty);
    } finally {
      db.close();
    }
  });

  test("the host's own zstd and sqlite open, here and on the build isolate", () async {
    hostOpens = 0;
    hostDecodes = 0;
    final db = SeforimDb.open(dbPath, zstd: _hostZstd, openDatabase: _hostOpen);
    try {
      expect((db.connection as SqliteSeforimConnection).decoder, isA<_CountingDecoder>());
      expect(db.lineTexts([1, 2]), {1: _text1, 2: _text2});
      expect(hostOpens, 1);
      expect(hostDecodes, 2);
    } finally {
      db.close();
    }

    // the same plug-ins go with the opener to the index build's isolate
    final idx = '${tmp.path}/idx';
    final opener = SeforimDb.opener(dbPath, zstd: _hostZstd, openDatabase: _hostOpen);
    final progress = await SeforimLibrary.buildOrUpdateIndex(opener, idx, nativePath: native).toList();
    expect(progress.last.stage, IndexBuildStage.done);
    expect(progress.last.done, 3);
    final lib = await openSeforimLibrary(idx, dbPath: dbPath, nativePath: native, zstd: _hostZstd, openDatabase: _hostOpen);
    try {
      final hits = (await searchRows(lib, SearchOptions(terms: ftsTerms('omega')))).$2;
      expect([for (final h in hits) h.text], [_text1, _text2]);
      expect(hostDecodes, greaterThanOrEqualTo(4));
    } finally {
      await lib.close();
    }
  });

  test("a library with zstd's C API as the host's zstd (Otzaria: zstandard_native)", () {
    if (_someZstdLibrary() == null) {
      markTestSkipped('no library with the zstd C API on this machine');
      return;
    }
    final db = SeforimDb.open(dbPath, zstd: ZstdDecoders.library(_openSomeZstdLibrary));
    try {
      expect((db.connection as SqliteSeforimConnection).decoder, isA<ZstdDictDecoder>());
      expect(db.lineTexts([1, 2]), {1: _text1, 2: _text2});
    } finally {
      db.close();
    }
  });
}

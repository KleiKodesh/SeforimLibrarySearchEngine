import 'dart:io';
import 'dart:typed_data';

import 'package:otzaria_search/seforim_db.dart';
import 'package:sqlite3/sqlite3.dart';

import 'zstd.dart';

/// Default DB path resolution (see repo CLAUDE.md): Otzaria, then Zayit.
/// (The KitveiHakodesh registry key is Windows/C#-only and skipped here.)
String? defaultDbPath() {
  final appData = Platform.environment['APPDATA'] ??
      (Platform.environment['HOME'] != null ? '${Platform.environment['HOME']}/.local/share' : null);
  if (appData == null) return null;
  for (final p in [
    '$appData/otzaria/books/seforim.db',
    '$appData/io.github.kdroidfilter.seforimapp/databases/seforim.db',
  ]) {
    if (File(p).existsSync()) return p;
  }
  return null;
}

/// Opens a database file with the HOST's own sqlite (its package:sqlite3
/// setup, e.g. Otzaria's hardened read-only open of an attached database).
/// Goes with an opener to an index build's isolate: a top-level or static
/// function.
typedef SqliteDatabaseOpener = Database Function(String path);

/// A package:sqlite3 [SqlReadConnection]: prepared statements kept by SQL
/// text (bounded), closed with the connection.
class SqliteReadConnection implements SqlReadConnection {
  SqliteReadConnection(this.db);

  /// Opens [path] read-only ([openDatabase]: the host's own open instead).
  SqliteReadConnection.open(String path, {SqliteDatabaseOpener? openDatabase})
      : db = openDatabase != null ? openDatabase(path) : sqlite3.open(path, mode: OpenMode.readOnly);

  final Database db;
  final _statements = <String, PreparedStatement>{};
  bool _closed = false;

  @override
  List<List<Object?>> select(String sql, [List<Object?> params = const []]) {
    if (_statements.length >= 64 && !_statements.containsKey(sql)) {
      // IN-lists of every remainder size: bound the cache
      for (final stmt in _statements.values) {
        stmt.close();
      }
      _statements.clear();
    }
    final stmt = _statements[sql] ??= db.prepare(sql);
    try {
      return stmt.select(params).rows;
    } catch (_) {
      // a value package:sqlite3 cannot decode leaves the statement in the middle
      // of its rows, holding the file's read lock: closed, it lets go
      _statements.remove(sql);
      stmt.close();
      rethrow;
    }
  }

  @override
  void execute(String sql) => db.execute(sql);

  @override
  void close() {
    if (_closed) return;
    _closed = true;
    for (final stmt in _statements.values) {
      stmt.close();
    }
    _statements.clear();
    db.close();
  }
}

/// The ready-made [SeforimSqlConnection]: package:sqlite3, read-only, and a
/// zstd decoder ([zstd.dart]) made at open when the DB has dictionaries.
///
/// No system library is needed: zstd is the engine's own by default
/// ([ZstdDecoders.engine]). The host may plug in its own zstd ([zstd], e.g.
/// [ZstdDecoders.library] over package:zstandard_native) and its own sqlite
/// open ([openDatabase]). [zstdLib] (a libzstd file, as before) or the
/// `ZSTD_LIB` environment variable picks [ZstdDecoders.system] when [zstd]
/// is not given.
class SqliteSeforimConnection extends SqliteReadConnection implements SeforimSqlConnection {
  SqliteSeforimConnection.open(super.path, {this.zstdLib, this.zstd, super.openDatabase}) : super.open() {
    try {
      db.execute('PRAGMA cache_size=-65536; PRAGMA mmap_size=268435456; PRAGMA temp_store=MEMORY;');
      // the decoder at open, as before: a missing zstd or a bad dictionary fails the open
      if (db.select("SELECT 1 FROM sqlite_master WHERE type='table' AND name='zstd_dict'").isNotEmpty) {
        final dicts = _dictionaries();
        if (dicts.isNotEmpty) _zstd = decoderFactory(zstd: zstd, zstdLib: zstdLib)(dicts, reload: _dictionaries);
      }
    } catch (_) {
      db.close();
      rethrow;
    }
  }

  /// The decoder factory the options pick: [zstd], else a libzstd file
  /// ([zstdLib] or `ZSTD_LIB`), else the engine's own zstd.
  static ZstdDecoderFactory decoderFactory({ZstdDecoderFactory? zstd, String? zstdLib}) {
    if (zstd != null) return zstd;
    final file = zstdLib ?? Platform.environment['ZSTD_LIB'];
    return file != null ? ZstdDecoders.system(file) : ZstdDecoders.engine();
  }

  final String? zstdLib;
  final ZstdDecoderFactory? zstd;
  ZstdFrameDecoder? _zstd;

  /// The decoder made at open (null: the DB has no dictionaries).
  ZstdFrameDecoder? get decoder => _zstd;

  List<Uint8List> _dictionaries() => [
        for (final r in db.select('SELECT dict FROM zstd_dict'))
          if (r['dict'] != null) r['dict'] as Uint8List,
      ];

  @override
  Uint8List decodeFrame(Uint8List frame) {
    final z = _zstd;
    if (z == null) throw StateError('blob content but no zstd_dict');
    return z.decode(frame);
  }

  @override
  void close() {
    _zstd?.close();
    _zstd = null;
    super.close();
  }
}

/// seforim.db through package:sqlite3 ([SeforimSqlDb] over
/// [SqliteSeforimConnection]; [zstd], [zstdLib] and [openDatabase] as there).
class SeforimDb extends SeforimSqlDb {
  SeforimDb._(String path, String? zstdLib, ZstdDecoderFactory? zstd, SqliteDatabaseOpener? openDatabase)
      : super(path, (p) => SqliteSeforimConnection.open(p, zstdLib: zstdLib, zstd: zstd, openDatabase: openDatabase));

  static SeforimDb open(String path, {String? zstdLib, ZstdDecoderFactory? zstd, SqliteDatabaseOpener? openDatabase}) =>
      SeforimDb._(path, zstdLib, zstd, openDatabase);

  /// A [SeforimDataSourceOpener] for [path] (an index build opens its own
  /// connection on its isolate; [zstd] and [openDatabase] go with it, so they
  /// must be sendable).
  static SeforimDataSourceOpener opener(String path,
          {String? zstdLib, ZstdDecoderFactory? zstd, SqliteDatabaseOpener? openDatabase}) =>
      () => SeforimDb.open(path, zstdLib: zstdLib, zstd: zstd, openDatabase: openDatabase);

  /// The open package:sqlite3 connection (reopened first if the file changed).
  Database get db => (connection as SqliteSeforimConnection).db;
}

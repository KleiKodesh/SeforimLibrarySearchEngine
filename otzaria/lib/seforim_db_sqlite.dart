/// The ready-made sqlite implementation of package:otzaria_search's
/// [SeforimDataSource] over Otzaria / Zayit `seforim.db` ([SeforimDb]: schema
/// probe, zstd line decoding, notes books; the host may plug in its own
/// sqlite open and zstd, no system library needed), the default DB path, and
/// Otzaria's lexical.db reader ([LexicalDb]); Otzaria's text / query helpers and
/// book textHash (src/otzaria_text.dart). A host with its own database
/// layer implements [SeforimDataSource] instead and does not need this
/// package (nor a second sqlite library).
library;

import 'package:otzaria_search/seforim_db.dart';

import 'sqlite_seforim_db.dart';
import 'zstd.dart';

export 'package:otzaria_search/seforim_db.dart';
export 'sqlite_seforim_db.dart';
export 'zstd.dart';
export 'lexical_db.dart';
export 'otzaria_text.dart';

/// [SeforimLibrary.open] over seforim.db at [dbPath] (default: the usual
/// install locations, [defaultDbPath]); the library closes the DB. [zstd] /
/// [openDatabase]: the host's own zstd and sqlite open ([SeforimDb.open]).
Future<SeforimLibrary> openSeforimLibrary(String indexDir,
    {String? dbPath,
    String? userIndexDir,
    bool createUserIndex = false,
    String? nativePath,
    ZstdDecoderFactory? zstd,
    SqliteDatabaseOpener? openDatabase}) async {
  final path = dbPath ?? defaultDbPath();
  if (path == null) throw StateError('seforim.db not found');
  final opener = SeforimDb.opener(path,
      zstd: zstd ?? (nativePath != null ? ZstdDecoders.engine(nativePath: nativePath) : null), openDatabase: openDatabase);
  final db = opener();
  try {
    return await SeforimLibrary.open(indexDir,
        source: db, opener: opener, closeSource: true, userIndexDir: userIndexDir, createUserIndex: createUserIndex, nativePath: nativePath);
  } catch (_) {
    db.close();
    rethrow;
  }
}

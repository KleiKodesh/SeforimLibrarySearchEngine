import 'library.dart';
import 'seforim_db.dart';


/// [SeforimLibrary.open] over seforim.db at [dbPath] (default: the usual
/// install locations, [defaultDbPath]); the library closes the DB.
Future<SeforimLibrary> openSeforimLibrary(String indexDir,
    {String? dbPath, String? userIndexDir, bool createUserIndex = false, String? nativePath}) async {
  final path = dbPath ?? defaultDbPath();
  if (path == null) throw StateError('seforim.db not found');
  final db = SeforimDb.open(path);
  try {
    return await SeforimLibrary.open(indexDir,
        source: db, closeSource: true, userIndexDir: userIndexDir, createUserIndex: createUserIndex, nativePath: nativePath);
  } catch (_) {
    db.close();
    rethrow;
  }
}

// The other process of index_build_lock_test.dart (another program on the same
// index folder, as Kitvei HaKodesh is to Otzaria): takes the folder's update
// lock, writes the `locked` signal, waits for the `go` signal, builds the index
// from the database under its hold in Otzaria's format (its SeforimBackend.indexOptions),
// and ends (the OS frees the lock).
// Args: native library path ('' = default), seforim.db, index folder, signal
// folder.
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';

Future<void> main(List<String> args) async {
  SeforimNative.load(args[0].isEmpty ? null : args[0]);
  final dir = args[2], signals = args[3];
  // the database (and with it the sqlite library) is opened first: `dart run`
  // keeps its native assets in a temporary folder another `dart run` may
  // clean up while this one waits
  final db = SeforimDb.opener(args[1])();
  final hold = UpdateLock.take(dir, owner: 'build child');
  File('$signals/locked').writeAsStringSync('1');
  final deadline = DateTime.now().add(const Duration(minutes: 3));
  while (!File('$signals/go').existsSync() && DateTime.now().isBefore(deadline)) {
    await Future<void>.delayed(const Duration(milliseconds: 50));
  }
  try {
    buildIndexFromDb(db, dir, options: const IndexOptions(keepMarks: true, textParts: true));
  } finally {
    db.close();
  }
  File('$signals/built').writeAsStringSync('1');
  exit(hold.isReleased ? 1 : 0);
}

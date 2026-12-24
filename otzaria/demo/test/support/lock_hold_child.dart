// Holds an index folder's update lock for index_builder_items_test.dart (another
// program updating the folder): takes it, writes the ready file, and ends when
// the stop file (ready file + '.stop') appears (the OS frees the lock).
// Args: native library path ('' = default), index directory, ready file.
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';

Future<void> main(List<String> args) async {
  SeforimNative.load(args[0].isEmpty ? null : args[0]);
  final hold = UpdateLock.take(args[1], owner: 'lock child');
  File(args[2]).writeAsStringSync('1');
  final stop = File('${args[2]}.stop');
  final deadline = DateTime.now().add(const Duration(minutes: 3));
  while (!stop.existsSync() && DateTime.now().isBefore(deadline)) {
    await Future<void>.delayed(const Duration(milliseconds: 50));
  }
  exit(hold.isReleased ? 1 : 0);
}

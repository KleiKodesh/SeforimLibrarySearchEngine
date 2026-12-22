// The other process of update_lock_test.dart: takes the update lock of an
// index, commits one line through its own writer, writes the ready file, and
// ends (without releasing: the OS frees the lock) when the stop file
// (ready file + '.stop') appears. Args: native library path ('' = default), index
// directory, ready file.
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';

Future<void> main(List<String> args) async {
  SeforimNative.load(args[0].isEmpty ? null : args[0]);
  final dir = args[1];
  final index = SeforimIndex.open(dir);
  final hold = UpdateLock.take(dir, owner: 'dart child');
  final w = index.openWriter(heapBytes: 30000000, threads: 1);
  w.add(const LineDocument(lineId: 100, position: 100, bookId: 2, text: 'delta'));
  w.commit();
  w.close();
  File(args[2]).writeAsStringSync('1');
  final stop = File('${args[2]}.stop');
  final deadline = DateTime.now().add(const Duration(minutes: 3));
  while (!stop.existsSync() && DateTime.now().isBefore(deadline)) {
    await Future<void>.delayed(const Duration(milliseconds: 50));
  }
  exit(hold.isReleased ? 1 : 0);
}

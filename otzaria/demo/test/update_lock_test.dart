import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:test/test.dart';

String? _nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/${SeforimNative.defaultFileName}');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

void main() {
  test('two processes (C ABI 70): update lock busy with its owner, freed when the process ends, reload if changed, '
      'read-only open', () async {
    final native = _nativePath();
    SeforimNative.load(native);
    final tmp = Directory.systemTemp.createTempSync('se_lock_');
    final lib = '${tmp.path}/lib';
    final index = SeforimIndex.create(lib);
    final w = index.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 1, position: 1, bookId: 1, text: 'alpha'));
    w.commit();
    w.close();
    index.close();

    final reader = SeforimIndex.open(lib);
    expect(reader.changed, isFalse);
    expect(reader.reloadIfChanged(), isFalse);
    expect(UpdateLock.ownerOf(lib), isNull);

    final ready = File('${tmp.path}/ready');
    final child = await Process.start(
        Platform.resolvedExecutable, ['run', 'test/support/update_lock_child.dart', native ?? '', lib, ready.path]);
    final out = StringBuffer();
    child.stdout.listen((b) => out.write(String.fromCharCodes(b)));
    child.stderr.listen((b) => out.write(String.fromCharCodes(b)));
    var exited = false;
    child.exitCode.then((_) => exited = true);
    try {
      final start = DateTime.now();
      while (!ready.existsSync()) {
        expect(exited, isFalse, reason: 'the child ended early: $out');
        expect(DateTime.now().difference(start).inSeconds < 120, isTrue, reason: 'the child never took the lock: $out');
        await Future<void>.delayed(const Duration(milliseconds: 50));
      }
      final owner = UpdateLock.ownerOf(lib)!;
      expect(owner.pid, isNot(pid));   // `dart run` may run the script in a process of its own
      expect(owner.here, isFalse);
      expect(owner.host, 'dart child');
      expect(owner.phase, 'writing');
      expect(() => UpdateLock.take(lib, owner: 'dart test'), throwsA(predicate(isEngineBusy)));
      expect(() => reader.openWriter(heapBytes: 30000000, threads: 1), throwsA(predicate(isEngineBusy)));

      // the child's commit: seen after a reload when changed
      expect(reader.numLines, 1);
      expect(reader.changed, isTrue);
      expect(reader.reloadIfChanged(), isTrue);
      expect(reader.reloadIfChanged(), isFalse);
      expect(reader.numLines, 2);
    } finally {
      // the child ends without releasing: the OS frees its lock
      File('${ready.path}.stop').writeAsStringSync('1');
      await child.exitCode.timeout(const Duration(seconds: 30), onTimeout: () {
        child.kill();
        return -1;
      });
    }

    // the OS frees a dead process's lock (Windows: shortly after it ends)
    final start = DateTime.now();
    late UpdateLock mine;
    while (true) {
      try {
        mine = UpdateLock.take(lib, owner: 'dart test');
        break;
      } on SeforimEngineException catch (e) {
        if (!isEngineBusy(e) || DateTime.now().difference(start).inSeconds > 10) rethrow;
        await Future<void>.delayed(const Duration(milliseconds: 50));
      }
    }
    final me = UpdateLock.ownerOf(lib)!;
    expect(me.here, isTrue);
    expect(me.host, 'dart test');
    mine.release();
    expect(UpdateLock.ownerOf(lib), isNull);

    final ro = SeforimIndex.openReadOnly(lib);
    expect(ro.numLines, 2);
    expect(() => ro.openWriter(heapBytes: 30000000, threads: 1), throwsA(isA<SeforimEngineException>()));
    ro.close();
    reader.close();
    tmp.deleteSync(recursive: true);
  }, timeout: const Timeout(Duration(minutes: 3)));
}

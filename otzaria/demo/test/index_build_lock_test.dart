// Two programs on one index folder (Otzaria and Kitvei HaKodesh): the
// builder's ensure (buildOrUpdateIndex) holds the folder's update lock, waits
// while another process builds there, and then decides on what that process
// left: it never rebuilds over it. Each case runs a second process
// (support/index_build_child.dart).
import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';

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
    (1, 1, 0, 'alpha<sup class="footnote-marker">1</sup> beta'),
    (2, 1, 1, '<h2>kappa</h2>'),
    (3, 1, 2, 'alpha plain'),
    (4, 2, 0, 'omega'),
  ]) {
    w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, NULL)', [id, book, index, text, 'ref $id']);
  }
  w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
      'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
  w.execute('INSERT INTO line_note VALUES (1, 0, 6, 1, ?)', ['gamma first']);
  w.close();
}

void main() {
  final native = _nativePath();
  // Otzaria's library index options (its SeforimBackend.indexOptions)
  const options = IndexOptions(keepMarks: true, textParts: true);
  late Directory tmp;
  late String dbPath;

  setUpAll(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_build_lock_');
    dbPath = '${tmp.path}/seforim.db';
    _createDb(dbPath);
  });
  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  Future<Process> child(String index, String signals) async {
    final p = await Process.start(Platform.resolvedExecutable,
        ['run', 'test/support/index_build_child.dart', native ?? '', dbPath, index, signals]);
    p.stdout.listen((b) => stdout.add(b));
    p.stderr.listen((b) => stderr.add(b));
    return p;
  }

  Future<void> waitFor(File f, Process p) async {
    final start = DateTime.now();
    var exited = false;
    p.exitCode.then((_) => exited = true);
    while (!f.existsSync()) {
      expect(exited, isFalse, reason: 'the child ended before ${f.path}');
      expect(DateTime.now().difference(start).inSeconds < 120, isTrue, reason: 'no ${f.path}');
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
  }

  test('a first build waits for the other process\'s build and keeps it (no second build)', () async {
    final at = tmp.createTempSync('first_');
    final index = '${at.path}/index';
    final signals = Directory('${at.path}/signals')..createSync();
    final p = await child(index, signals.path);
    await waitFor(File('${signals.path}/locked'), p);
    expect(UpdateLock.ownerOf(index)!.host, 'build child');

    final progress = <IndexBuildProgress>[];
    final done =
        SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), index, options: options, nativePath: native)
            .forEach(progress.add);
    // it waits while the other process holds the folder
    final start = DateTime.now();
    while (!progress.any((e) => (e.message ?? '').startsWith('waiting: build child'))) {
      expect(DateTime.now().difference(start).inSeconds < 60, isTrue, reason: 'no waiting report: $progress');
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
    await Future<void>.delayed(const Duration(milliseconds: 600));
    expect(progress.any((e) => e.stage == IndexBuildStage.done), isFalse);

    File('${signals.path}/go').writeAsStringSync('1');
    expect(await p.exitCode.timeout(const Duration(minutes: 2)), 0);
    expect(File('${signals.path}/built').existsSync(), isTrue);
    await done.timeout(const Duration(minutes: 2));

    // the other process's index was kept: no indexing of lines here, the
    // per-book update found nothing to do
    expect(progress.where((e) => e.stage == IndexBuildStage.indexing && e.total > 0), isEmpty, reason: '$progress');
    expect(progress.any((e) => e.stage == IndexBuildStage.updating), isTrue, reason: '$progress');
    expect(progress.last.stage, IndexBuildStage.done);
    expect(progress.last.done, 0);
    expect(SeforimIndexBuilder.needsBuild(index, options: options), isFalse);
    expect(UpdateLock.ownerOf(index), isNull);
    final opened = SeforimIndex.open(index);
    expect(opened.info().numLines, 4);
    opened.close();
  }, timeout: const Timeout(Duration(minutes: 5)), retry: _childRetries);

  test('cancelled while waiting: nothing is built, the folder stays the other process\'s', () async {
    final at = tmp.createTempSync('cancel_');
    final index = '${at.path}/index';
    final signals = Directory('${at.path}/signals')..createSync();
    final p = await child(index, signals.path);
    await waitFor(File('${signals.path}/locked'), p);
    final cancel = Future<void>.delayed(const Duration(seconds: 1));
    await expectLater(
        SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), index,
                options: options, cancel: cancel, nativePath: native)
            .drain<void>(),
        throwsA(isA<IndexBuildCancelled>()));
    expect(UpdateLock.ownerOf(index)!.host, 'build child');
    File('${signals.path}/go').writeAsStringSync('1');
    expect(await p.exitCode.timeout(const Duration(minutes: 2)), 0);
    expect(SeforimIndexBuilder.needsBuild(index, options: options), isFalse);
  }, timeout: const Timeout(Duration(minutes: 5)), retry: _childRetries);
}

/// A case runs again (in a fresh folder) when its child process failed to
/// start: a `dart run` started while other tests' `dart run` children start
/// can find its native assets' temporary folder (the sqlite library) gone.
const _childRetries = 2;

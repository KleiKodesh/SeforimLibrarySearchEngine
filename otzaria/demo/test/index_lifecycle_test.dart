import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';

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
  setUpAll(() => SeforimNative.load(_nativePath()));

  test('index lifecycle (C ABI 83): closeAndWait, the no-merge open, the index format, the thread limit', () {
    final tmp = Directory.systemTemp.createTempSync('se_life_');
    try {
      final lib = '${tmp.path}/lib';
      final index = SeforimIndex.create(lib);
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      for (var i = 0; i < 10; i++) {
        w.add(LineDocument(lineId: i, position: i, bookId: 1, text: 'alpha'));
        w.commit();
      }
      w.closeAndWait();
      w.closeAndWait(); // closed: a no-op
      index.close();

      final noMerge = SeforimIndex.open(lib, noMerge: true);
      expect(noMerge.backgroundMergeRunning, isFalse);
      final w2 = noMerge.openWriter(heapBytes: 30000000, threads: 1);
      for (var i = 10; i < 20; i++) {
        w2.add(LineDocument(lineId: i, position: i, bookId: 1, text: 'beta'));
        w2.commit();
      }
      w2.closeAndWait();
      expect(noMerge.info().numLines, 20);
      // closed searches are freed off the caller's thread; closing the index waits for
      // them, so the folder is removed below at once
      for (var i = 0; i < 10; i++) {
        final s = i.isEven
            ? noMerge.searchStreaming(SearchOptions(terms: ftsTerms('alpha')))
            : noMerge.search(SearchOptions(terms: ftsTerms('beta')));
        s.pull(5);
        expect(s.hitCount, greaterThanOrEqualTo(5));
        s.close();
      }
      noMerge.close();
      final shared = SeforimIndex.openShared(lib, noMerge: true);
      expect(shared.info().numLines, 20);
      shared.close();

      expect(SeforimIndex.engineIndexFormat, int.parse(indexSchemaVersion.substring('tantivy'.length)));
      SeforimIndex.setSearchThreads(0);
      expect(() => SeforimIndex.setSearchThreads(-1), throwsArgumentError);
    } finally {
      tmp.deleteSync(recursive: true);
    }
  });
}

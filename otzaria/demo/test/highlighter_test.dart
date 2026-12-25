// A search's matcher saved as bytes (saveMatcher) and opened after the index
// is closed and deleted (Highlighter): the snippets the session gave, sync and
// from a worker's session; a window and its words in one call; damaged bytes.
import 'dart:io';
import 'dart:typed_data';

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

/// All a snippet says, its term ids spelled out.
String _shown(Snippet? s, List<String> terms) => s == null
    ? 'none'
    : '${s.score} ${s.wordDistance} ${s.windowWordCount} ${s.start} ${s.end} ${s.flags} ${s.breakAt} '
        '${[for (final m in s.marks) '${m.start}/${m.length}/${terms[m.termId]}'].join(',')} '
        '${[for (final t in s.windowTerms) terms[t]].join(',')}';

void main() {
  const texts = {
    10: 'beta alpha gamma alpha beta',
    11: 'gamma alpha',
    12: 'beta gamma',
    13: 'gamma gamma',
  };
  final native = _nativePath();
  late Directory tmp;

  SearchOptions options(int context) =>
      SearchOptions(terms: ftsTerms('alpha beta'), crossLine: true, contextWords: context)..wordWindows = true;

  setUp(() {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_hl_');
    final index = SeforimIndex.create(tmp.path);
    final w = index.openWriter(heapBytes: 30000000, threads: 1);
    var pos = 0;
    for (final e in texts.entries) {
      w.add(LineDocument(lineId: e.key, position: pos++, bookId: 1, text: e.value));
    }
    w.commit();
    w.close();
    index.close();
  });

  tearDown(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  test('the saved matcher gives the session snippets once the index is gone', () async {
    final index = SeforimIndex.open(tmp.path);
    final s = index.search(options(8));
    final hits = s.allHits().toList();
    expect([for (final h in hits) (h.lineId, h.nextLineId)], [(10, null), (11, 12)]);
    final lines = [for (final h in hits) texts[h.lineId]!];
    final nexts = [for (final h in hits) h.nextLineId == null ? null : texts[h.nextLineId]];
    final saved = s.saveMatcher();
    final located = s.locatePairs(lines, nexts);
    expect(located[1]!.breakAt, lines[1].length);
    final terms = s.takeNewTerms();
    final want = [for (final x in located) _shown(x, terms)];
    s.close();
    index.close();
    // a worker's session saves the same matcher
    final worker = await SearchWorker.spawn(tmp.path, nativePath: native);
    final a = await worker.search(options(8));
    final fromWorker = await a.saveMatcher();
    expect((await a.windowWords(0, 10)).length, 2);
    await a.close();
    await worker.close();
    tmp.deleteSync(recursive: true);

    for (final bytes in [saved, fromWorker]) {
      final h = Highlighter.open(bytes, contextWords: 8);
      final got = h.highlight(lines, nexts);
      final names = h.takeNewTerms();
      expect([for (final x in got) _shown(x, names)], want);
      expect(h.highlight([texts[13]!]), [null]);
      expect(h.highlight([]), isEmpty);
      expect(h.takeNewTerms(), isEmpty);
      h.close();
      h.close();
      expect(() => h.highlight(lines), throwsStateError);
    }
    final every = Highlighter.open(saved, contextWords: 0, matchMode: SnippetMatchMode.allMatches);
    expect(every.highlight([lines[0]]).single!.marks.length, 4);
    every.close();
  });

  test('a window and its own words, whatever the context', () {
    final index = SeforimIndex.open(tmp.path);
    for (final context in [0, 8]) {
      final s = index.search(options(context));
      final got = s.windowWords(0, 10);
      final terms = s.takeNewTerms();
      // two equally tight windows: the one in query order (words 3-4), not the first
      expect([for (final (w, _) in got) w], [const WordWindow(0, 3, 4), WordWindow.none]);
      expect([for (final t in got[0].$2) terms[t]], ['alpha', 'beta']);
      expect(got[1].$2, isEmpty);
      expect(s.wordWindows(0, 10), [for (final (w, _) in got) w]);
      expect(s.windowWords(2, 10), isEmpty);
      s.close();
    }
    index.close();
  });

  test('damaged bytes are refused with their own kind', () {
    final index = SeforimIndex.open(tmp.path);
    final s = index.search(options(8));
    final saved = s.saveMatcher();
    s.close();
    index.close();
    final changed = Uint8List.fromList(saved)..last ^= 1;
    for (final bad in [changed, Uint8List.sublistView(saved, 0, 20), Uint8List(0)]) {
      expect(
          () => Highlighter.open(bad, contextWords: 8),
          throwsA(isA<SeforimEngineException>().having((e) => e.errorKind, 'kind', EngineErrorKind.savedMatcher)));
    }
  });
}

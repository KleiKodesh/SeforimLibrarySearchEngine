import 'dart:io';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:test/test.dart';

/// Finds the native library: SEFORIM_SEARCH_NATIVE, else ../../target/release.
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

/// Lines built of parts ([IndexOptions.textParts]): a line and its parts are
/// one document; no phrase spans two parts; an index without the option is
/// unchanged.
void main() {
  late Directory tmp;
  setUpAll(() {
    SeforimNative.load(_nativePath());
    tmp = Directory.systemTemp.createTempSync('se_parts_');
  });
  tearDownAll(() => tmp.deleteSync(recursive: true));

  SeforimIndex build(String name, bool parts) {
    final index = SeforimIndex.create('${tmp.path}/$name', IndexOptions(textParts: parts));
    final w = index.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 1, position: 0, bookId: 1, text: 'alpha beta', parts: ['gamma delta']));
    w.addAll(const [
      LineDocument(lineId: 2, position: 1, bookId: 1, text: 'alpha gamma'),
      LineDocument(lineId: 3, position: 2, bookId: 1, text: 'beta', parts: ['alpha']),
    ]);
    w.commit();
    w.close();
    return index;
  }

  List<int> ids(SeforimIndex index, SearchRequest r) {
    final s = index.searchRequest(r);
    final out = [for (final h in s.hits(0, 100)) h.lineId];
    s.close();
    return out;
  }

  test('joined text', () {
    expect(joinLineParts('a', ['b', 'c']), 'a${linePartBreak}b${linePartBreak}c');
    expect(joinLineParts('a', null), 'a');
    expect(firstLinePart(joinLineParts('a', ['b'])), 'a');
    expect(const LineDocument(lineId: 1, position: 0, bookId: 1, text: 'a', parts: ['b']).indexedText,
        'a${linePartBreak}b');
  });

  test('a line and its parts are one document', () {
    final index = build('parts', true);
    expect(index.info().textParts, isTrue);
    expect(ids(index, SearchRequest(groups: [const QueryGroup.word('alpha'), const QueryGroup.word('gamma')])), [1, 2]);
    expect(
        ids(
            index,
            SearchRequest(
                groups: [const QueryGroup.word('alpha'), const QueryGroup.word('beta'), const QueryGroup.word('delta')],
                minGroups: 2)),
        [1, 3]);
    expect(
        ids(index,
            SearchRequest(groups: [const QueryGroup.word('alpha')], exclude: ExcludeSpec(groups: [const QueryGroup.word('delta')]))),
        [2, 3]);
    final phrase = SearchRequest(
        groups: [const QueryGroup.word('beta'), const QueryGroup.word('gamma')], maxWordDistance: 0, requireOrdered: true);
    expect(ids(index, phrase), isEmpty);
    final inside = index.searchRequest(SearchRequest(
        groups: [const QueryGroup.word('gamma'), const QueryGroup.word('delta')], maxWordDistance: 0, requireOrdered: true));
    expect(inside.hitCount, 1);
    final joined = joinLineParts('alpha beta', ['gamma delta']);
    final m = inside.locate(joined)!.marks.first;
    expect(joined.substring(m.start, m.start + m.length), 'gamma');
    inside.close();
    index.close();
  });

  test('without the option nothing changes', () {
    final index = build('plain', false);
    expect(index.info().textParts, isFalse);
    final phrase = SearchRequest(
        groups: [const QueryGroup.word('beta'), const QueryGroup.word('gamma')], maxWordDistance: 0, requireOrdered: true);
    expect(ids(index, phrase), [1]);
    index.close();
  });
}

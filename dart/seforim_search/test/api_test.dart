import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/semantic.dart';
import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

/// The line profile used by the tests (the host declares the schema).
Map<String, Object?> lineSchema({bool positions = true}) {
  Map<String, Object?> n(String name, {bool indexed = false}) =>
      {'name': name, 'type': 'u64', 'indexed': indexed, 'fast': true};
  return {
    'fields': [
      n('line_id', indexed: true),
      n('position'),
      n('book_id'),
      {'name': 'text', 'type': 'text', 'indexed': true, 'positions': positions, 'tokenizer': 'hebrew'},
      n('line_first'),
      n('line_last'),
      n('line_flags'),
      n('section_id'),
    ],
    'roles': {
      'key': 'line_id',
      'sort': 'position',
      'group': 'book_id',
      'text': 'text',
      'first_word': 'line_first',
      'last_word': 'line_last',
      'flags': 'line_flags',
      'scope': 'section_id',
    },
  };
}

String? nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/libseforim_search_native.so');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

Map<String, Object?> words(List<String> w) => {
      'terms': [for (final t in w) {'text': t}]
    };

void main() {
  late Directory tmp;
  late Index index;

  setUpAll(() {
    Engine.load(nativePath());
    tmp = Directory.systemTemp.createTempSync('se_api_');
    index = Index.open(tmp.path, create: true, schema: lineSchema());
    final w = index.writer({'heap_bytes': 20000000, 'threads': 1});
    w.addLines([
      for (var i = 0; i < 500; i++)
        {'line_id': i + 1, 'position': i, 'book_id': i ~/ 100 + 1, 'text': i.isEven ? 'alpha beta $i' : 'gamma delta'},
    ]);
    w.commit('{"x":1}');
    w.mergeAndClose();
    index.call({'op': 'reload'});
  });

  tearDownAll(() {
    index.close();
    tmp.deleteSync(recursive: true);
  });

  test('about and stateless ops', () {
    expect(Engine.about()['abi'], seforimAbiVersion);
    expect((Engine.call({'op': 'exists', 'path': tmp.path}) as Map)['exists'], isTrue);
  });

  test('counts + first page in one pass, then streamed batches', () {
    final s = index.search(words(['alpha']), firstPage: 10);
    final first = s.next(10);
    expect(first.length, 10);
    expect(first.first, 0);
    expect(first.positions.first, 0);
    expect(first.lineIds.first, 1);
    expect(first.bookIds.first, 1);
    var seen = first.length;
    var last = first;
    while (!last.isDone) {
      last = s.next(64);
      seen += last.length;
    }
    expect(seen, 250);
    final info = s.info();
    expect((info['counts'] as Map)['total'], 250);
    expect(info['complete'], isTrue);
    expect(last.countsAreExact, isTrue);
    final page = s.page(5, 3);
    expect(page.positions, Uint64List.fromList([10, 12, 14]));
    s.close();
  });

  test('counts block in the first batch, books per group', () {
    final s = index.search(words(['gamma']));
    final b = s.next(1000);
    final c = b.counts!;
    expect(c['total'], 250);
    expect((c['books'] as List).length, 5);
    s.close();
  });

  test('cancel: explicit, and a new search cancels the previous', () {
    final s1 = index.search(words(['alpha']), firstPage: 1);
    final s2 = index.search(words(['gamma']), firstPage: 1);
    expect(() => s1.next(10), throwsA(isA<EngineError>().having((e) => e.isCancelled, 'cancelled', true)));
    s2.cancel();
    expect(() => s2.info(), throwsA(isA<EngineError>().having((e) => e.code, 'code', EngineError.cancelled)));
    s1.close();
    s2.close();
    final t = Cancel();
    final s3 = index.search(words(['alpha']), cancel: t, firstPage: 1);
    t.cancel();
    expect(() => s3.next(10), throwsA(isA<EngineError>()));
    s3.close();
    t.close();
  });

  test('async batches', () async {
    final s = index.search(words(['delta']), firstPage: 5);
    var n = 0;
    while (true) {
      final b = await s.nextAsync(100);
      n += b.length;
      if (b.isDone) break;
    }
    expect(n, 250);
    s.close();
  });

  test('errors carry the engine message', () {
    expect(() => index.call({'op': 'no_such_op'}), throwsA(isA<EngineError>()));
    expect(() => Index.open('${tmp.path}/missing'), throwsA(isA<EngineError>()));
  });

  test('close is idempotent', () {
    final s = index.search(words(['beta']));
    s.close();
    s.close();
    expect(s.isClosed, isTrue);
  });

  test('semantic: errors come back as EngineError', () {
    expect(() => SemanticObject.open('vectors', '${tmp.path}/none', {'index': index.handle}), throwsA(isA<EngineError>()));
    expect(() => SemanticObject.open('no_kind', tmp.path), throwsA(isA<EngineError>()));
  });
}

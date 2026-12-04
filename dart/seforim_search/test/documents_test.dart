import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart';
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
  test('documents index: schema, add, search with columns / positions / scores, terms, delete, reopen', () {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_docs_');
    final spec = <String, Object?>{
      'fields': [
        {'name': 'id', 'type': 'u64', 'indexed': true, 'fast': true},
        {'name': 'ord', 'type': 'u64', 'fast': true},
        {'name': 'path', 'type': 'text', 'indexed': true, 'fast': true, 'stored': true},
        {'name': 'words', 'type': 'text', 'indexed': true, 'positions': true},
      ],
      'roles': {'key': 'id', 'sort': 'ord'},
    };
    var index = DocumentsIndex.create(tmp.path, spec);
    expect(() => DocumentsIndex.create(tmp.path, {'fields': <Object>[]}), throwsA(isA<SeforimEngineException>()));

    final writer = index.writer(heapBytes: 20000000, threads: 1);
    expect(
        writer.add([
          {
            'id': 2,
            'ord': 20,
            'path': [r'c:\b\two.txt', 'alias'],
            'words': {
              'tokens': [
                {'text': 'x'},
                {'text': 'y', 'position': 4},
                {'text': 'x', 'position': 6},
              ],
            },
          },
          {
            'id': 1,
            'ord': 10,
            'path': r'c:\a\one.pdf',
            'words': {
              'tokens': [
                {'text': 'y'},
              ],
            },
          },
          {'id': 3, 'ord': 30, 'path': r'd:\three.txt'},
        ]),
        3);
    writer.commit(payload: 'p1');
    writer.merge();

    final info = index.info();
    expect(info.numDocs, 3);
    expect(info.payload, 'p1');
    expect((info.spec['roles'] as Map)['sort'], 'ord');

    var m = index.search(
      {'type': 'wildcard', 'field': 'path', 'pattern': 'c:*'},
      fast: ['id', 'path'],
      positions: [(field: 'words', value: 'x')],
      scores: true,
    );
    expect(m.count, 2);
    final addresses = m.addresses;
    expect(addresses.length, 2);
    expect(m.scores.length, 2);
    final ids = m.numbers(m.column('id'));
    expect(ids.counts, [1, 1]);
    expect(ids.values, [1, 2]);
    expect(m.strings(1), [
      [r'c:\a\one.pdf'],
      [r'c:\b\two.txt', 'alias'],
    ]);
    expect(m.bytes(1)[0].single, Uint8List.fromList(r'c:\a\one.pdf'.codeUnits));
    expect(() => m.numbers(1), throwsA(isA<SeforimEngineException>()));
    expect(() => m.strings(2), throwsA(isA<SeforimEngineException>()));
    final positions = m.positions(0);
    expect(positions.counts, [0, 2]);
    expect(positions.values, [0, 6]);
    expect(m.document(addresses[1]), {
      'path': [r'c:\b\two.txt', 'alias'],
    });
    m.free();

    expect(index.terms('words', ''), [('x', 1), ('y', 2)]);
    expect(index.terms('words', '', limit: 1), [('x', 1)]);

    final delete = {'type': 'term', 'field': 'id', 'value': 2};
    writer.delete(delete);
    writer.rollback();
    writer.delete(delete);
    writer.commit();
    writer.close();
    index.close();

    index = DocumentsIndex.open(tmp.path);
    m = index.search({'type': 'all'});
    expect(m.count, 2);
    expect(m.scores, isEmpty);
    expect(m.addresses.length, 2);
    m.free();
    index.reload();
    expect(index.info().numDocs, 2);
    index.close();
    tmp.deleteSync(recursive: true);
  });
}

import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

String? _nativePath() {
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

Uint32List u32(Uint8List b) => b.buffer.asUint32List(b.offsetInBytes, b.length ~/ 4);
Uint64List u64(Uint8List b) => b.buffer.asUint64List(b.offsetInBytes, b.length ~/ 8);

void main() {
  test('documents index over the thin API: schema, add, search, columns, positions, scores, terms, delete, reopen', () {
    Engine.load(_nativePath());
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
    var index = Index.open(tmp.path, kind: 'documents', create: true, schema: spec);
    expect(() => Index.open(tmp.path, kind: 'documents', create: true, schema: {'fields': <Object>[]}),
        throwsA(isA<EngineError>()));

    final writer = index.writer({'heap_bytes': 20000000, 'threads': 1});
    writer.feed(Writer.feedDocuments, value: [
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
    ]);
    writer.commit('p1');
    writer.op({'op': 'merge'});

    final info = index.call({'op': 'info'}) as Map;
    expect(info['num_docs'], 3);
    expect(info['payload'], 'p1');

    var r = index.call({
      'op': 'search',
      'query': {'type': 'wildcard', 'field': 'path', 'pattern': 'c:*'},
      'request': {
        'fast': ['id', 'path'],
        'positions': [
          {'field': 'words', 'value': 'x'}
        ],
        'scores': true,
      },
    }) as Map;
    expect(r['count'], 2);
    var m = EngineObject(r['handle'] as int);
    final addresses = u64(m.callBinary({'op': 'addresses'}));
    expect(addresses.length, 2);
    expect(m.callBinary({'op': 'scores'}).length, 8);
    final ids = m.callBinary({'op': 'numbers', 'column': 0});
    expect(u32(Uint8List.fromList(ids.sublist(0, 8))), [1, 1]);
    expect(u64(Uint8List.fromList(ids.sublist(8))), [1, 2]);
    expect(() => m.callBinary({'op': 'numbers', 'column': 1}), throwsA(isA<EngineError>()));
    final pos = u32(m.callBinary({'op': 'positions', 'term': 0}));
    expect(pos, [0, 2, 0, 6]);
    expect(m.call({'op': 'document', 'address': addresses[1]}), {
      'path': [r'c:\b\two.txt', 'alias'],
    });
    m.close();

    expect(index.call({'op': 'terms', 'field': 'words', 'prefix': ''}), [
      ['x', 1],
      ['y', 2]
    ]);

    final delete = {'type': 'term', 'field': 'id', 'value': 2};
    writer.op({'op': 'delete', 'query': delete});
    writer.op({'op': 'rollback'});
    writer.op({'op': 'delete', 'query': delete});
    writer.commit();
    writer.close();
    index.close();

    index = Index.open(tmp.path, kind: 'documents');
    r = index.call({'op': 'search', 'query': {'type': 'all'}}) as Map;
    expect(r['count'], 2);
    m = EngineObject(r['handle'] as int);
    expect(m.callBinary({'op': 'scores'}), isEmpty);
    m.close();
    index.call({'op': 'reload'});
    expect((index.call({'op': 'info'}) as Map)['num_docs'], 2);
    index.close();
    tmp.deleteSync(recursive: true);
  });
}

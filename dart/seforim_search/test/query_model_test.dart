// The engine's query model through Dart (QueryModel: embed, embedBatch with
// the passage role, tokensBatch, queryTokenCounts). Needs a real Otzaria model
// folder: SEFORIM_TEST_ORT = the onnxruntime library, SEFORIM_TEST_QUERY_MODEL
// = the folder (model.json, tokenizer.json, the graphs; for Meivin also
// document.fp32.onnx), SEFORIM_TEST_QUERY_GRAPH = the query graph. Skipped
// when unset, unless SEFORIM_TEST_REQUIRE is set (CI): then it fails.
import 'dart:convert';
import 'dart:io';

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
  final env = Platform.environment;
  final ort = env['SEFORIM_TEST_ORT'];
  final dir = env['SEFORIM_TEST_QUERY_MODEL'];
  final graph = env['SEFORIM_TEST_QUERY_GRAPH'];
  final native = _nativePath();
  final ready = ort != null && dir != null && graph != null && graph.isNotEmpty && native != null;
  // CI sets SEFORIM_TEST_REQUIRE so a missing model or library fails instead of skipping.
  if (env['SEFORIM_TEST_REQUIRE'] != null && !ready) {
    test('query model test inputs present', () => fail('SEFORIM_TEST_REQUIRE set but inputs missing: '
        'ort=$ort model=$dir graph=$graph native=${native ?? 'no target/release/${SeforimNative.defaultFileName}'}'));
    return;
  }

  test('query and passage roles, batch, token counts', () {
    SeforimNative.load(native!);
    QueryModel.initRuntime(ort!);
    final model = QueryModel.open(dir!, graph: graph);
    addTearDown(model.close);
    final identity = jsonDecode(File('$dir/model.json').readAsStringSync()) as Map<String, dynamic>;
    final maxTokens = identity['max_tokens'] as int;
    final queryCap = (identity['query_max_tokens'] as int?) ?? maxTokens;

    final one = model.embed('shabbat');
    final queries = model.embedBatch(['shabbat', 'tefillin']);
    expect(queries, hasLength(2));
    expect(queries[0], one);
    final passages = model.embedBatch(['shabbat', 'tefillin'], asPassage: true);
    expect(passages, hasLength(2));
    expect(passages[0], isNot(equals(one)));
    var norm = 0.0;
    for (final x in passages[0]) {
      norm += x * x;
    }
    expect(norm, closeTo(1, 1e-4));
    expect(model.embedBatch(const []), isEmpty);

    final long = 'word ' * 2000;
    expect(model.tokensBatch([long], asPassage: true)[0], hasLength(maxTokens));
    expect(model.tokensBatch([long])[0], hasLength(queryCap));
    expect(model.tokensBatch(['shabbat'])[0], model.queryTokens('shabbat'));

    final counts = model.queryTokenCounts([long, '   ']);
    expect(counts.counts[0], greaterThan(maxTokens));
    expect(counts.counts[1], 0);
    expect(counts.queryMaxTokens, queryCap);
    expect(counts.overheadTokens, greaterThanOrEqualTo(2));
  }, skip: ready ? false : 'set SEFORIM_TEST_ORT, SEFORIM_TEST_QUERY_MODEL, SEFORIM_TEST_QUERY_GRAPH (and build engine-ffi release)');

  test('openSemanticArtifact: one call, nothing left open on failure', () {
    SeforimNative.load(native!);
    final tmp = Directory.systemTemp.createTempSync('se_dart_artifact_');
    addTearDown(() => tmp.deleteSync(recursive: true));
    final index = SeforimIndex.create(tmp.path);
    addTearDown(index.close);
    final oxv = _fixture();
    // The fixture holds 8 dims; no real model gives 8, so the call fails and closes both halves.
    expect(
        () => index.openSemanticArtifact(oxv, dir!, graph: graph, onnxRuntimePath: ort),
        throwsA(isA<SeforimEngineException>().having((e) => e.message, 'message', contains('holds 8'))));
    expect(index.vectorInfo(), isNull, reason: 'no set left open');
    // A missing model folder fails before the set is opened.
    expect(() => index.openSemanticArtifact(oxv, '${tmp.path}/no-model', graph: graph), throwsA(isA<SeforimEngineException>()));
    expect(index.vectorInfo(), isNull, reason: 'no set left open');
    // The halves still open on their own after the failures.
    expect(index.openVectors(oxv).dims, 8);
    expect(index.vectorInfo()?.dims, 8);
    final model = QueryModel.open(dir!, graph: graph);
    model.close();
  }, skip: ready ? false : 'set SEFORIM_TEST_ORT, SEFORIM_TEST_QUERY_MODEL, SEFORIM_TEST_QUERY_GRAPH (and build engine-ffi release)');
}

String _fixture() {
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/semantic/seforim-vectors/tests/data/verified.oxv');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  throw StateError('verified.oxv not found');
}

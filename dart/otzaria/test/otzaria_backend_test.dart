// SeforimSemanticEngineBackend (Otzaria's SemanticEngineBackend on this engine)
// through the native library: installs, info, verify, compaction and failure
// kinds on the engine's install fixtures (no model needed); open / embed /
// token counts / identity mismatch on a real Otzaria model when
// SEFORIM_TEST_ORT, SEFORIM_TEST_QUERY_MODEL, SEFORIM_TEST_QUERY_GRAPH and
// SEFORIM_TEST_ARTIFACT_SET are set (semantic-query-parity.yml).
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/otzaria_semantic.dart';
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

String _repoRoot() {
  var dir = Directory.current;
  while (!File('${dir.path}/Cargo.toml').existsSync() || !Directory('${dir.path}/semantic').existsSync()) {
    dir = dir.parent;
  }
  return dir.path;
}

Matcher failsWith(SemanticFailureKind k) => throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', k));

void main() {
  final env = Platform.environment;
  final native = _nativePath();
  final require = env['SEFORIM_TEST_REQUIRE'] != null;
  if (native == null) {
    test('native library present', () {
      if (require) fail('no target/release/${SeforimNative.defaultFileName}');
      markTestSkipped('build engine-ffi release');
    });
    return;
  }
  setUpAll(() => SeforimNative.load(native));
  final fixtures = '${_repoRoot()}/semantic/seforim-vectors/tests/data/install';
  String manifestOf(String name) => File('$fixtures/$name.manifest.json').readAsStringSync();

  late Directory tmp;
  late SeforimIndex index;
  late SeforimSemanticEngineBackend backend;
  setUp(() {
    tmp = Directory.systemTemp.createTempSync('se_otz_backend_');
    index = SeforimIndex.create('${tmp.path}/index');
    // Every facet maps to no book (the empty-facet nearest check).
    backend = SeforimSemanticEngineBackend(index, facetBooks: (_) => const <int>[]);
  });
  tearDown(() async {
    await backend.disable();
    index.close();
    tmp.deleteSync(recursive: true);
  });

  test('nearest checks its input before the open set, in Otzaria\'s order', () async {
    // nothing open: bad limits and an empty book list are invalid input, a good input is not configured
    await expectLater(
        backend.nearest(const [], const SemanticNearestOptions(), cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.invalidInput));
    await expectLater(
        backend.nearest(const [SemanticPoint.text('word')], const SemanticNearestOptions(topK: 2001),
            cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.invalidInput));
    await expectLater(
        backend.nearest(const [SemanticPoint.text('word')], const SemanticNearestOptions(books: []),
            cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.invalidInput));
    await expectLater(
        backend.nearest(const [SemanticPoint.text('word')], const SemanticNearestOptions(),
            cancel: SemanticCancelHandle(), facets: const ['/none']),
        failsWith(SemanticFailureKind.notConfigured));
  });

  Future<SemanticInstallSummary> install(String vectors, String name, {SemanticCancelHandle? cancel}) =>
      backend.installVectors(
          SemanticInstallRequest(
              vectorsDir: vectors,
              segmentPath: '$fixtures/$name.oxv.zst',
              manifestJson: manifestOf(name),
              publishedManifestSha256: null,
              modelIdentityJson: ''),
          cancel: cancel ?? SemanticCancelHandle());

  test('install base + delta chain, info, verify, compact; failure kinds', () async {
    final vectors = '${tmp.path}/vectors';
    expect((await backend.vectorsInfo(vectors)).present, isFalse);
    final st = await backend.status();
    expect(st.state, SemanticBackendState.notConfigured);
    expect(st.errorKind, SemanticFailureKind.notConfigured);

    await expectLater(install(vectors, 'base-v1', cancel: SemanticCancelHandle()..cancel()),
        failsWith(SemanticFailureKind.cancelled));
    final base = await install(vectors, 'base-v1');
    expect(base.kind, 'base');
    expect(base.libraryVersion, 1);
    await install(vectors, 'base-v1'); // the same base again: a new generation of it
    await install(vectors, 'delta-v1-v2');
    final last = await install(vectors, 'delta-v2-v3');
    expect(last.kind, 'delta');
    expect(last.libraryVersion, 3);
    final info = await backend.vectorsInfo(vectors);
    expect(info.present, isTrue);
    expect(info.libraryVersion, 3);
    expect(info.segments.map((s) => s.kind), ['base', 'delta', 'delta']);
    expect(info.segments.last.fromLibraryVersion, 2);

    await backend.verifyVectors(vectors, cancel: SemanticCancelHandle());
    await expectLater(backend.verifyVectors('${tmp.path}/none', cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.artifactMissing));

    await backend.compactVectors(vectors, cancel: SemanticCancelHandle());
    final compacted = await backend.vectorsInfo(vectors);
    // Otzaria's default policy decides (the install reported it): merged into one, or left as it was.
    expect(compacted.segments, hasLength(last.needsCompaction ? 1 : 3));
    expect(compacted.needsCompaction, isFalse);
    expect(compacted.libraryVersion, 3);
    await backend.verifyVectors(vectors, cancel: SemanticCancelHandle());

    // the stamp is the live generation's set key, from set.json alone; nothing installed: null
    expect(await backend.coveredBooksStamp(vectors), readVectorsDirInfo(vectors).setKey);
    expect(await backend.coveredBooksStamp(vectors), startsWith(readVectorsDirInfo(vectors).identityDigest));
    expect(await backend.coveredBooksStamp('${tmp.path}/none'), isNull);

    // A flipped byte inside the segment is corruption: Otzaria's verify condemns the segment.
    final segEntry = (VectorSetWriter(vectors).currentSet()!['segments'] as List).first as Map<String, dynamic>;
    final seg = File('$vectors/${segEntry['file']}');
    final b = seg.readAsBytesSync();
    // a byte of the vectors section (kind 0x0012 in the section directory), under the block CRCs
    final view = ByteData.sublistView(b);
    final at = [for (var i = 0; i < view.getUint32(28, Endian.little); i++) 224 + i * 40]
        .firstWhere((at) => view.getUint16(at, Endian.little) == 0x0012);
    b[view.getUint64(at + 8, Endian.little)] ^= 0xff;
    seg.writeAsBytesSync(b);
    await expectLater(
        backend.verifyVectors(vectors, cancel: SemanticCancelHandle()), failsWith(SemanticFailureKind.artifactCorrupt));
    expect(File('$vectors/segments/${segEntry['id']}.corrupt').existsSync(), isTrue);
    if (last.needsCompaction) {
      // the compacted generation is shut: the set serves the one before it, and no stamp is trusted
      expect((await backend.vectorsInfo(vectors)).recoveredFromPrevious, isTrue);
      expect(await backend.coveredBooksStamp(vectors), isNull);
    } else {
      // the base every generation stands on is condemned: nothing opens
      await expectLater(backend.vectorsInfo(vectors), failsWith(SemanticFailureKind.artifactCorrupt));
      await expectLater(backend.coveredBooksStamp(vectors), failsWith(SemanticFailureKind.artifactCorrupt));
    }
    // installing again repairs it: the verdict is withdrawn and the set verifies
    await install(vectors, 'base-v1');
    if (!last.needsCompaction) {
      expect(File('$vectors/segments/${segEntry['id']}.corrupt').existsSync(), isFalse, reason: 'the base is rewritten');
    }
    await backend.verifyVectors(vectors, cancel: SemanticCancelHandle());
    expect(await backend.coveredBooksStamp(vectors), readVectorsDirInfo(vectors).setKey);

    // A delta that does not follow the set is refused, as the engine reports it.
    final other = '${tmp.path}/other';
    await install(other, 'base-v1');
    await expectLater(install(other, 'delta-v2-v3'), throwsA(isA<SemanticFailure>()));
    expect((await backend.vectorsInfo(other)).libraryVersion, 1, reason: 'the set is as it was');

    await expectLater(backend.coveredBooks(vectors, cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.featureNotInBuild));
    await expectLater(backend.coverage(vectors, cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.featureNotInBuild));
    await expectLater(backend.retirePreviousGeneration(vectors, cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.notConfigured));
    await expectLater(backend.queryTokens(['x']), failsWith(SemanticFailureKind.notConfigured));
  });

  test('open refuses inputs that are not an artifact\'s before anything else, as Otzaria', () async {
    Future<void> refused(String identity, String? ort, String field) => expectLater(
        backend.open(SemanticOpenRequest(
            vectorsDir: '${tmp.path}/none', modelPath: '${tmp.path}/none/model.onnx', modelIdentityJson: identity,
            onnxRuntimePath: ort)),
        throwsA(isA<SemanticFailure>()
            .having((f) => f.kind, 'kind', SemanticFailureKind.invalidInput)
            .having((f) => f.field, 'field', field)));
    await refused('{', null, 'model_identity_json');
    await refused('{"family_id": "f"}', null, 'model_identity_json');
    await refused('{}', '', 'model_identity_json');
    const identity = '{"family_id": "f", "tokenizer_checksum": "t", "embedding_dim": 4, "pooling": "mean", '
        '"max_tokens": 256, "embedding_text_version": 2, "normalization_version": 1, "chunking_identity": 7, '
        '"query_packages": [{"checksum": "c", "quantization": "int8"}]}';
    await refused(identity, '', 'onnx_runtime_path');
    // a chunking identity from 2^63 (Pardes windows: 13334152532150206612) is a u64, not refused as input
    await expectLater(
        backend.open(SemanticOpenRequest(
            vectorsDir: '${tmp.path}/none',
            modelPath: '${tmp.path}/none/model.onnx',
            modelIdentityJson: identity.replaceFirst('"chunking_identity": 7', '"chunking_identity": 13334152532150206612'))),
        throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', isNot(SemanticFailureKind.invalidInput))));
    expect(mapEngineError(SeforimEngineException('vector install [invalid]: policy.max_dead_ratio: -1, and a ratio')).field,
        'policy.max_dead_ratio');
  });

  test('engine errors map to Otzaria\'s failure kinds', () {
    expect(mapEngineError(SeforimEngineException('vector install [busy]: locked')).kind, SemanticFailureKind.vectorsBusy);
    expect(mapEngineError(SeforimEngineException('vector install [no_space]: x')).kind,
        SemanticFailureKind.insufficientDiskSpace);
    final m = mapEngineError(SeforimEngineException('vector install [incompatible]: model identity mismatch (embedding_dim)'));
    expect(m.kind, SemanticFailureKind.modelIdentityMismatch);
    expect(m.field, 'embedding_dim');
    expect(mapEngineError(SearchCancelledException('cancelled')).kind, SemanticFailureKind.cancelled);
    final r = mapEngineError(SeforimEngineException(
        'vector install [incompatible]: the release is not of the query model: model.chunking_identity: release 1, model 2'));
    expect((r.kind, r.field), (SemanticFailureKind.artifactIncompatible, 'model.chunking_identity'));
  });

  final ort = env['SEFORIM_TEST_ORT'];
  final dir = env['SEFORIM_TEST_QUERY_MODEL'];
  final graph = env['SEFORIM_TEST_QUERY_GRAPH'];
  final setDir = env['SEFORIM_TEST_ARTIFACT_SET'];
  final real = ort != null && dir != null && graph != null && graph.isNotEmpty && setDir != null;
  test('real model: open, status, embed, token counts, a lexical page; a wrong identity is a mismatch', () async {
    final modelPath = '$dir/$graph';
    final identity = File('$dir/model.json').readAsStringSync();
    final dims = (jsonDecode(identity) as Map<String, dynamic>)['embedding_dim'] as int;
    final st = await backend.open(
        SemanticOpenRequest(vectorsDir: setDir!, modelPath: modelPath, modelIdentityJson: identity, onnxRuntimePath: ort));
    expect(st.state, isNot(SemanticBackendState.notConfigured));
    expect(st.vectorsLibraryVersion, isNotNull);
    final q = await backend.embed(['shabbat', 'tefillin'], asPassage: false, cancel: SemanticCancelHandle());
    expect(q.dimension, dims);
    expect(q.vectors, hasLength(2));
    expect(q.vectors.first, hasLength(dims));
    // Meivin's passages run on document.fp32.onnx: an install with the query graph only reports it missing.
    final passage = backend.embed(['a passage'], asPassage: true, cancel: SemanticCancelHandle());
    if (graph == 'query.int8.onnx' && !File('$dir/document.fp32.onnx').existsSync()) {
      await expectLater(passage, failsWith(SemanticFailureKind.modelMissing));
    } else {
      expect((await passage).vectors.single, hasLength(dims));
    }
    final t = await backend.queryTokens(['shabbat', 'a b c d']);
    expect(t.counts, hasLength(2));
    expect(t.queryMaxTokens, greaterThan(0));
    final page = await backend.search(
        const SemanticSearchRequest(query: 'shabbat', retrievalMode: HybridRetrieval.lexicalOnly, paginationSessionId: 's1'),
        cancel: SemanticCancelHandle());
    expect(page.response.results, isEmpty, reason: 'the test index is empty');
    await backend.endResultSession('s1');

    // Otzaria's semanticNearest: text points embedded by the model (query and passage role)
    final near = await backend.nearest(
        const [SemanticPoint.text('shabbat'), SemanticPoint.text('a passage', asPassage: true)],
        const SemanticNearestOptions(topK: 3, rescore: true),
        cancel: SemanticCancelHandle());
    expect(near.hits, isEmpty, reason: 'the test index is empty');
    expect(near.unresolved, greaterThan(0), reason: 'the scan found vectors no line holds');
    // Facets that match no book: Otzaria's filter admits nothing, an empty answer (not an error);
    // the input is still checked, and an explicitly empty book list is still refused.
    final none = await backend.nearest(const [SemanticPoint.text('shabbat')],
        const SemanticNearestOptions(topK: 3, pool: SemanticPool.perPoint),
        cancel: SemanticCancelHandle(), facets: const ['/none']);
    expect(none.hits, isEmpty);
    expect(none.perPoint, [isEmpty]);
    expect((none.unresolved, none.truncated), (0, false));
    await expectLater(
        backend.nearest(const [SemanticPoint.text('shabbat')], const SemanticNearestOptions(topK: 0),
            cancel: SemanticCancelHandle(), facets: const ['/none']),
        failsWith(SemanticFailureKind.invalidInput));
    await expectLater(
        backend.nearest(const [SemanticPoint.text('shabbat')], const SemanticNearestOptions(books: []),
            cancel: SemanticCancelHandle()),
        failsWith(SemanticFailureKind.invalidInput));
    // an all-zero vector point is refused in the empty-facet answer too
    await expectLater(
        backend.nearest([SemanticPoint.vector(Float32List(dims))], const SemanticNearestOptions(topK: 3),
            cancel: SemanticCancelHandle(), facets: const ['/none']),
        failsWith(SemanticFailureKind.invalidInput));
    // lexicalCount and votes on a session
    const base = SemanticSearchRequest(
        query: 'shabbat', retrievalMode: HybridRetrieval.semanticOnly, paginationSessionId: 's2', lexicalCount: false);
    final skipped = await backend.search(base, cancel: SemanticCancelHandle());
    expect((skipped.response.lexicalCountSkipped, skipped.response.lexicalTotalCount), (true, 0));
    final voted = await backend.search(
        const SemanticSearchRequest(
            query: 'shabbat',
            retrievalMode: HybridRetrieval.semanticOnly,
            paginationSessionId: 's2',
            lexicalCount: false,
            votes: [SemanticVoteText(1, 'a passage', relevant: true)]),
        cancel: SemanticCancelHandle());
    expect(voted.response.results, isEmpty);
    // the voted line's embedding is kept (Otzaria's vote-embedding cache)
    expect(backend.voteEmbeddingsCached, 1);
    // a later page turns the count on, on the same list
    final counted = await backend.search(
        const SemanticSearchRequest(
            query: 'shabbat',
            retrievalMode: HybridRetrieval.semanticOnly,
            paginationSessionId: 's2',
            votes: [SemanticVoteText(1, 'a passage', relevant: true)]),
        cancel: SemanticCancelHandle());
    expect(counted.response.lexicalCountSkipped, isFalse);
    expect(backend.voteEmbeddingsCached, 1);
    await backend.endResultSession('s2');

    // Otzaria's openSemanticArtifact: the same inputs again return the open session's status
    // (compared as its key: paths as paths, the identity as Otzaria's parsed ModelIdentity:
    // re-serialized, a key outside it added)
    final respelled = jsonEncode({...(jsonDecode(identity) as Map<String, dynamic>), 'note': 'outside the identity'});
    final again = await backend.open(SemanticOpenRequest(
        vectorsDir: '$setDir/', modelPath: modelPath, modelIdentityJson: respelled, onnxRuntimePath: ort));
    expect((again.state, again.vectorsLibraryVersion), (st.state, st.vectorsLibraryVersion));
    // other inputs while it is open: sessionConflict, and the session stays open
    final other = (jsonDecode(identity) as Map<String, dynamic>)..['family_id'] = 'another';
    final otherRequest = SemanticOpenRequest(vectorsDir: setDir, modelPath: modelPath, modelIdentityJson: jsonEncode(other));
    await expectLater(backend.open(otherRequest), failsWith(SemanticFailureKind.sessionConflict));
    expect((await backend.status()).state, st.state);
    // disableSemantic closes it; then the other identity is refused by the field that differs
    await backend.disable();
    expect((await backend.status()).state, SemanticBackendState.notConfigured);
    await expectLater(
        backend.open(otherRequest),
        throwsA(isA<SemanticFailure>()
            .having((f) => f.kind, 'kind', SemanticFailureKind.modelIdentityMismatch)
            .having((f) => f.field, 'field', isNotNull)));
    // the refusal went to the call; the status is Otzaria's notConfigured
    final after = await backend.status();
    expect(after.state, SemanticBackendState.notConfigured);
    expect(after.errorKind, SemanticFailureKind.notConfigured);
    // disabling after the host closed the index (shutdown) with a session open is quiet
    await backend.open(
        SemanticOpenRequest(vectorsDir: setDir, modelPath: modelPath, modelIdentityJson: identity, onnxRuntimePath: ort));
    index.close();
    await backend.disable();
    expect((await backend.status()).state, SemanticBackendState.notConfigured);
  }, skip: real
          ? false
          : 'set SEFORIM_TEST_ORT, SEFORIM_TEST_QUERY_MODEL, SEFORIM_TEST_QUERY_GRAPH, SEFORIM_TEST_ARTIFACT_SET '
              '(semantic-query-parity sets them; its query_model_test fails when they are missing)');
}

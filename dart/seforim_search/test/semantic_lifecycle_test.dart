import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

// Otzaria 7.6.1's session lifecycle on the install fixtures (seforim-vectors install_tests.rs):
// semanticCoveredBooks + its set key, retirePrevious(Opened)SemanticGeneration,
// semanticStatus / disableSemantic, compactSemanticVectors, verifySemanticVectors.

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
  while (!Directory('${dir.path}/semantic/seforim-vectors').existsSync()) {
    dir = dir.parent;
  }
  return dir.path;
}

/// Daas's recipe (daas_v43_manifest.json): one this build implements, so a coverage count opens.
const _daasChunking = 5649720201833056504;

void main() {
  final native = _nativePath();
  late Directory tmp;
  setUp(() => tmp = Directory.systemTemp.createTempSync('se_lifecycle_'));
  tearDown(() => tmp.deleteSync(recursive: true));
  final fixtures = '${_repoRoot()}/semantic/seforim-vectors/tests/data/install';

  /// base v1 then delta v1-v2: CURRENT = gen 2, PREVIOUS = gen 1.
  String installed(String name) {
    final dir = '${tmp.path}/$name';
    for (final r in ['base-v1', 'delta-v1-v2']) {
      final seg = '${tmp.path}/$name-$r.oxv';
      expandOxv('$fixtures/$r.oxv.zst', seg);
      installVectorSegment(dir, seg, File('$fixtures/$r.manifest.json').readAsStringSync());
    }
    return dir;
  }

  /// Gives CURRENT's generation Daas's recipe (the fixtures' test recipe is none this build has).
  void daasRecipe(String dir) {
    final pointer = jsonDecode(File('$dir/CURRENT').readAsStringSync()) as Map<String, dynamic>;
    final setFile = File('$dir/${pointer['set']}');
    final doc = jsonDecode(setFile.readAsStringSync()) as Map<String, dynamic>;
    (doc['identity']['model'] as Map<String, dynamic>)['chunking_identity'] = _daasChunking;
    final bytes = utf8.encode(jsonEncode(doc));
    setFile.writeAsBytesSync(bytes);
    pointer['set_sha256'] = sha256.convert(bytes).toString();
    File('$dir/CURRENT').writeAsStringSync(jsonEncode(pointer));
  }

  test('covered books: named books, the set key, live vectors of the served generation', () {
    if (native == null) return markTestSkipped('native library not built');
    SeforimNative.load(native);
    expect(() => semanticCoveredBooks('${tmp.path}/none', (_) {}),
        throwsA(predicate((Object e) => vectorInstallErrorKind(e) == 'missing')));
    final dir = installed('set');
    daasRecipe(dir);
    final covered = semanticCoveredBooks(dir, (c) {
      c.addBook(['a line of text that no vector of the fixtures holds'], [0], filePath: 'books/a.txt');
      c.addBookRows([utf8.encode('another line no vector holds either')], const [], 'books/b.txt');
    });
    expect(covered.filePaths, isEmpty);
    expect((covered.generation, covered.vectorsLibraryVersion, covered.recoveredFromPrevious), (2, 2, false));
    final digest = readVectorsDirInfo(dir).identityDigest;
    // the identity digest, then sha256 / dead slots of each of the generation's two segments
    expect(covered.setKey, matches(RegExp('^$digest(:[0-9a-f]{64}/[0-9]+){2}\$')));
    // retiring PREVIOUS keeps the key; a compaction changes it
    expect(retirePreviousVectorGeneration(dir).retired, isTrue);
    expect(semanticCoveredBooks(dir, (_) {}).setKey, covered.setKey);
    compactVectorSet(dir, policy: const VectorCompactionPolicy(force: true));
    daasRecipe(dir);
    expect(semanticCoveredBooks(dir, (_) {}).setKey, isNot(covered.setKey));
  });

  test('status, retire (opened or not), compaction followed by the index, disable', () {
    if (native == null) return markTestSkipped('native library not built');
    SeforimNative.load(native);
    final dir = installed('set');
    final index = SeforimIndex.create('${tmp.path}/index');
    addTearDown(index.close);
    expect(index.semanticStatus().state, SemanticState.notConfigured);
    expect(() => index.retirePreviousOpenedSemanticGeneration(dir), throwsA(isA<SemanticNotConfiguredException>()));
    expect(() => retirePreviousVectorGeneration('${tmp.path}/none'),
        throwsA(predicate((Object e) => vectorInstallErrorKind(e) == 'missing')));

    daasRecipe(dir);
    index.openVectors(dir);
    final s = index.semanticStatus();
    // a set open without the query model: enabled, not yet served (Otzaria's `empty`)
    expect((s.state, s.enabled, s.modelLoaded, s.vectorsLibraryVersion, s.vectorSegments), (SemanticState.empty, true, false, 2, 2));
    expect(() => index.retirePreviousOpenedSemanticGeneration('${tmp.path}/other'),
        throwsA(isA<SemanticNotConfiguredException>()));
    final token = SearchCancelToken()..cancel();
    expect(() => index.retirePreviousOpenedSemanticGeneration(dir, cancel: token), throwsA(isA<SearchCancelledException>()));
    expect(File('$dir/PREVIOUS').existsSync(), isTrue);
    // another spelling of the same directory is the same session
    final spelled = Platform.isWindows ? '${dir.replaceAll('/', r'\').toUpperCase()}\\' : '$dir/';
    final r = index.retirePreviousOpenedSemanticGeneration(spelled);
    expect((r.generation, r.retired, r.retiredGeneration), (2, true, 1));
    expect(r.bytesFreed, greaterThan(0));
    expect(File('$dir/PREVIOUS').existsSync() || Directory('$dir/gen-000001').existsSync(), isFalse);
    final again = index.retirePreviousSemanticGeneration(dir);
    expect((again.retired, again.retiredGeneration, again.bytesFreed), (false, null, 0));

    expect(() => index.compactSemanticVectors(dir, policy: const VectorCompactionPolicy(maxDeadRatio: -1)),
        throwsA(isA<SeforimEngineException>()
            .having((e) => vectorInstallErrorKind(e), 'kind', 'invalid')
            .having((e) => e.message, 'message', contains('policy.max_dead_ratio'))));
    final c = index.compactSemanticVectors(dir, policy: const VectorCompactionPolicy(force: true));
    expect(c.compacted, isTrue);
    // the index follows the set onto the compacted generation
    expect(index.vectorInfo()!.generation, c.generation);
    expect(index.semanticStatus().vectorSegments, 1);

    index.disableSemantic();
    expect(index.semanticStatus().state, SemanticState.notConfigured);
    expect(Directory(dir).existsSync(), isTrue, reason: 'disabling leaves the files');
    index.disableSemantic();
  });

  test('verify: a damaged segment is condemned until an install writes it again', () {
    if (native == null) return markTestSkipped('native library not built');
    SeforimNative.load(native);
    final index = SeforimIndex.create('${tmp.path}/index');
    addTearDown(index.close);
    expect(() => index.verifySemanticVectors('${tmp.path}/none'),
        throwsA(predicate((Object e) => vectorInstallErrorKind(e) == 'missing')));
    final dir = installed('set');
    final v = index.verifySemanticVectors(dir);
    expect((v.generation, v.segments), (2, 2));
    expect(v.bytesChecked, greaterThan(0));
    expect(() => index.verifySemanticVectors(dir, cancel: SearchCancelToken()..cancel()),
        throwsA(isA<SearchCancelledException>()));
    // flip a byte of the delta's vectors section (kind 0x0012 in the section directory)
    final current = jsonDecode(File('$dir/CURRENT').readAsStringSync()) as Map<String, dynamic>;
    final doc = jsonDecode(File('$dir/${current['set']}').readAsStringSync()) as Map<String, dynamic>;
    final delta = (doc['segments'] as List)[1] as Map<String, dynamic>;
    final file = File('$dir/${delta['file']}');
    final b = file.readAsBytesSync();
    final view = ByteData.sublistView(b);
    final sections = view.getUint32(28, Endian.little);
    final at = [for (var i = 0; i < sections; i++) 224 + i * 40]
        .firstWhere((at) => view.getUint16(at, Endian.little) == 0x0012);
    b[view.getUint64(at + 8, Endian.little)] ^= 0x40;
    file.writeAsBytesSync(b);
    expect(() => index.verifySemanticVectors(dir),
        throwsA(predicate((Object e) => vectorInstallErrorKind(e) == 'corrupt')));
    final verdict = File('$dir/segments/${delta['id']}.corrupt');
    expect(verdict.existsSync(), isTrue);
    expect((jsonDecode(verdict.readAsStringSync()) as Map)['sha256'], sha256.convert(b).toString());
    // every later open passes the generation over: the set serves the base (gen 1)
    final info = readVectorsDirInfo(dir);
    expect((info.generation, info.recoveredFromPrevious), (1, true));
    expect(index.verifySemanticVectors(dir).generation, 1);
    // installing the delta again repairs the segment and withdraws the verdict
    final seg = '${tmp.path}/again.oxv';
    expandOxv('$fixtures/delta-v1-v2.oxv.zst', seg);
    installVectorSegment(dir, seg, File('$fixtures/delta-v1-v2.manifest.json').readAsStringSync());
    expect(verdict.existsSync(), isFalse);
    expect(readVectorsDirInfo(dir).recoveredFromPrevious, isFalse);
    expect(index.verifySemanticVectors(dir).segments, 2);
  });
}

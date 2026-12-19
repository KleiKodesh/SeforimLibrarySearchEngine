// Live network checks of the Otzaria lifecycle layer against the real GitHub:
// Otzaria's catalog at a commit, model files downloaded and SHA-256 checked,
// vector releases of recent library versions located (manifest digests
// checked), delta chains looked up. Runs only with SEFORIM_TEST_NETWORK=1
// (the otzaria-lifecycle workflow); SEFORIM_TEST_OTZARIA_REV = an Otzaria
// commit; GITHUB_TOKEN (optional) raises the API rate limit.
library;

import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;
import 'package:seforim_search/otzaria_semantic.dart';
import 'package:test/test.dart';

class _Auth extends http.BaseClient {
  _Auth(this.token);
  final String? token;
  final _inner = http.Client();
  @override
  Future<http.StreamedResponse> send(http.BaseRequest r) {
    if (token != null && r.url.host == 'api.github.com') r.headers['Authorization'] = 'Bearer $token';
    return _inner.send(r);
  }

  @override
  void close() => _inner.close();
}

void main() {
  final env = Platform.environment;
  final on = env['SEFORIM_TEST_NETWORK'] == '1';
  final token = env['GITHUB_TOKEN'];
  http.Client client() => _Auth(token);
  late Directory tmp;
  setUp(() => tmp = Directory.systemTemp.createTempSync('otz-net-'));
  tearDown(() => tmp.deleteSync(recursive: true));

  Future<SemanticModelCatalog> catalog() async {
    final rev = env['SEFORIM_TEST_OTZARIA_REV'] ?? '';
    final raw = await SemanticCatalogClient(
            clientFactory: client, revision: rev, bundled: () async => throw StateError('no revision given'))
        .fetch();
    return SemanticModelCatalog.parse(raw);
  }

  test('Otzaria catalog at a commit parses; its model files download with their SHA-256', () async {
    final c = await catalog();
    print('catalog revision ${c.revision}, recommended ${c.recommended}, profiles ${c.profiles.keys.toList()}');
    expect(c.preferred, isNotNull);
    final p = c.preferred!;
    final dl = httpSemanticFileDownloader(clientFactory: client);
    for (final f in [p.release.identity, p.release.license]) {
      final dest = '${tmp.path}/${f.name}';
      await dl(url: p.release.urlOf(f), destPath: dest, resumeIdentity: f.sha256, expectedSize: f.size, expectedSha256: f.sha256);
      print('downloaded ${f.name}: ${File(dest).lengthSync()} bytes, sha256 ok');
    }
    expect(File('${tmp.path}/model.json').readAsStringSync(), p.identity.rawJson);
    // A wrong checksum on the real file is caught.
    await expectLater(
        dl(url: p.release.urlOf(p.release.license), destPath: '${tmp.path}/bad', resumeIdentity: 'x', expectedSha256: '0' * 64),
        throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.checksumMismatch)));
  }, skip: on ? false : 'set SEFORIM_TEST_NETWORK=1', timeout: const Timeout(Duration(minutes: 3)));

  test('Meivin model files: identity and license match the built-in release table', () async {
    final r = kMeivinModelReleases[SemanticQuantization.int8]!;
    final dl = httpSemanticFileDownloader(clientFactory: client);
    for (final f in [r.identity, r.license]) {
      await dl(
          url: r.urlOf(f), destPath: '${tmp.path}/${f.name}', resumeIdentity: f.sha256, expectedSize: f.size, expectedSha256: f.sha256);
    }
    final id = SemanticModelIdentity.parse(File('${tmp.path}/model.json').readAsStringSync());
    print('meivin family ${id.familyId}, chunking ${id.chunkingIdentity}, dims ${id.embeddingDim}');
    expect(id.packageFor(SemanticQuantization.int8), isNotNull);
  }, skip: on ? false : 'set SEFORIM_TEST_NETWORK=1', timeout: const Timeout(Duration(minutes: 3)));

  test('Meivin tokenizer.json.zip: the published zip extracts to the published tokenizer', () async {
    final r = kMeivinModelReleases[SemanticQuantization.int8]!;
    final z = r.tokenizer.zipped!;
    final dl = httpSemanticFileDownloader(clientFactory: client);
    final archive = '${tmp.path}/${z.name}';
    await dl(url: r.urlOf(z), destPath: archive, resumeIdentity: z.sha256, expectedSize: z.size, expectedSha256: z.sha256);
    final dest = '${tmp.path}/${r.tokenizer.name}';
    expect(await extractSingleZipEntry(archive, r.tokenizer.name, r.tokenizer.size, dest), isTrue);
    expect(await semanticFileSha256(dest), r.tokenizer.sha256);
    print('tokenizer.json.zip: ${z.size} bytes -> ${r.tokenizer.size} bytes, sha256 ok');
  }, skip: on ? false : 'set SEFORIM_TEST_NETWORK=1', timeout: const Timeout(Duration(minutes: 3)));

  test('vector releases of recent library versions: located, digests checked, delta chains looked up', () async {
    final r = await client().get(Uri.parse('${SemanticVectorsReleaseLocator.defaultApiBase}/releases?per_page=100'),
        headers: {'Accept': 'application/vnd.github+json'});
    expect(r.statusCode, 200, reason: r.body);
    final releases = jsonDecode(r.body) as List;
    final versions = <int>{
      for (final x in releases)
        if (SemanticVectorsReleaseLocator.versionOfTag((x as Map)['tag_name'] as String) case final int v) v
    }.toList()
      ..sort((a, b) => b.compareTo(a));
    print('library versions on page 1: ${versions.take(10).toList()}');
    expect(versions, isNotEmpty);

    // Candidates: the catalog's models and Meivin (windows family).
    final dl = httpSemanticFileDownloader(clientFactory: client);
    final meivin = kMeivinModelReleases[SemanticQuantization.int8]!;
    await dl(
        url: meivin.urlOf(meivin.identity),
        destPath: '${tmp.path}/meivin.json',
        resumeIdentity: 'm',
        expectedSize: meivin.identity.size,
        expectedSha256: meivin.identity.sha256);
    final mid = SemanticModelIdentity.parse(File('${tmp.path}/meivin.json').readAsStringSync());
    // Meivin's windowed vectors are of Otzaria's bundled windows identity (SemanticModelTarget.meivin(windowsIdentityJson:)).
    final w = await client().get(Uri.https('raw.githubusercontent.com',
        '/Otzaria/otzaria/${env['SEFORIM_TEST_OTZARIA_REV']}/assets/semantic/meivin-qa491-windows-onnx/model.json'));
    expect(w.statusCode, 200);
    final wid = SemanticModelIdentity.parse(w.body);
    final c = await catalog();
    final candidates = <SemanticVectorsCandidate>[
      for (final p in c.profiles.values)
        (family: p.family, modelFamilyId: p.identity.familyId, chunkingIdentity: p.identity.chunkingIdentity),
      (family: SemanticVectorsFamily.windows, modelFamilyId: wid.familyId, chunkingIdentity: wid.chunkingIdentity),
      (family: SemanticVectorsFamily.anchor, modelFamilyId: mid.familyId, chunkingIdentity: mid.chunkingIdentity),
    ];
    final loc = SemanticVectorsReleaseLocator(clientFactory: client, cachedReleases: () async => releases);
    var found = 0, foundWindows = 0;
    for (final v in versions.take(6)) {
      for (final cand in candidates) {
        SemanticVectorsRelease? rel;
        try {
          rel = await loc.findForLibraryVersion(v, candidates: [cand]);
        } on SemanticFailure catch (f) {
          print('v$v ${cand.family.releaseTagPrefix}: ${f.kind.name} ${f.message}');
          continue;
        }
        if (rel == null) {
          print('v$v ${cand.family.releaseTagPrefix}: not published');
          continue;
        }
        found++;
        if (cand.family == SemanticVectorsFamily.windows) foundWindows++;
        print('v$v ${rel.releaseTag}: ${rel.kind}, ${rel.files.length} file(s), ${rel.downloadSize} bytes, '
            'manifest sha256 ${rel.publishedManifestSha256}, model ${rel.modelFamilyId}');
        expect(rel.toLibraryVersion, v);
        expect(rel.modelFamilyId, cand.modelFamilyId);
        final chain = await loc.findDeltaChain(target: rel, installedVersion: v - 1);
        print('  delta chain from v${v - 1}: ${chain == null ? 'none (base download)' : [
            for (final d in chain) '${d.fromLibraryVersion}-${d.toLibraryVersion} ${d.downloadSize} bytes'
          ]}');
      }
    }
    print('releases found: $found');
    expect(found, greaterThan(0), reason: 'no vector release of any candidate in the 6 newest library versions');
    expect(foundWindows, greaterThan(0), reason: 'no Meivin windowed release with its windows identity');
  }, skip: on ? false : 'set SEFORIM_TEST_NETWORK=1', timeout: const Timeout(Duration(minutes: 6)));
}

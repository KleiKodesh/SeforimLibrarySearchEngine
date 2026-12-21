// The Otzaria-shaped lifecycle layer (package:seforim_search/otzaria_semantic.dart)
// on local fixtures: catalog, release locator (a fake GitHub), downloads,
// staged import, model install, vectors update with deltas, model switching,
// update frequency. No network and no native library.
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:seforim_search/otzaria_semantic.dart';
import 'package:test/test.dart';

String sha(List<int> b) => sha256.convert(b).toString();
List<int> bytes(String s) => utf8.encode(s);

// A catalog model whose files are fake bytes; every checksum is computed, so the
// profile is consistent and each test breaks one rule.
final graphBytes = bytes('graph bytes');
final tokenizerBytes = bytes('{"tokenizer": true}');
final licenseBytes = bytes('license text');
const chunking = 5649720201833056504; // recipe (4, 3)
final graphFile = SemanticModelFile(name: 'model.onnx', size: graphBytes.length, sha256: sha(graphBytes));
final tokenizerFile =
    SemanticModelFile(name: 'tokenizer.json', size: tokenizerBytes.length, sha256: sha(tokenizerBytes));

String identityJson({String family = 'test/Model-A', int dim = 8, int chunk = chunking, int textVersion = 3}) =>
    const JsonEncoder.withIndent('  ').convert({
      'family_id': family,
      'tokenizer_checksum': sha(tokenizerBytes),
      'embedding_dim': dim,
      'pooling': 'in-graph',
      'max_tokens': 512,
      'query_max_tokens': 128,
      'embedding_text_version': textVersion,
      'normalization_version': 4,
      'chunking_identity': chunk,
      'query_packages': [
        {'checksum': onnxPackageChecksum([graphFile, tokenizerFile]), 'quantization': 'int8'},
      ],
    });

Map<String, dynamic> fileEntry(String name, List<int> b) => {'name': name, 'size': b.length, 'sha256': sha(b)};

Map<String, dynamic> profile({String id = 'model-a', String? identity, String? baseUrl}) {
  final raw = identity ?? identityJson();
  return {
    'id': id,
    'label': 'Model $id',
    'baseUrl': baseUrl ?? 'https://github.com/Otzaria/otzaria-semantic-search/releases/download/model-$id',
    'vectorReleasePrefix': 'vectors-$id-',
    'identityJson': raw,
    'graph': fileEntry('model.onnx', graphBytes),
    'tokenizer': fileEntry('tokenizer.json', tokenizerBytes),
    'identity': fileEntry('model.json', bytes(raw)),
    'license': fileEntry('LICENSE', licenseBytes),
  };
}

String catalog(List<Map<String, dynamic>> profiles, {int revision = 1, String? recommended}) => jsonEncode({
      'schemaVersion': 1,
      'revision': revision,
      'recommended': recommended ?? profiles.first['id'],
      'profiles': profiles,
    });

/// A fake GitHub for Otzaria/SeforimLibrary: releases, manifests and files.
class FakeGitHub {
  final releases = <Map<String, dynamic>>[];
  final files = <String, List<int>>{};
  final requests = <String>[];
  static const api = 'https://api.github.com/repos/Otzaria/SeforimLibrary';

  void library(int version) => releases.add({'tag_name': 'v$version-lib', 'assets': []});

  /// A vector release of [prefix] for library version [to] (a base when [from] is null).
  Map<String, dynamic> vectors(String prefix, int to,
      {int? from, String identityDigest = 'digest-a', String family = 'test/Model-A', bool notesDigest = true,
      String? wrongDigest, List<int>? segment}) {
    final tag = 'v$to-lib';
    final seg = segment ?? bytes('segment $prefix $from-$to');
    final segName = from == null ? 'otzaria-vectors-v$to.oxv' : 'otzaria-vectors-v$from-v$to.oxv';
    final manifestName =
        from == null ? 'otzaria-vectors-v$to-base.manifest.json' : 'otzaria-vectors-v$from-v$to.manifest.json';
    final manifest = jsonEncode({
      'kind': from == null ? 'base' : 'delta',
      'toLibraryVersion': to,
      if (from != null) 'fromLibraryVersion': from,
      'libraryReleaseTag': tag,
      'identityDigest': identityDigest,
      'identity': {
        'model': {'family_id': family, 'chunking_identity': chunking}
      },
      'segment': {'size': seg.length},
      'files': [
        {'file': segName, 'size': seg.length, 'sha256': sha(seg)}
      ],
    });
    final releaseTag = '$prefix$tag';
    final base = 'https://github.com/Otzaria/SeforimLibrary/releases/download/$releaseTag';
    files['$base/$manifestName'] = bytes(manifest);
    files['$base/$segName'] = seg;
    final release = {
      'tag_name': releaseTag,
      'body': notesDigest ? '$manifestName sha256: ${wrongDigest ?? sha(bytes(manifest))}' : 'no digest here',
      'assets': [
        {'name': manifestName, 'browser_download_url': '$base/$manifestName', 'id': 1},
        {'name': segName, 'browser_download_url': '$base/$segName', 'id': 2},
      ],
    };
    releases.add(release);
    return release;
  }

  http.Client client() => MockClient((r) async {
        final url = r.url.toString();
        requests.add('${r.method} $url');
        if (r.method == 'HEAD') return http.Response('', 200);
        if (url.startsWith('$api/releases?')) {
          final page = int.parse(r.url.queryParameters['page']!);
          return http.Response(jsonEncode(page == 1 ? releases : []), 200);
        }
        if (url.startsWith('$api/releases/tags/')) {
          final tag = Uri.decodeComponent(url.substring('$api/releases/tags/'.length));
          final hit = releases.where((x) => x['tag_name'] == tag).firstOrNull;
          return hit == null ? http.Response('{}', 404) : http.Response(jsonEncode(hit), 200);
        }
        final f = files[url];
        if (f == null) return http.Response('', 404);
        final range = r.headers['range'];
        if (range != null) {
          final from = int.parse(RegExp(r'bytes=(\d+)-').firstMatch(range)!.group(1)!);
          return http.Response.bytes(f.sublist(from), 206);
        }
        return http.Response.bytes(f, 200);
      });
}

SemanticVectorsCandidate candidate(String prefix, {String family = 'test/Model-A'}) => (
      family: SemanticVectorsFamily(
          identityAsset: 'test', releaseTagPrefix: prefix, deltaReleaseTagPrefix: '${prefix}delta-'),
      modelFamilyId: family,
      chunkingIdentity: chunking,
    );

/// A one-entry zip (no data descriptor), deflated or stored.
List<int> zipOf(String name, List<int> data, {bool deflate = true}) {
  final body = deflate ? ZLibEncoder(raw: true).convert(data) : data;
  final n = name.codeUnits;
  final crc = _crc32(data);
  List<int> u16(int v) => [v & 255, v >> 8 & 255];
  List<int> u32(int v) => [v & 255, v >> 8 & 255, v >> 16 & 255, v >> 24 & 255];
  final method = deflate ? 8 : 0;
  final local = [...u32(0x04034b50), ...u16(20), ...u16(0), ...u16(method), ...u16(0), ...u16(0), ...u32(crc),
    ...u32(body.length), ...u32(data.length), ...u16(n.length), ...u16(0), ...n, ...body];
  final central = [...u32(0x02014b50), ...u16(20), ...u16(20), ...u16(0), ...u16(method), ...u16(0), ...u16(0),
    ...u32(crc), ...u32(body.length), ...u32(data.length), ...u16(n.length), ...u16(0), ...u16(0), ...u16(0),
    ...u16(0), ...u32(0), ...u32(0), ...n];
  final end = [...u32(0x06054b50), ...u16(0), ...u16(0), ...u16(1), ...u16(1), ...u32(central.length),
    ...u32(local.length), ...u16(0)];
  return [...local, ...central, ...end];
}

int _crc32(List<int> data) {
  var c = 0xffffffff;
  for (final b in data) {
    c ^= b;
    for (var k = 0; k < 8; k++) {
      c = c & 1 != 0 ? 0xedb88320 ^ (c >> 1) : c >> 1;
    }
  }
  return c ^ 0xffffffff;
}

void main() {
  late Directory tmp;
  setUp(() => tmp = Directory.systemTemp.createTempSync('otz-life-'));
  tearDown(() => tmp.deleteSync(recursive: true));

  group('catalog', () {
    test('a consistent profile parses; the recommended one is preferred', () {
      final c = SemanticModelCatalog.parse(catalog([profile(), profile(id: 'model-b', identity: identityJson(family: 'test/B'))],
          recommended: 'model-b'));
      expect(c.profiles.keys, ['model-a', 'model-b']);
      expect(c.preferred!.identity.familyId, 'test/B');
      expect(c.preferred!.folder, 'semantic-catalog-model-b');
      expect(c.preferred!.family.releaseTagPrefix, 'vectors-model-b-');
      expect(c.preferred!.identity.chunkingIdentity, chunking);
    });

    test('each broken rule is refused', () {
      void refused(Map<String, dynamic> p, String why) =>
          expect(() => SemanticModelCatalog.parse(catalog([p])), throwsFormatException, reason: why);
      refused(profile(identity: identityJson(chunk: 12345)), 'unknown recipe needs an app update');
      refused(profile(identity: identityJson(textVersion: 2)), 'recipe versions disagree');
      refused(profile(identity: identityJson(family: 'otzaria/Meivin-Embed-QA491-native256')), 'bundled family');
      refused(profile(baseUrl: 'https://example.com/Otzaria/otzaria-semantic-search/releases/download/x'), 'origin');
      refused(profile(baseUrl: 'https://github.com/Otzaria/otzaria-semantic-search/releases/download/latest'), 'latest');
      refused(profile()..['graph'] = fileEntry('model.onnx', bytes('other graph')), 'package checksum');
      refused(profile()..['identity'] = fileEntry('model.json', bytes('x')), 'identity file');
      refused(profile()..['id'] = 'Bad_ID', 'slug');
      refused(profile()..['vectorReleasePrefix'] = 'vectors-x', 'prefix');
      expect(() => SemanticModelCatalog.parse(catalog([profile(), profile(id: 'model-c')])), throwsFormatException,
          reason: 'duplicate family');
      expect(() => SemanticModelCatalog.parse(catalog([profile()], recommended: 'nope')), throwsFormatException);
    });

    test('u64 chunking identities at and above 2^63 keep their bits', () {
      final raw = '{"chunking_identity": 13334152532150206612}';
      expect(readChunkingIdentity((jsonDecode(raw) as Map)['chunking_identity'], raw), -5112591541559345004);
    });

    test('store: caches, refuses rollback and a changed profile ID, keeps history', () async {
      final store = SemanticCatalogStore(File('${tmp.path}/cache.json'),
          SemanticCatalogClient(bundled: () async => catalog([profile()])));
      await store.refresh();
      expect(store.preferred!.id, 'model-a');
      await store.refresh(rawJson: catalog([profile(id: 'model-b', identity: identityJson(family: 'test/B'))], revision: 2));
      expect(store.profiles.map((p) => p.id).toSet(), {'model-a', 'model-b'}, reason: 'history keeps the old model');
      expect(store.forFamily('test/Model-A')!.id, 'model-a');
      await expectLater(store.refresh(rawJson: catalog([profile()], revision: 1)), throwsFormatException);
      await expectLater(
          store.refresh(rawJson: catalog([profile(identity: identityJson(dim: 16))], revision: 3)), throwsFormatException,
          reason: 'profile model-a changed content');
      final again = SemanticCatalogStore(File('${tmp.path}/cache.json'),
          SemanticCatalogClient(bundled: () async => throw StateError('not read')));
      await again.load();
      expect(again.current!.revision, 2);
      expect(again.forFolder('semantic-catalog-model-a'), isNotNull);
      await again.markMigration();
      expect(again.migrationRevision, 2);
    });
  });

  group('release locator', () {
    test('finds the base of a library version and checks the published digest', () async {
      final gh = FakeGitHub()..library(5);
      gh.vectors('vectors-a-', 5);
      final loc = SemanticVectorsReleaseLocator(clientFactory: gh.client, webBase: null);
      final r = (await loc.findForLibraryVersion(5, candidates: [candidate('vectors-a-')]))!;
      expect(r.kind, 'base');
      expect(r.releaseTag, 'vectors-a-v5-lib');
      expect(r.libraryTag, 'v5-lib');
      expect(r.modelFamilyId, 'test/Model-A');
      expect(r.chunkingIdentity, chunking);
      expect(r.files.single.name, 'otzaria-vectors-v5.oxv');
      expect(await loc.findForLibraryVersion(6, candidates: [candidate('vectors-a-')]), isNull);
    });

    test('a digest that differs, or none, is refused; another model is incompatible', () async {
      final gh = FakeGitHub()..library(5);
      gh.vectors('vectors-a-', 5, wrongDigest: 'f' * 64);
      gh.vectors('vectors-b-', 5, notesDigest: false);
      gh.vectors('vectors-c-', 5, family: 'test/Other');
      final loc = SemanticVectorsReleaseLocator(clientFactory: gh.client, webBase: null);
      Future<SemanticFailureKind> kind(String p) async {
        try {
          await loc.findForLibraryVersion(5, candidates: [candidate(p)]);
        } on SemanticFailure catch (f) {
          return f.kind;
        }
        return SemanticFailureKind.internal;
      }

      expect(await kind('vectors-a-'), SemanticFailureKind.artifactNotPublished);
      expect(await kind('vectors-b-'), SemanticFailureKind.releaseUnverified);
      expect(await kind('vectors-c-'), SemanticFailureKind.artifactIncompatible);
    });

    test('a later candidate is used when the first is not published', () async {
      final gh = FakeGitHub()..library(5);
      gh.vectors('vectors-b-', 5);
      final loc = SemanticVectorsReleaseLocator(clientFactory: gh.client, webBase: null);
      final r = await loc.findForLibraryVersion(5, candidates: [candidate('vectors-a-'), candidate('vectors-b-')]);
      expect(r!.releaseTag, 'vectors-b-v5-lib');
    });

    test('delta chain: oldest first; too big or broken = null', () async {
      final gh = FakeGitHub()
        ..library(5)
        ..library(6)
        ..library(7);
      gh.vectors('vectors-a-', 7, segment: List.filled(1000, 1));
      gh.vectors('vectors-a-delta-', 6, from: 5);
      gh.vectors('vectors-a-delta-', 7, from: 6);
      final loc = SemanticVectorsReleaseLocator(clientFactory: gh.client, webBase: null);
      final target = (await loc.findForLibraryVersion(7, candidates: [candidate('vectors-a-')]))!;
      final chain = (await loc.findDeltaChain(target: target, installedVersion: 5))!;
      expect([for (final d in chain) '${d.fromLibraryVersion}-${d.toLibraryVersion}'], ['5-6', '6-7']);
      expect(chain.every((d) => d.isDelta), isTrue);
      expect(await loc.findDeltaChain(target: target, installedVersion: 4), isNull, reason: 'no delta from 4');
      expect(await loc.findDeltaChain(target: target, installedVersion: 7), isNull);
      final small = (await SemanticVectorsReleaseLocator(
              clientFactory: (FakeGitHub()
                    ..library(6)
                    ..library(7)
                    ..vectors('vectors-a-', 7, segment: [1])
                    ..vectors('vectors-a-delta-', 7, from: 6))
                  .client,
              webBase: null)
          .findForLibraryVersion(7, candidates: [candidate('vectors-a-')]))!;
      expect(small.downloadSize, 1);
      final gh2 = FakeGitHub()
        ..library(6)
        ..library(7);
      gh2.vectors('vectors-a-', 7, segment: [1]);
      gh2.vectors('vectors-a-delta-', 7, from: 6);
      final loc2 = SemanticVectorsReleaseLocator(clientFactory: gh2.client, webBase: null);
      final t2 = (await loc2.findForLibraryVersion(7, candidates: [candidate('vectors-a-')]))!;
      expect(await loc2.findDeltaChain(target: t2, installedVersion: 6), isNull,
          reason: 'deltas larger than half the base: download the base');
      final gh3 = FakeGitHub()
        ..library(6)
        ..library(7);
      gh3.vectors('vectors-a-', 7, segment: List.filled(1000, 1));
      gh3.vectors('vectors-a-delta-', 7, from: 6, identityDigest: 'other');
      final loc3 = SemanticVectorsReleaseLocator(clientFactory: gh3.client, webBase: null);
      final t3 = (await loc3.findForLibraryVersion(7, candidates: [candidate('vectors-a-')]))!;
      expect(await loc3.findDeltaChain(target: t3, installedVersion: 6), isNull, reason: 'delta of another identity');
    });

    test('a 404 HEAD with GitHub\'s header skips the API call', () async {
      final api = <String>[];
      final client = MockClient((r) async {
        if (r.method == 'HEAD') return http.Response('', 404, headers: {'x-github-request-id': '1'});
        api.add(r.url.toString());
        return http.Response(jsonEncode([
          {'tag_name': 'v5-lib'}
        ]), 200);
      });
      final loc = SemanticVectorsReleaseLocator(clientFactory: () => client);
      expect(await loc.findForLibraryVersion(5, candidates: [candidate('vectors-a-')]), isNull);
      expect(api.where((u) => u.contains('/releases/tags/')), isEmpty);
    });

    test('published digest in release notes', () {
      final a = 'a' * 64, b = 'b' * 64;
      expect(SemanticVectorsReleaseLocator.parsePublishedManifestSha256('x.json $a\ny.json $b', 'y.json'), b);
      expect(SemanticVectorsReleaseLocator.parsePublishedManifestSha256('only $a', 'z.json'), a);
      expect(SemanticVectorsReleaseLocator.parsePublishedManifestSha256('$a $b', 'z.json'), isNull);
      expect(SemanticVectorsReleaseLocator.versionOfTag('v123-2026'), 123);
    });
  });

  group('download', () {
    test('resumes a partial file with a Range request, checks size and SHA-256', () async {
      final data = List<int>.generate(5000, (i) => i % 251);
      final ranges = <String?>[];
      final client = MockClient((r) async {
        ranges.add(r.headers['range']);
        final range = r.headers['range'];
        if (range == null) return http.Response.bytes(data, 200);
        final from = int.parse(range.substring(6, range.length - 1));
        return http.Response.bytes(data.sublist(from), 206);
      });
      final dl = httpSemanticFileDownloader(clientFactory: () => client);
      final dest = '${tmp.path}/f.bin';
      File('$dest.part').writeAsBytesSync(data.sublist(0, 1200));
      File('$dest.part.id').writeAsStringSync('id-1');
      final seen = <int>[];
      await dl(
          url: 'https://x/f.bin',
          destPath: dest,
          resumeIdentity: 'id-1',
          expectedSize: data.length,
          expectedSha256: sha(data),
          onProgress: (r, _) => seen.add(r));
      expect(ranges, ['bytes=1200-']);
      expect(File(dest).readAsBytesSync(), data);
      expect(File('$dest.part').existsSync(), isFalse);
      expect(seen.last, data.length);
    });

    test('another identity restarts; a wrong SHA-256 deletes the partial file', () async {
      final data = bytes('payload');
      final ranges = <String?>[];
      final client = MockClient((r) async {
        ranges.add(r.headers['range']);
        return http.Response.bytes(data, 200);
      });
      final dl = httpSemanticFileDownloader(clientFactory: () => client);
      final dest = '${tmp.path}/g.bin';
      File('$dest.part').writeAsBytesSync([1, 2]);
      File('$dest.part.id').writeAsStringSync('old');
      await expectLater(
          dl(url: 'https://x/g', destPath: dest, resumeIdentity: 'new', expectedSize: data.length, expectedSha256: '0' * 64),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.checksumMismatch)));
      expect(ranges, [null]);
      expect(File('$dest.part').existsSync(), isFalse);
      expect(File(dest).existsSync(), isFalse);
    });

    test('cancel and 404', () async {
      final dl = httpSemanticFileDownloader(clientFactory: () => MockClient((r) async => http.Response('', 404)));
      await expectLater(dl(url: 'https://x/h', destPath: '${tmp.path}/h', resumeIdentity: 'i'),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.artifactNotPublished)));
      await expectLater(dl(url: 'https://x/h', destPath: '${tmp.path}/h', resumeIdentity: 'i', isCancelled: () => true),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.cancelled)));
    });
  });

  group('staged import', () {
    test('a staged base is found; its verified files replace downloads; offline without one fails', () async {
      final staged = SemanticStagedImport(tmp.path);
      Directory(staged.vectorsDirectory).createSync(recursive: true);
      final seg = bytes('staged segment');
      final manifest = jsonEncode({
        'kind': 'base',
        'toLibraryVersion': 9,
        'libraryReleaseTag': 'v9-lib',
        'identityDigest': 'digest-a',
        'identity': {
          'model': {'family_id': 'test/Model-A', 'chunking_identity': chunking}
        },
        'segment': {'size': seg.length},
        'files': [
          {'file': 'otzaria-vectors-v9.oxv', 'size': seg.length, 'sha256': sha(seg)}
        ],
      });
      File('${staged.vectorsDirectory}/otzaria-vectors-v9-base.manifest.json').writeAsStringSync(manifest);
      File('${staged.vectorsDirectory}/otzaria-vectors-v9.oxv').writeAsBytesSync(seg);
      expect(await staged.hasData(), isTrue);
      final c = candidate('vectors-a-');
      final r = (await staged.stagedRelease(9, [c]))!;
      expect(r.files.single.downloadUrl,
          'https://github.com/Otzaria/SeforimLibrary/releases/download/vectors-a-v9-lib/otzaria-vectors-v9.oxv');
      expect(await staged.stagedRelease(8, [c]), isNull);
      expect(await staged.stagedRelease(9, [candidate('vectors-a-', family: 'test/X')]), isNull);
      expect(await staged.locate(9, offline: true, candidates: [c], online: () => throw StateError('no')), isNotNull);
      await expectLater(staged.locate(8, offline: true, candidates: [c], online: () async => null),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.offline)));
      // GitHub unreachable: the staged release is used.
      final viaStaged = await staged.locate(9,
          offline: false,
          candidates: [c],
          online: () async => throw const SemanticFailure(SemanticFailureKind.network));
      expect(viaStaged!.toLibraryVersion, 9);

      var downloads = 0;
      final dl = staged.wrap(
          ({required url, required destPath, required resumeIdentity, expectedSize, expectedSha256, onProgress, isCancelled}) async =>
              downloads++,
          isOffline: () => true);
      await dl(
          url: r.files.single.downloadUrl,
          destPath: '${tmp.path}/out/seg.oxv',
          resumeIdentity: 'x',
          expectedSize: seg.length,
          expectedSha256: sha(seg));
      expect(File('${tmp.path}/out/seg.oxv').readAsBytesSync(), seg);
      expect(downloads, 0);
      await expectLater(
          dl(url: 'https://x/other.oxv', destPath: '${tmp.path}/out/o', resumeIdentity: 'y', expectedSize: 3, expectedSha256: '0' * 64),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.offline)));
    });
  });

  group('lifecycle', () {
    late FakeGitHub gh;
    late SemanticCatalogProfile prof;
    late SemanticPaths paths;
    late List<SemanticInstallRequest> installs;
    late SemanticVectorsSummary state;
    late Object? installError;

    SemanticFileDownloader fakeModelDownloads(SemanticFileDownloader inner) {
      final model = {
        'model.onnx': graphBytes,
        'tokenizer.json': tokenizerBytes,
        'LICENSE': licenseBytes,
      };
      return ({required url, required destPath, required resumeIdentity, expectedSize, expectedSha256, onProgress, isCancelled}) async {
        final name = Uri.parse(url).pathSegments.last;
        if (url.contains('otzaria-semantic-search')) {
          final b = name == 'model.json' ? bytes(prof.identity.rawJson) : model[name]!;
          File(destPath)
            ..parent.createSync(recursive: true)
            ..writeAsBytesSync(b);
          return;
        }
        await inner(
            url: url,
            destPath: destPath,
            resumeIdentity: resumeIdentity,
            expectedSize: expectedSize,
            expectedSha256: expectedSha256,
            onProgress: onProgress,
            isCancelled: isCancelled);
      };
    }

    SemanticLifecycle lifecycle({DateTime? now}) {
      final download = fakeModelDownloads(httpSemanticFileDownloader(clientFactory: gh.client));
      return SemanticLifecycle(
        paths: paths,
        models: SemanticModelInstaller(paths, download),
        vectors: SemanticVectorsUpdater(
          paths: paths,
          locator: SemanticVectorsReleaseLocator(clientFactory: gh.client, webBase: null),
          download: download,
          installSegment: (req, {required cancel}) async {
            if (installError != null) throw installError!;
            expect(File(req.segmentPath).existsSync(), isTrue);
            installs.add(req);
            final m = jsonDecode(req.manifestJson) as Map<String, dynamic>;
            state = SemanticVectorsSummary(
                present: true,
                identityDigest: m['identityDigest'] as String,
                modelFamilyId: (m['identity'] as Map)['model']['family_id'] as String,
                libraryVersion: m['toLibraryVersion'] as int);
            return SemanticInstallSummary(
                kind: m['kind'] as String,
                libraryVersion: m['toLibraryVersion'] as int,
                segments: 1,
                bytesOnDisk: 1,
                needsCompaction: false,
                alreadyApplied: false);
          },
        ),
        vectorsInfo: (_) async => state,
        ownsModels: true,
        clock: () => now ?? DateTime.utc(2026, 12, 1),
      );
    }

    setUp(() {
      gh = FakeGitHub();
      prof = SemanticModelCatalog.parse(catalog([profile()])).preferred!;
      paths = SemanticPaths(root: '${tmp.path}/root', modelsDirectory: '${tmp.path}/models');
      installs = [];
      state = SemanticVectorsSummary.absent;
      installError = null;
    });

    test('installs the model and the base; then follows with deltas; frequency gates routine updates', () async {
      for (final v in [5, 6, 7]) {
        gh.library(v);
      }
      gh.vectors('vectors-model-a-', 5, segment: List.filled(1000, 2));
      // Catalog families publish bases only (as Otzaria's): this test's family also has deltas.
      expect(SemanticModelTarget.catalog(prof).family.deltaReleaseTagPrefix, isNull);
      final r = prof.release;
      final target = SemanticModelTarget(
          folder: prof.folder,
          quantization: SemanticQuantization.int8,
          release: SemanticModelRelease(
              baseUrl: r.baseUrl,
              family: const SemanticVectorsFamily(
                  identityAsset: 'test', releaseTagPrefix: 'vectors-model-a-', deltaReleaseTagPrefix: 'vectors-model-a-delta-'),
              graph: r.graph,
              tokenizer: r.tokenizer,
              identity: r.identity,
              license: r.license));
      final first = await lifecycle().update(target, 5, cancel: SemanticCancelHandle());
      expect(first.skipped, isNull);
      expect(installs.single.manifestJson, contains('"kind":"base"'));
      expect(installs.single.modelIdentityJson, prof.identity.rawJson);
      expect(installs.single.vectorsDir, paths.vectorsDirectory);
      expect(File('${paths.modelDirectory('semantic-catalog-model-a')}/model.onnx').readAsBytesSync(), graphBytes);
      expect(Directory(paths.vectorsDownloadDirectory).listSync(), isEmpty, reason: 'downloads removed after install');
      final s1 = await SemanticSettings.load(paths.settingsFile);
      expect(s1.modelFolder, 'semantic-catalog-model-a');
      expect(s1.lastUpdate, DateTime.utc(2026, 12, 1));

      // Library 7: the base of 7 is published, and deltas 5-6, 6-7 (small): deltas are installed.
      gh.vectors('vectors-model-a-', 7, segment: List.filled(1000, 3));
      gh.vectors('vectors-model-a-delta-', 6, from: 5);
      gh.vectors('vectors-model-a-delta-', 7, from: 6);
      installs.clear();
      await lifecycle().update(target, 7, cancel: SemanticCancelHandle());
      expect([for (final i in installs) (jsonDecode(i.manifestJson) as Map)['kind']], ['delta', 'delta']);
      expect(state.libraryVersion, 7);

      // Up to date.
      installs.clear();
      final same = await lifecycle().update(target, 7, cancel: SemanticCancelHandle());
      expect(same.skipped, 'upToDate');

      // Monthly: not due 10 days after the last update, due after 30; "update now" (force) always runs.
      await (await SemanticSettings.load(paths.settingsFile))
          .copyWith(frequency: SemanticUpdateFrequency.monthly, lastUpdate: DateTime.utc(2026, 12, 1))
          .save(paths.settingsFile);
      expect((await lifecycle(now: DateTime.utc(2026, 12, 11)).update(target, 7, cancel: SemanticCancelHandle())).skipped,
          'notDue');
      expect((await lifecycle(now: DateTime.utc(2026, 12, 11)).update(target, 7, force: true, cancel: SemanticCancelHandle())).skipped,
          'upToDate');
      expect(isSemanticRoutineUpdateDue(
              frequency: SemanticUpdateFrequency.monthly, lastUpdate: DateTime.utc(2026, 12, 1), now: DateTime.utc(2026, 12, 31)),
          isTrue);
      expect(isSemanticRoutineUpdateDue(
              frequency: SemanticUpdateFrequency.monthly, lastUpdate: DateTime.utc(2026, 12, 31), now: DateTime.utc(2026, 12, 1)),
          isTrue, reason: 'a clock set back never blocks updates');
      expect(isSemanticRoutineUpdateDue(frequency: SemanticUpdateFrequency.manual, lastUpdate: null, now: DateTime.now()),
          isFalse);
      expect(SemanticUpdateFrequency.fromStorage('nonsense'), SemanticUpdateFrequency.withLibrary);
    });

    test('switching models: model and vectors together; a failed vectors install keeps the old selection', () async {
      gh.library(5);
      gh.vectors('vectors-model-a-', 5);
      final a = SemanticModelTarget.catalog(prof);
      await lifecycle().update(a, 5, cancel: SemanticCancelHandle());

      final b = SemanticModelCatalog.parse(catalog([profile(id: 'model-b', identity: identityJson(family: 'test/B'))]))
          .preferred!;
      prof = b;
      gh.vectors('vectors-model-b-', 5, family: 'test/B', identityDigest: 'digest-b');
      final tb = SemanticModelTarget.catalog(b);
      installError = const SemanticFailure(SemanticFailureKind.insufficientDiskSpace);
      await expectLater(lifecycle().switchModel(tb, 5, previous: a, removePrevious: true, cancel: SemanticCancelHandle()),
          throwsA(isA<SemanticFailure>()));
      expect((await SemanticSettings.load(paths.settingsFile)).modelFolder, 'semantic-catalog-model-a');
      expect(Directory(paths.modelDirectory(a.folder)).existsSync(), isTrue);

      installError = null;
      installs.clear();
      await lifecycle().switchModel(tb, 5, previous: a, removePrevious: true, cancel: SemanticCancelHandle());
      expect(installs.single.modelIdentityJson, b.identity.rawJson);
      expect((jsonDecode(installs.single.manifestJson) as Map)['kind'], 'base', reason: 'another model: a base, no deltas');
      expect((await SemanticSettings.load(paths.settingsFile)).modelFolder, 'semantic-catalog-model-b');
      expect(Directory(paths.modelDirectory(a.folder)).existsSync(), isFalse);

      // A model with no vectors for this library version cannot be switched to.
      gh.library(6);
      await expectLater(lifecycle().switchModel(tb, 6, cancel: SemanticCancelHandle()),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.artifactNotPublished)));
    });

    test('model install: a graph that is not the identity\'s query package is refused; cancel stops it', () async {
      final bad = SemanticModelTarget(
          folder: 'bad',
          quantization: SemanticQuantization.int8,
          release: SemanticModelRelease(
              baseUrl: prof.release.baseUrl,
              family: prof.family,
              graph: SemanticModelFile(name: 'model.onnx', size: 1, sha256: sha([9])),
              tokenizer: prof.release.tokenizer,
              identity: prof.release.identity,
              license: prof.release.license));
      final installer = SemanticModelInstaller(paths,
          ({required url, required destPath, required resumeIdentity, expectedSize, expectedSha256, onProgress, isCancelled}) async {
        final name = Uri.parse(url).pathSegments.last;
        File(destPath)
          ..parent.createSync(recursive: true)
          ..writeAsBytesSync(name == 'model.onnx' ? [9] : name == 'model.json' ? bytes(prof.identity.rawJson) : name == 'LICENSE' ? licenseBytes : tokenizerBytes);
      });
      await expectLater(installer.install(bad),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.modelIdentityMismatch)));
      expect(Directory(paths.modelDirectory('bad')).existsSync(), isFalse, reason: 'nothing swapped in');
      final cancel = SemanticCancelHandle()..cancel();
      await expectLater(installer.install(SemanticModelTarget.catalog(prof), cancel: cancel),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.cancelled)));
    });

    test('int8 / fp32 choice: fp32 falls back to int8 where it is not published', () {
      expect(SemanticModelTarget.chooseRelease(kMeivinModelReleases, SemanticQuantization.fp32).graph.name, 'query.int8.onnx');
      expect(SemanticModelTarget.meivin().family, SemanticVectorsFamily.windows);
      expect(SemanticModelTarget.meivin(windowsIdentityJson: '{}').vectorsIdentityJson, '{}');
      expect(SemanticQuantization.parse('fp32'), SemanticQuantization.fp32);
      expect(SemanticQuantization.parse('x'), SemanticQuantization.int8);
      expect(kPardesModelReleases[SemanticQuantization.int8]!.family, SemanticVectorsFamily.pardesWindows);
    });
  });

  group('Otzaria install extras', () {
    late SemanticCatalogProfile prof;
    late SemanticPaths paths;
    setUp(() {
      prof = SemanticModelCatalog.parse(catalog([profile()])).preferred!;
      paths = SemanticPaths(root: '${tmp.path}/root', modelsDirectory: '${tmp.path}/models');
    });

    SemanticModelTarget zippedTarget(List<int> zip) => SemanticModelTarget(
        folder: 'zipped',
        quantization: SemanticQuantization.int8,
        release: SemanticModelRelease(
            baseUrl: prof.release.baseUrl,
            family: prof.family,
            graph: prof.release.graph,
            tokenizer: SemanticModelFile(
                name: 'tokenizer.json',
                size: tokenizerBytes.length,
                sha256: sha(tokenizerBytes),
                zipped: SemanticModelFile(name: 'tokenizer.json.zip', size: zip.length, sha256: sha(zip))),
            identity: prof.release.identity,
            license: prof.release.license));

    SemanticFileDownloader server(Map<String, List<int>> files, List<String> asked) =>
        ({required url, required destPath, required resumeIdentity, expectedSize, expectedSha256, onProgress, isCancelled}) async {
          final name = Uri.parse(url).pathSegments.last;
          asked.add(name);
          final b = files[name];
          if (b == null) throw const SemanticFailure(SemanticFailureKind.network, '404');
          File(destPath)
            ..parent.createSync(recursive: true)
            ..writeAsBytesSync(b);
        };

    Map<String, List<int>> modelFiles() =>
        {'model.onnx': graphBytes, 'model.json': bytes(prof.identity.rawJson), 'LICENSE': licenseBytes};

    test('tokenizer.json.zip is used when the plain file fails (deflated and stored)', () async {
      for (final deflate in [true, false]) {
        final zip = zipOf('tokenizer.json', tokenizerBytes, deflate: deflate);
        final asked = <String>[];
        final t = zippedTarget(zip);
        final installer = SemanticModelInstaller(paths, server({...modelFiles(), 'tokenizer.json.zip': zip}, asked));
        await installer.install(t);
        expect(asked, containsAllInOrder(['tokenizer.json', 'tokenizer.json.zip']));
        expect(File('${paths.modelDirectory('zipped')}/tokenizer.json').readAsBytesSync(), tokenizerBytes);
        expect(Directory(paths.modelDirectory('zipped.download')).existsSync(), isFalse);
        Directory(paths.modelDirectory('zipped')).deleteSync(recursive: true);
      }
    });

    test('a zip that does not hold the published file is a checksum mismatch', () async {
      for (final zip in [
        zipOf('other.json', tokenizerBytes),
        zipOf('tokenizer.json', [...tokenizerBytes.take(tokenizerBytes.length - 1), 0]),
        [1, 2, 3, 4],
      ]) {
        final installer =
            SemanticModelInstaller(paths, server({...modelFiles(), 'tokenizer.json.zip': zip}, []));
        await expectLater(installer.install(zippedTarget(zip)),
            throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.checksumMismatch)));
        expect(Directory(paths.modelDirectory('zipped')).existsSync(), isFalse);
      }
    });

    test('model and vectors downloads stop when the disk has no room', () async {
      final installer = SemanticModelInstaller(paths, server({...modelFiles(), 'tokenizer.json': tokenizerBytes}, []),
          diskSpace: (_) async => const SemanticDiskSpace(10));
      await expectLater(installer.install(SemanticModelTarget.catalog(prof)),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.insufficientDiskSpace)));
      final roomy = SemanticModelInstaller(paths, server({...modelFiles(), 'tokenizer.json': tokenizerBytes}, []),
          diskSpace: (_) async => SemanticDiskSpace.unknown);
      await roomy.install(SemanticModelTarget.catalog(prof));
      expect(await roomy.isInstalled(SemanticModelTarget.catalog(prof), verifyHashes: true), isTrue);
      final real = await semanticDiskSpace(paths.root);
      expect(real.freeBytes, greaterThan(0), reason: 'the platform reader works here');
    });

    test('legacy model folders are removed after a checked install, user files keep a folder', () async {
      final target = SemanticModelTarget.catalog(prof);
      final installer = SemanticModelInstaller(paths, server({...modelFiles(), 'tokenizer.json': tokenizerBytes}, []));
      await installer.install(target);
      for (final name in kLegacySemanticModelFolderNames) {
        File('${paths.modelDirectory(name)}/model.onnx')
          ..parent.createSync(recursive: true)
          ..writeAsBytesSync([1]);
      }
      File('${paths.modelDirectory('pardes107-onnx')}/notes.txt').writeAsStringSync('mine');
      final removed = await installer.removeLegacyModels(target);
      expect(removed.map((p) => p.split(Platform.pathSeparator).last).toSet(),
          {'meivin-round2-onnx', 'pardes107-windows-onnx'});
      expect(Directory(paths.modelDirectory('pardes107-onnx')).existsSync(), isTrue);
      // a damaged current model removes nothing
      File(installer.graphPathOf(target)).writeAsBytesSync([...graphBytes.take(graphBytes.length - 1), 7]);
      File('${paths.modelDirectory('meivin-round2-onnx')}/model.onnx')
        ..parent.createSync(recursive: true)
        ..writeAsBytesSync([1]);
      expect(await installer.removeLegacyModels(target), isEmpty);
    });

    test('no consent: the lifecycle downloads nothing', () async {
      final asked = <String>[];
      final download = server(modelFiles(), asked);
      final life = SemanticLifecycle(
          paths: paths,
          models: SemanticModelInstaller(paths, download),
          vectors: SemanticVectorsUpdater(
              paths: paths,
              locator: SemanticVectorsReleaseLocator(webBase: null),
              download: download,
              installSegment: (r, {required cancel}) => throw StateError('no install')),
          vectorsInfo: (_) async => SemanticVectorsSummary.absent,
          ownsModels: true,
          consentGranted: () => false);
      await expectLater(life.update(SemanticModelTarget.catalog(prof), 1, cancel: SemanticCancelHandle()),
          throwsA(isA<SemanticFailure>().having((f) => f.kind, 'kind', SemanticFailureKind.consentRequired)));
      expect(asked, isEmpty);
    });

    test('legacy folders stay when the vectors of the new model do not install', () async {
      final download = server({...modelFiles(), 'tokenizer.json': tokenizerBytes}, []);
      File('${paths.modelDirectory('meivin-round2-onnx')}/model.onnx')
        ..parent.createSync(recursive: true)
        ..writeAsBytesSync([1]);
      final life = SemanticLifecycle(
          paths: paths,
          models: SemanticModelInstaller(paths, download),
          vectors: SemanticVectorsUpdater(
              paths: paths,
              locator: SemanticVectorsReleaseLocator(
                  webBase: null, clientFactory: () => MockClient((_) async => http.Response('', 503))),
              download: download,
              installSegment: (r, {required cancel}) => throw StateError('no install')),
          vectorsInfo: (_) async => SemanticVectorsSummary.absent,
          ownsModels: true);
      await expectLater(life.update(SemanticModelTarget.catalog(prof), 1, cancel: SemanticCancelHandle()),
          throwsA(anything));
      expect(Directory(paths.modelDirectory('meivin-round2-onnx')).existsSync(), isTrue);
    });

    test('disk need counts resumed bytes and the peak of a delta chain', () async {
      final asked = <int>[];
      final updater = SemanticVectorsUpdater(
          paths: paths,
          locator: SemanticVectorsReleaseLocator(webBase: null),
          download: server({}, []),
          installSegment: (r, {required cancel}) => throw StateError('no install'),
          diskSpace: (_) async {
            asked.add(1);
            return const SemanticDiskSpace(0);
          });
      SemanticVectorsRelease step(String tag, int seg) => SemanticVectorsRelease(
          libraryTag: 'v1-x',
          releaseTag: tag,
          kind: 'delta',
          manifestJson: '{}',
          publishedManifestSha256: null,
          toLibraryVersion: 2,
          fromLibraryVersion: 1,
          segmentUncompressedSize: seg,
          files: [SemanticVectorsFile(name: '$tag.seg', downloadUrl: 'u', sha256: 's', assetId: '1', size: 100)],
          identityDigest: 'd',
          modelFamilyId: 'f');
      final a = step('a', 1000), b = step('b', 10);
      Directory(paths.vectorsDownloadDirectory).createSync(recursive: true);
      File('${paths.vectorsDownloadDirectory}/a.seg.part').writeAsBytesSync(List.filled(60, 0));
      File('${paths.vectorsDownloadDirectory}/a.seg.part.id').writeAsStringSync('a/a.seg#s');
      // peak: step a = 40 left + 1000; step b = 1000 installed + 100 + 10
      await expectLater(updater.apply(SemanticVectorsPlan(a, [a, b]), modelIdentityJson: '{}', cancel: SemanticCancelHandle()),
          throwsA(isA<SemanticFailure>().having((f) => f.message, 'message', 'needs 1110 bytes, 0 free')));
      expect(asked, [1]);
    });

    test('a tandem host (ownsModels false) never removes legacy folders', () async {
      final download = server({...modelFiles(), 'tokenizer.json': tokenizerBytes}, []);
      File('${paths.modelDirectory('meivin-round2-onnx')}/model.onnx')
        ..parent.createSync(recursive: true)
        ..writeAsBytesSync([1]);
      final life = SemanticLifecycle(
          paths: paths,
          models: SemanticModelInstaller(paths, download),
          vectors: SemanticVectorsUpdater(
              paths: paths,
              locator: SemanticVectorsReleaseLocator(
                  webBase: null, clientFactory: () => MockClient((_) async => http.Response('[]', 200))),
              download: download,
              installSegment: (r, {required cancel}) => throw StateError('no install')),
          vectorsInfo: (_) async => SemanticVectorsSummary.absent,
          ownsModels: false);
      await life.update(SemanticModelTarget.catalog(prof), 1, cancel: SemanticCancelHandle());
      expect(Directory(paths.modelDirectory('meivin-round2-onnx')).existsSync(), isTrue);
    });
  });

  test('ranking config maps to the engine profile field names', () {
    final p = const SemanticRankingConfig(fusion: SemanticFusion.rrf, rrfK: 30).toEngineProfile();
    expect(p['fusion_strategy'], {'strategy': 'rrf', 'k': 30});
    expect((p['alpha_by_query_type'] as Map).keys,
        containsAll(['quoted_phrase', 'exact_reference', 'short', 'mixed', 'conceptual', 'unknown']));
    expect(SemanticFailureKind.fromEngineName('vectorsBusy'), SemanticFailureKind.vectorsBusy);
    expect(SemanticFailureKind.fromEngineName('offline'), SemanticFailureKind.internal, reason: 'not an engine kind');
  });
}

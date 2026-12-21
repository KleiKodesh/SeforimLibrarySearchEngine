/// Finds the vector release (base, or a chain of deltas) for a library version
/// on GitHub, as Otzaria's app does: library tags `v<N>-...` in
/// Otzaria/SeforimLibrary, vector releases `<family prefix><library tag>`, the
/// manifest checked against a SHA-256 published outside it.
library;

import 'dart:convert';

import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;

import 'package:otzaria/src/semantic/semantic_failure.dart';
import 'package:seforim_search/src/otzaria/semantic_models.dart';

/// A delta chain is used only with at most [maxSteps] deltas whose bytes are
/// at most [maxBaseSizeRatio] of the base's; otherwise the base is downloaded.
const kSemanticDeltaChainLimits = (maxSteps: 8, maxBaseSizeRatio: 0.5);

class SemanticVectorsReleaseLocator {
  SemanticVectorsReleaseLocator({
    http.Client Function()? clientFactory,
    this.apiBase = defaultApiBase,
    String? webBase,
    Future<List<dynamic>?> Function()? cachedReleases,
  })  : _clientFactory = clientFactory ?? http.Client.new,
        webBase = webBase ?? (apiBase == defaultApiBase ? defaultWebBase : null),
        _cachedReleases = cachedReleases;

  static const defaultApiBase = 'https://api.github.com/repos/Otzaria/SeforimLibrary';
  static const defaultWebBase = 'https://github.com/Otzaria/SeforimLibrary';
  static const _timeout = Duration(seconds: 15);
  static const _maxPages = 3;
  static final _libraryTag = RegExp(r'^v(\d+)-');
  static final _deltaManifest = RegExp(r'-v(\d+)-v(\d+)\.manifest\.json$');
  static final _sha256 = RegExp(r'\b[0-9a-f]{64}\b');

  final http.Client Function() _clientFactory;
  final String apiBase;

  /// The web base for a cheap HEAD probe before the API (null = no probe).
  final String? webBase;

  /// The host's cached release list of the library repository (saves API calls).
  final Future<List<dynamic>?> Function()? _cachedReleases;

  /// The first candidate's base release for [libraryVersion]; null when none is published.
  /// [libraryTag]: the tag when the host knows it.
  Future<SemanticVectorsRelease?> findForLibraryVersion(int libraryVersion,
      {String? libraryTag, required List<SemanticVectorsCandidate> candidates}) async {
    final client = _clientFactory();
    try {
      final cached = await _readCached();
      final tag = (libraryTag != null && versionOfTag(libraryTag) == libraryVersion ? libraryTag : null) ??
          libraryTagFor(cached ?? const [], libraryVersion) ??
          await _findLibraryTag(client, libraryVersion);
      if (tag == null) return null;
      Object? failure;
      StackTrace? trace;
      for (final c in candidates) {
        try {
          final found = await _findCandidate(client, cached, c, tag, libraryVersion);
          if (found != null) return found;
        } on Exception catch (e, s) {
          failure = e;
          trace = s;
        }
      }
      if (failure != null) Error.throwWithStackTrace(failure, trace!);
      return null;
    } finally {
      client.close();
    }
  }

  /// The deltas leading from [installedVersion] to [target]'s version, oldest first;
  /// null when no usable chain exists (then the base is downloaded).
  Future<List<SemanticVectorsRelease>?> findDeltaChain(
      {required SemanticVectorsRelease target, required int installedVersion}) async {
    final prefix = target.family.deltaReleaseTagPrefix;
    if (prefix == null || target.identityDigest.isEmpty || installedVersion >= target.toLibraryVersion) return null;
    final maxBytes = target.downloadSize * kSemanticDeltaChainLimits.maxBaseSizeRatio;
    final client = _clientFactory();
    try {
      final cached = await _readCached();
      final scanned = <dynamic>[...?cached];
      var pages = 0;
      Future<String?> tagOf(int version) async {
        var tag = libraryTagFor(scanned, version);
        while (tag == null && pages < _maxPages) {
          final list = await _getJson(client, '$apiBase/releases?per_page=100&page=${++pages}');
          if (list is! List || list.isEmpty) return null;
          scanned.addAll(list);
          tag = libraryTagFor(list, version);
        }
        return tag;
      }

      final chain = <SemanticVectorsRelease>[];
      String? tag = target.libraryTag;
      var to = target.toLibraryVersion;
      var bytes = 0;
      while (to > installedVersion) {
        if (tag == null || chain.length >= kSemanticDeltaChainLimits.maxSteps) return null;
        final releaseTag = '$prefix$tag';
        final libTag = tag, version = to;
        final delta = await _locate(client, cached, releaseTag, (r) async {
          final d = await _parseRelease(client, r, libTag, releaseTag, version, target.family, kind: 'delta');
          return d.identityDigest == target.identityDigest && d.chunkingIdentity == target.chunkingIdentity ? d : null;
        });
        if (delta == null || delta.fromLibraryVersion < installedVersion) return null;
        bytes += delta.downloadSize;
        if (bytes > maxBytes) return null;
        chain.insert(0, delta);
        to = delta.fromLibraryVersion;
        if (to > installedVersion) tag = await tagOf(to);
      }
      return chain;
    } on SemanticFailure catch (f) {
      const unusable = {
        SemanticFailureKind.releaseMalformed,
        SemanticFailureKind.unsupportedRelease,
        SemanticFailureKind.artifactNotPublished,
        SemanticFailureKind.releaseUnverified,
      };
      if (!unusable.contains(f.kind)) rethrow;
      return null;
    } on FormatException {
      return null;
    } finally {
      client.close();
    }
  }

  Future<SemanticVectorsRelease?> _findCandidate(
      http.Client client, List<dynamic>? cached, SemanticVectorsCandidate c, String tag, int version) {
    final releaseTag = '${c.family.releaseTagPrefix}$tag';
    return _locate(client, cached, releaseTag, (r) async {
      final parsed = await _parseRelease(client, r, tag, releaseTag, version, c.family);
      // The same chunking does not prove the same model made the vectors.
      if (parsed.modelFamilyId != c.modelFamilyId) {
        throw SemanticFailure(SemanticFailureKind.artifactIncompatible,
            '$releaseTag is model ${parsed.modelFamilyId}, expected ${c.modelFamilyId}', 'model.family_id');
      }
      if (parsed.chunkingIdentity != c.chunkingIdentity) {
        throw SemanticFailure(SemanticFailureKind.artifactIncompatible,
            '$releaseTag is chunking ${parsed.chunkingIdentity}, expected ${c.chunkingIdentity}',
            'model.chunking_identity');
      }
      return parsed;
    });
  }

  Future<SemanticVectorsRelease?> _locate(http.Client client, List<dynamic>? cached, String releaseTag,
      Future<SemanticVectorsRelease?> Function(Map<String, dynamic>) parse) async {
    Map<String, dynamic>? hit;
    for (final r in cached ?? const []) {
      if (r is Map<String, dynamic> && r['tag_name'] == releaseTag) {
        hit = r;
        break;
      }
    }
    if (hit != null) {
      try {
        final parsed = await parse(hit);
        if (parsed != null) return parsed;
      } on Exception {
        // A stale cached entry: ask the API.
      }
    } else if (!await _mayBePublished(client, releaseTag)) {
      return null;
    }
    final release = await _getJson(client, '$apiBase/releases/tags/${Uri.encodeComponent(releaseTag)}');
    if (release == null) return null;
    if (release is! Map<String, dynamic>) throw _malformed('release JSON is not an object');
    return parse(release);
  }

  /// A HEAD on the release page: a GitHub 404 proves it is not published (no API call spent).
  Future<bool> _mayBePublished(http.Client client, String releaseTag) async {
    final web = webBase;
    if (web == null) return true;
    try {
      final request = http.Request('HEAD', Uri.parse('$web/releases/tag/${Uri.encodeComponent(releaseTag)}'))
        ..followRedirects = false
        ..headers['User-Agent'] = 'seforim-search';
      final response = await client.send(request).timeout(_timeout);
      await response.stream.drain<void>();
      return response.statusCode != 404 || !response.headers.containsKey('x-github-request-id');
    } on Exception {
      return true;
    }
  }

  Future<List<dynamic>?> _readCached() async {
    try {
      return await _cachedReleases?.call();
    } on Exception {
      return null;
    }
  }

  /// The library version of a tag `v<N>-...`.
  static int? versionOfTag(String tag) => int.tryParse(_libraryTag.firstMatch(tag)?.group(1) ?? '');

  /// The library tag of [version] in a release list.
  static String? libraryTagFor(List<dynamic> releases, int version) {
    for (final r in releases) {
      if (r is! Map<String, dynamic>) continue;
      final tag = r['tag_name'];
      if (tag is String && versionOfTag(tag) == version) return tag;
    }
    return null;
  }

  /// The manifest's SHA-256 in release notes: the first digest after its name,
  /// else the only digest in the notes.
  static String? parsePublishedManifestSha256(String? body, String manifest) {
    if (body == null) return null;
    final text = body.toLowerCase();
    final at = text.indexOf(manifest.toLowerCase());
    if (at >= 0) {
      final after = _sha256.firstMatch(text.substring(at + manifest.length));
      if (after != null) return after.group(0);
    }
    final all = _sha256.allMatches(text).map((m) => m.group(0)).toSet();
    return all.length == 1 ? all.single : null;
  }

  Future<String?> _findLibraryTag(http.Client client, int version) async {
    for (var page = 1; page <= _maxPages; page++) {
      final list = await _getJson(client, '$apiBase/releases?per_page=100&page=$page');
      if (list is! List || list.isEmpty) return null;
      final tag = libraryTagFor(list, version);
      if (tag != null) return tag;
    }
    return null;
  }

  Future<SemanticVectorsRelease> _parseRelease(http.Client client, Map<String, dynamic> release, String libraryTag,
      String releaseTag, int libraryVersion, SemanticVectorsFamily family,
      {String kind = 'base'}) async {
    final list = release['assets'];
    if (list is! List) throw _malformed('release assets');
    final assets = <String, Map<String, dynamic>>{
      for (final a in list)
        if (a is Map<String, dynamic> && a['name'] is String) a['name'] as String: a,
    };
    final manifests = assets.values.where((a) {
      final n = a['name'] as String;
      return n.startsWith('otzaria-vectors-') && n.endsWith('.manifest.json');
    }).toList();
    Map<String, dynamic>? manifestAsset;
    if (kind == 'delta') {
      manifestAsset = manifests.where((a) => _deltaManifest.hasMatch(a['name'] as String)).firstOrNull;
    } else {
      manifestAsset = manifests.where((a) => (a['name'] as String).endsWith('-base.manifest.json')).firstOrNull ??
          manifests.firstOrNull;
    }
    if (manifestAsset == null) throw _malformed('manifest asset missing');
    final manifestName = manifestAsset['name'] as String;
    final bytes = await _getBytes(client, _string(manifestAsset['browser_download_url'], 'manifest download URL'));
    final actual = sha256.convert(bytes).toString();
    final assetDigest = switch (manifestAsset['digest']) {
      final String d when d.startsWith('sha256:') => d.substring(7).toLowerCase(),
      _ => null,
    };
    final body = release['body'];
    if (body != null && body is! String) throw _malformed('release body');
    final notesDigest = parsePublishedManifestSha256(body as String?, manifestName);
    // Without a digest published outside the manifest, the official set and a rebuilt one look alike.
    final published = notesDigest ?? assetDigest;
    if (published == null) {
      throw SemanticFailure(SemanticFailureKind.releaseUnverified, 'no published SHA-256 for $manifestName');
    }
    for (final expected in [assetDigest, notesDigest]) {
      if (expected != null && expected != actual) {
        throw SemanticFailure(
            SemanticFailureKind.artifactNotPublished, 'manifest $manifestName is $actual, published $expected');
      }
    }
    final manifestJson = utf8.decode(bytes);
    final Object? manifest;
    try {
      manifest = jsonDecode(manifestJson);
    } on FormatException catch (e) {
      throw _malformed('manifest is not JSON: ${e.message}');
    }
    if (manifest is! Map<String, dynamic>) throw _malformed('manifest shape');
    final files = manifest['files'];
    if (files is! List || files.isEmpty) throw _malformed('manifest files');
    if (manifest['kind'] != kind) {
      throw SemanticFailure(
          SemanticFailureKind.unsupportedRelease, '$releaseTag holds a ${manifest['kind']} manifest, expected $kind');
    }
    final to = _int(manifest['toLibraryVersion'], 'toLibraryVersion');
    final from = switch (manifest['fromLibraryVersion']) {
      final int v => v,
      _ when kind == 'base' => 0,
      _ => throw _malformed('fromLibraryVersion missing'),
    };
    if (kind == 'delta') {
      final named = _deltaManifest.firstMatch(manifestName)!;
      if (from >= to || int.parse(named.group(1)!) != from || int.parse(named.group(2)!) != to) {
        throw _malformed('$manifestName holds v$from-v$to');
      }
    }
    if (to != libraryVersion || manifest['libraryReleaseTag'] != libraryTag) {
      throw _malformed('manifest is for ${manifest['libraryReleaseTag']} (v$to), '
          'requested $libraryTag (v$libraryVersion)');
    }
    final segment = manifest['segment'];
    if (segment is! Map<String, dynamic>) throw _malformed('manifest segment');
    final id = SemanticVectorsRelease.identityOf(manifest, rawJson: manifestJson);
    return SemanticVectorsRelease(
      libraryTag: libraryTag,
      releaseTag: releaseTag,
      toLibraryVersion: to,
      kind: kind,
      fromLibraryVersion: from,
      manifestJson: manifestJson,
      publishedManifestSha256: published,
      files: [for (final e in files) _file(e, assets)],
      segmentUncompressedSize: _int(segment['size'], 'segment.size'),
      identityDigest: id.identityDigest,
      modelFamilyId: id.modelFamilyId,
      chunkingIdentity: id.chunkingIdentity,
      family: family,
    );
  }

  static SemanticVectorsFile _file(Object? entry, Map<String, Map<String, dynamic>> assets) {
    if (entry is! Map<String, dynamic>) throw _malformed('file entry');
    final name = entry['file'], sha = entry['sha256'];
    if (name is! String || sha is! String) throw _malformed('file entry');
    final asset = assets[name];
    if (asset == null) throw _malformed('asset $name missing from release');
    return SemanticVectorsFile(
      name: name,
      downloadUrl: _string(asset['browser_download_url'], '$name download URL'),
      size: _int(entry['size'], '$name.size'),
      sha256: sha.toLowerCase(),
      assetId: asset['id']?.toString() ?? '',
    );
  }

  static String _string(Object? v, String field) => v is String ? v : throw _malformed('$field missing');
  static int _int(Object? v, String field) => v is int ? v : throw _malformed('$field missing');
  static SemanticFailure _malformed(String detail) => SemanticFailure(SemanticFailureKind.releaseMalformed, detail);

  static Future<Object?> _getJson(http.Client client, String url) async {
    final r = await client.get(Uri.parse(url), headers: const {
      'Accept': 'application/vnd.github+json',
      'User-Agent': 'seforim-search',
    }).timeout(_timeout);
    if (r.statusCode == 404) return null;
    if (r.statusCode == 403 || r.statusCode == 429) {
      throw SemanticFailure(SemanticFailureKind.rateLimited, 'GitHub API returned ${r.statusCode}');
    }
    if (r.statusCode < 200 || r.statusCode >= 300) {
      throw http.ClientException('GitHub API returned ${r.statusCode}', Uri.parse(url));
    }
    return jsonDecode(r.body);
  }

  static Future<List<int>> _getBytes(http.Client client, String url) async {
    final r = await client.get(Uri.parse(url), headers: const {'User-Agent': 'seforim-search'}).timeout(_timeout);
    if (r.statusCode < 200 || r.statusCode >= 300) {
      throw http.ClientException('manifest download returned ${r.statusCode}', Uri.parse(url));
    }
    return r.bodyBytes;
  }
}

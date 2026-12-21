/// Downloads with resume, size and SHA-256 checks, and the staged import
/// (files a user copied in for an offline machine), as Otzaria's app has them.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;

import 'package:otzaria/src/semantic/semantic_failure.dart';
import 'package:seforim_search/src/otzaria/semantic_models.dart';
import 'package:otzaria/src/semantic/semantic_release_locator.dart';

/// Downloads [url] to [destPath]. [resumeIdentity] names the content (an
/// interrupted download resumes only into the same identity). When given,
/// [expectedSize] and [expectedSha256] are checked before [destPath] appears.
/// [isCancelled] ends it with a [SemanticFailureKind.cancelled] failure.
typedef SemanticFileDownloader = Future<void> Function({
  required String url,
  required String destPath,
  required String resumeIdentity,
  int? expectedSize,
  String? expectedSha256,
  void Function(int received, int? total)? onProgress,
  bool Function()? isCancelled,
});

/// SHA-256 of a file, streamed; [isCancelled] stops it ([SemanticFailureKind.cancelled]).
Future<String> semanticFileSha256(String path, {bool Function()? isCancelled}) async {
  final out = _DigestSink();
  final input = sha256.startChunkedConversion(out);
  await for (final chunk in File(path).openRead()) {
    if (isCancelled?.call() ?? false) throw const SemanticFailure(SemanticFailureKind.cancelled);
    input.add(chunk);
  }
  input.close();
  return out.value!.toString();
}

class _DigestSink implements Sink<Digest> {
  Digest? value;
  @override
  void add(Digest data) => value = data;
  @override
  void close() {}
}

/// An HTTP [SemanticFileDownloader]: writes `<dest>.part` (and `<dest>.part.id`
/// holding [resumeIdentity]), resumes it with a Range request, then checks
/// size and SHA-256 and renames it to the destination. A wrong checksum
/// deletes the partial file ([SemanticFailureKind.checksumMismatch]).
SemanticFileDownloader httpSemanticFileDownloader({http.Client Function()? clientFactory, String userAgent = 'seforim-search'}) {
  final factory = clientFactory ?? http.Client.new;
  return ({
    required String url,
    required String destPath,
    required String resumeIdentity,
    int? expectedSize,
    String? expectedSha256,
    void Function(int received, int? total)? onProgress,
    bool Function()? isCancelled,
  }) async {
    bool cancelled() => isCancelled?.call() ?? false;
    if (cancelled()) throw const SemanticFailure(SemanticFailureKind.cancelled);
    final part = File('$destPath.part');
    final id = File('$destPath.part.id');
    await part.parent.create(recursive: true);
    var have = 0;
    if (await part.exists() && await id.exists() && await id.readAsString() == resumeIdentity) {
      have = await part.length();
      if (expectedSize != null && have > expectedSize) have = 0;
    }
    if (have == 0) {
      await id.writeAsString(resumeIdentity, flush: true);
      await part.writeAsBytes(const [], flush: true);
    }
    if (expectedSize == null || have < expectedSize) {
      final client = factory();
      try {
        final request = http.Request('GET', Uri.parse(url))..headers['User-Agent'] = userAgent;
        if (have > 0) request.headers['Range'] = 'bytes=$have-';
        final http.StreamedResponse response;
        try {
          response = await client.send(request).timeout(const Duration(seconds: 30));
        } on TimeoutException catch (e) {
          throw SemanticFailure(SemanticFailureKind.network, 'download timed out: $e');
        } on SocketException catch (e) {
          throw SemanticFailure(SemanticFailureKind.network, '$e');
        } on http.ClientException catch (e) {
          throw SemanticFailure(SemanticFailureKind.network, '$e');
        }
        if (response.statusCode == 403 || response.statusCode == 429) {
          throw SemanticFailure(SemanticFailureKind.rateLimited, 'download returned ${response.statusCode}');
        }
        if (response.statusCode == 404) {
          throw SemanticFailure(SemanticFailureKind.artifactNotPublished, '$url not found');
        }
        final FileMode mode;
        if (response.statusCode == 206 && have > 0) {
          mode = FileMode.append;
        } else if (response.statusCode == 200) {
          have = 0;
          mode = FileMode.write;
        } else {
          throw SemanticFailure(SemanticFailureKind.network, 'download returned ${response.statusCode}');
        }
        final total = expectedSize ?? (response.contentLength == null ? null : have + response.contentLength!);
        final sink = part.openWrite(mode: mode);
        var received = have;
        try {
          await for (final chunk in response.stream) {
            if (cancelled()) throw const SemanticFailure(SemanticFailureKind.cancelled);
            sink.add(chunk);
            received += chunk.length;
            if (expectedSize != null && received > expectedSize) {
              throw SemanticFailure(SemanticFailureKind.checksumMismatch, '$url is larger than $expectedSize bytes');
            }
            onProgress?.call(received, total);
          }
        } on SemanticFailure catch (f) {
          await sink.close();
          if (f.kind == SemanticFailureKind.checksumMismatch) await _deletePartial(part, id);
          rethrow;
        } on Exception catch (e) {
          await sink.close();
          throw SemanticFailure(SemanticFailureKind.network, '$e');
        }
        await sink.close();
      } finally {
        client.close();
      }
    }
    final size = await part.length();
    if (expectedSize != null && size != expectedSize) {
      if (size > expectedSize) await _deletePartial(part, id);
      throw SemanticFailure(SemanticFailureKind.checksumMismatch, '$url: $size bytes, expected $expectedSize');
    }
    if (expectedSha256 != null) {
      final sha = await semanticFileSha256(part.path, isCancelled: isCancelled);
      if (sha != expectedSha256.toLowerCase()) {
        await _deletePartial(part, id);
        throw SemanticFailure(SemanticFailureKind.checksumMismatch, '$url: SHA-256 $sha, expected $expectedSha256');
      }
    }
    final dest = File(destPath);
    if (await dest.exists()) await dest.delete();
    await part.rename(destPath);
    if (await id.exists()) await id.delete();
  };
}

Future<void> _deletePartial(File part, File id) async {
  for (final f in [part, id]) {
    try {
      await f.delete();
    } on FileSystemException {
      // already gone
    }
  }
}

/// Folder (beside the vectors) where a user drops files for an offline install.
const kSemanticImportFolderName = 'semantic-import';
const kSemanticImportVectorsFolderName = 'vectors';
const kSemanticVectorsRepository = 'Otzaria/SeforimLibrary';
const kSemanticVectorsManifestPrefix = 'otzaria-vectors-';
const kSemanticVectorsManifestSuffix = '.manifest.json';

/// The download URL of a vector release asset.
String semanticVectorsAssetUrl(String libraryTag, String name, {String releaseTagPrefix = 'vectors-qa491-'}) =>
    'https://github.com/$kSemanticVectorsRepository/releases/download/$releaseTagPrefix$libraryTag/$name';

/// The staged import folder `<root>/semantic-import/`: model files at its top,
/// vector releases (manifest + files) in `vectors/`. Staged files are used
/// instead of downloads when their size and SHA-256 match.
class SemanticStagedImport {
  SemanticStagedImport(this.root);

  /// The folder holding `semantic-import/` (the host's semantic root).
  final String root;
  final _verified = <String, ({int size, String sha, DateTime modified})>{};

  String get directory => '$root${Platform.pathSeparator}$kSemanticImportFolderName';
  String get vectorsDirectory => '$directory${Platform.pathSeparator}$kSemanticImportVectorsFolderName';

  void clearVerification() => _verified.clear();

  /// Whether anything but manifests is staged.
  Future<bool> hasData() async {
    final dir = Directory(directory);
    if (!await dir.exists()) return false;
    try {
      return await dir
          .list(recursive: true)
          .any((e) => e is File && !e.path.endsWith(kSemanticVectorsManifestSuffix));
    } on FileSystemException {
      return false;
    }
  }

  /// A staged file by plain name: in `vectors/` or at the top.
  Future<File?> stagedFile(String name) async {
    if (!_isPlainName(name)) return null;
    for (final dir in [vectorsDirectory, directory]) {
      final f = File('$dir${Platform.pathSeparator}$name');
      if (await f.exists()) return f;
    }
    return null;
  }

  /// The staged file [name] when its size and SHA-256 are [size] / [sha] (hashed once per change).
  Future<File?> verifiedStagedFile(String name, int size, String sha,
      {void Function(bool checking)? onChecking, bool Function()? isCancelled}) async {
    if (isCancelled?.call() ?? false) throw const SemanticFailure(SemanticFailureKind.cancelled);
    final f = await stagedFile(name);
    if (f == null) return null;
    final stat = await f.stat();
    if (stat.size != size) return null;
    final known = _verified[f.path];
    if (known != null && known.size == stat.size && known.modified == stat.modified) {
      return known.sha == sha.toLowerCase() ? f : null;
    }
    onChecking?.call(true);
    try {
      final actual = await semanticFileSha256(f.path, isCancelled: isCancelled);
      _verified[f.path] = (size: stat.size, sha: actual, modified: stat.modified);
      return actual == sha.toLowerCase() ? f : null;
    } finally {
      onChecking?.call(false);
    }
  }

  /// [download] that first adopts a verified staged copy (copied to the
  /// destination); offline with no staged copy fails [SemanticFailureKind.offline].
  SemanticFileDownloader wrap(SemanticFileDownloader download,
          {required bool Function() isOffline, void Function(bool checking)? onChecking, void Function(bool staged)? onSource}) =>
      ({
        required String url,
        required String destPath,
        required String resumeIdentity,
        int? expectedSize,
        String? expectedSha256,
        void Function(int received, int? total)? onProgress,
        bool Function()? isCancelled,
      }) async {
        if (isCancelled?.call() ?? false) throw const SemanticFailure(SemanticFailureKind.cancelled);
        if (expectedSize != null && expectedSha256 != null) {
          final name = Uri.parse(url).pathSegments.lastOrNull ?? '';
          final staged = await verifiedStagedFile(name, expectedSize, expectedSha256,
              onChecking: onChecking, isCancelled: isCancelled);
          if (staged != null) {
            onSource?.call(true);
            await File(destPath).parent.create(recursive: true);
            final tmp = '$destPath.part';
            await staged.copy(tmp);
            final dest = File(destPath);
            if (await dest.exists()) await dest.delete();
            await File(tmp).rename(destPath);
            onProgress?.call(expectedSize, expectedSize);
            return;
          }
        }
        if (isOffline()) throw const SemanticFailure(SemanticFailureKind.offline);
        onSource?.call(false);
        await download(
            url: url,
            destPath: destPath,
            resumeIdentity: resumeIdentity,
            expectedSize: expectedSize,
            expectedSha256: expectedSha256,
            onProgress: onProgress,
            isCancelled: isCancelled);
      };

  /// The staged base release for [libraryVersion] of one of [candidates], or null.
  Future<SemanticVectorsRelease?> stagedRelease(int libraryVersion, List<SemanticVectorsCandidate> candidates) async {
    final dir = Directory(vectorsDirectory);
    if (!await dir.exists()) return null;
    await for (final e in dir.list()) {
      final name = e.uri.pathSegments.last;
      if (e is! File || !name.startsWith(kSemanticVectorsManifestPrefix) || !name.endsWith(kSemanticVectorsManifestSuffix)) {
        continue;
      }
      try {
        final r = parseStagedManifest(await e.readAsBytes(), libraryVersion, candidates);
        if (r != null) return r;
      } on FormatException {
        // A broken staged manifest is skipped.
      }
    }
    return null;
  }

  /// The release to install: staged when offline (none = [SemanticFailureKind.offline]),
  /// staged when it is of a fallback family and its payload is there, else [online]
  /// (the staged one when GitHub cannot be reached).
  Future<SemanticVectorsRelease?> locate(int libraryVersion,
      {required bool offline,
      required List<SemanticVectorsCandidate> candidates,
      required Future<SemanticVectorsRelease?> Function() online}) async {
    final staged = await stagedRelease(libraryVersion, candidates);
    if (offline) {
      if (staged == null) throw const SemanticFailure(SemanticFailureKind.offline);
      return staged;
    }
    if (staged != null && staged.family != candidates.first.family && await _hasPayload(staged)) return staged;
    try {
      return await online() ?? staged;
    } on Exception catch (e) {
      if (staged == null || !_unreachable(e)) rethrow;
      return staged;
    }
  }

  Future<bool> _hasPayload(SemanticVectorsRelease r) async {
    for (final f in r.files) {
      final s = File('$vectorsDirectory${Platform.pathSeparator}${f.name}');
      if (await s.exists() && await s.length() == f.size) return true;
    }
    return false;
  }

  static bool _unreachable(Object e) =>
      e is SocketException ||
      e is TimeoutException ||
      e is http.ClientException ||
      (e is SemanticFailure &&
          (e.kind == SemanticFailureKind.network ||
              e.kind == SemanticFailureKind.offline ||
              e.kind == SemanticFailureKind.rateLimited));

  /// A staged base manifest as a release (its URLs are the official ones); null
  /// when it is not a base for [libraryVersion] of one of [candidates].
  static SemanticVectorsRelease? parseStagedManifest(
      List<int> bytes, int libraryVersion, List<SemanticVectorsCandidate> candidates) {
    final text = utf8.decode(bytes);
    final m = jsonDecode(text);
    if (m is! Map<String, dynamic>) throw const FormatException('manifest is not an object');
    final tag = m['libraryReleaseTag'];
    // Bases only: deltas come from the network.
    if (m['kind'] != 'base' ||
        m['toLibraryVersion'] != libraryVersion ||
        tag is! String ||
        SemanticVectorsReleaseLocator.versionOfTag(tag) != libraryVersion) {
      return null;
    }
    final files = m['files'];
    final segmentSize = switch (m['segment']) {
      {'size': final int s} => s,
      _ => null,
    };
    if (files is! List || files.isEmpty || segmentSize == null) throw const FormatException('manifest files/segment missing');
    final parsed = <({String name, int size, String sha})>[];
    for (final f in files) {
      if (f case {'file': final String name, 'size': final int size, 'sha256': final String sha} when _isPlainName(name)) {
        parsed.add((name: name, size: size, sha: sha.toLowerCase()));
      } else {
        throw const FormatException('manifest file entry');
      }
    }
    final id = SemanticVectorsRelease.identityOf(m, rawJson: text);
    SemanticVectorsFamily? family;
    for (final c in candidates) {
      if (c.modelFamilyId == id.modelFamilyId && c.chunkingIdentity == id.chunkingIdentity) {
        family = c.family;
        break;
      }
    }
    if (family == null) return null;
    return SemanticVectorsRelease(
      libraryTag: tag,
      releaseTag: '${family.releaseTagPrefix}$tag',
      toLibraryVersion: libraryVersion,
      kind: 'base',
      manifestJson: text,
      publishedManifestSha256: sha256.convert(bytes).toString(),
      files: [
        for (final f in parsed)
          SemanticVectorsFile(
              name: f.name,
              downloadUrl: semanticVectorsAssetUrl(tag, f.name, releaseTagPrefix: family.releaseTagPrefix),
              size: f.size,
              sha256: f.sha,
              assetId: ''),
      ],
      segmentUncompressedSize: segmentSize,
      identityDigest: id.identityDigest,
      modelFamilyId: id.modelFamilyId,
      chunkingIdentity: id.chunkingIdentity,
      family: family,
    );
  }
}

bool _isPlainName(String name) =>
    name.isNotEmpty && !name.contains('/') && !name.contains('\\') && !name.contains('..') && name != '.';

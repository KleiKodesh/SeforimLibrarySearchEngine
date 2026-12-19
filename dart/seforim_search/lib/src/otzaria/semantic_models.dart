/// Model identity, model releases, vector families and vector releases, as
/// Otzaria's app models them (same names and fields), for the lifecycle layer.
library;

import 'dart:convert';

import 'package:crypto/crypto.dart';

/// The query graph a model ships: int8 (`query.int8.onnx`, the default) or fp32.
enum SemanticQuantization {
  int8,
  fp32;

  /// The graph file name of a bundled (non-catalog) model.
  String get modelFileName => this == int8 ? 'query.int8.onnx' : 'document.fp32.onnx';

  /// A stored value; anything unknown is [int8].
  static SemanticQuantization parse(String? value) => value == 'fp32' ? fp32 : int8;
}

/// One `query_packages` entry of model.json.
class SemanticQueryPackage {
  const SemanticQueryPackage({required this.checksum, required this.quantization});
  final String checksum;
  final String quantization;

  @override
  bool operator ==(Object other) =>
      other is SemanticQueryPackage && other.checksum == checksum && other.quantization == quantization;
  @override
  int get hashCode => Object.hash(checksum, quantization);
}

/// A model.json (the model's identity), read from its text.
class SemanticModelIdentity {
  const SemanticModelIdentity({
    required this.familyId,
    required this.embeddingDim,
    required this.tokenizerChecksum,
    required this.chunkingIdentity,
    required this.queryPackages,
    required this.rawJson,
  });

  final String familyId;
  final int embeddingDim;
  final String tokenizerChecksum;

  /// The u64 recipe identity, kept as its signed 64-bit bit pattern.
  final int chunkingIdentity;
  final List<SemanticQueryPackage> queryPackages;
  final String rawJson;

  factory SemanticModelIdentity.parse(String rawJson) {
    final json = jsonDecode(rawJson);
    if (json is! Map<String, dynamic>) throw const FormatException('model.json is not a JSON object');
    String text(String key) {
      final v = json[key];
      if (v is String && v.isNotEmpty) return v;
      throw FormatException('model.json: $key missing');
    }

    final dim = json['embedding_dim'];
    if (dim is! int) throw const FormatException('model.json: embedding_dim missing');
    final packages = json['query_packages'];
    if (packages is! List || packages.isEmpty) throw const FormatException('model.json: query_packages missing');
    final parsed = <SemanticQueryPackage>[];
    for (final p in packages) {
      if (p is! Map<String, dynamic>) continue;
      final c = p['checksum'], q = p['quantization'];
      if (c is! String || c.isEmpty || q is! String || q.isEmpty) {
        throw const FormatException('model.json: query package fields missing');
      }
      parsed.add(SemanticQueryPackage(checksum: c, quantization: q));
    }
    return SemanticModelIdentity(
      familyId: text('family_id'),
      embeddingDim: dim,
      tokenizerChecksum: text('tokenizer_checksum'),
      chunkingIdentity: readChunkingIdentity(json['chunking_identity'], rawJson),
      queryPackages: parsed,
      rawJson: rawJson,
    );
  }

  /// The query package of [quantization], or null when the model has none.
  SemanticQueryPackage? packageFor(SemanticQuantization quantization) {
    for (final p in queryPackages) {
      if (p.quantization == quantization.name) return p;
    }
    return null;
  }
}

/// A `chunking_identity` (u64) as its signed 64-bit pattern. Values of 2^63 and
/// up decode as doubles; their exact digits are read back from [rawJson].
int readChunkingIdentity(Object? decoded, String rawJson) {
  if (decoded is int && decoded >= 0) return decoded;
  if (decoded is double && decoded.isFinite) {
    final hits = RegExp(r'"chunking_identity"\s*:\s*(0|[1-9][0-9]*)(?=\s*[,}])').allMatches(rawJson).toList();
    if (hits.length == 1) {
      final exact = BigInt.parse(hits.single.group(1)!);
      if (exact.bitLength == 64 && exact.toDouble() == decoded) return exact.toSigned(64).toInt();
    }
  }
  throw const FormatException('chunking_identity is not a valid u64');
}

/// Otzaria's ONNX package checksum (`otzaria-onnx-package-v1`) of the graph and
/// tokenizer files (name, size, SHA-256 each), the value `query_packages` lists.
String onnxPackageChecksum(List<SemanticModelFile> files) {
  final sorted = [...files]..sort((a, b) => a.name.compareTo(b.name));
  final b = StringBuffer('otzaria-onnx-package-v1\n');
  for (final f in sorted) {
    b.write('${f.name}\t${f.size}\t${f.sha256}\n');
  }
  return sha256.convert(utf8.encode(b.toString())).toString();
}

/// One published model file: name, byte size and SHA-256; [zipped] is a
/// smaller zip of it that may be downloaded instead.
class SemanticModelFile {
  const SemanticModelFile({required this.name, required this.size, required this.sha256, this.zipped});
  final String name;
  final int size;
  final String sha256;
  final SemanticModelFile? zipped;

  @override
  bool operator ==(Object other) =>
      other is SemanticModelFile &&
      other.name == name &&
      other.size == size &&
      other.sha256 == sha256 &&
      other.zipped == zipped;
  @override
  int get hashCode => Object.hash(name, size, sha256, zipped);
}

/// A model published as files under [baseUrl] (a GitHub release download folder).
class SemanticModelRelease {
  const SemanticModelRelease({
    required this.baseUrl,
    this.family,
    required this.graph,
    required this.tokenizer,
    required this.identity,
    required this.license,
    this.passageGraph,
    this.notice,
  });

  final String baseUrl;

  /// The vectors made with this model; null = the default family.
  final SemanticVectorsFamily? family;
  final SemanticModelFile graph, tokenizer, identity, license;

  /// The FP32 passage graph, for models whose query graph is role-capped.
  final SemanticModelFile? passageGraph;
  final SemanticModelFile? notice;

  String urlOf(SemanticModelFile file) => '$baseUrl/${file.name}';

  /// The files a model folder holds after a full download.
  List<SemanticModelFile> get files =>
      [graph, tokenizer, identity, license, if (passageGraph != null) passageGraph!, if (notice != null) notice!];

  /// Bytes to download (the passage graph is fetched only when asked for).
  int get downloadSize => graph.size + tokenizer.size + identity.size + license.size + (notice?.size ?? 0);
}

/// Otzaria's built-in model releases (published data: URLs, sizes, SHA-256).
/// Keyed by quantization; a null entry is not published.
const Map<SemanticQuantization, SemanticModelRelease?> kMeivinModelReleases = {
  SemanticQuantization.int8: SemanticModelRelease(
    baseUrl: 'https://github.com/Otzaria/otzaria-semantic-search/releases/download/model-meivin-qa491-int8-v1',
    graph: SemanticModelFile(
        name: 'query.int8.onnx',
        size: 42625431,
        sha256: '82b87180616cee55357b90858f327f4d98b86b2e5589f6771d50b788ad383597'),
    passageGraph: SemanticModelFile(
        name: 'document.fp32.onnx',
        size: 168145648,
        sha256: '46ba402ce20693d0a3b65aa557a368a3535bbb2a5a1f559d848e803788f7b667'),
    tokenizer: SemanticModelFile(
      name: 'tokenizer.json',
      size: 2191362,
      sha256: '0664287976ecb078bdfd8f5e5515dc87d8cb7f985a79a481aa1cdf7a7321c0e9',
      zipped: SemanticModelFile(
          name: 'tokenizer.json.zip',
          size: 445252,
          sha256: '07353eea8a9e5036f5a50691424b7818fa7768a3f5220a8daf8505f4b8bd3da0'),
    ),
    identity: SemanticModelFile(
        name: 'model.json', size: 634, sha256: '58227b5df294a2c20a706482de5d431875941f22ee5007cf20ddc84536801fad'),
    license: SemanticModelFile(
        name: 'LICENSE', size: 3992, sha256: '92267258dabd9077849cc5ab63a5b0b0b3ca9849e1112fd0d13d9691df7e0739'),
  ),
  SemanticQuantization.fp32: null,
};

const Map<SemanticQuantization, SemanticModelRelease?> kPardesModelReleases = {
  SemanticQuantization.int8: SemanticModelRelease(
    baseUrl: 'https://github.com/Otzaria/otzaria-semantic-search/releases/download/model-pardes-qa491-int8-v1',
    family: SemanticVectorsFamily.pardesWindows,
    graph: SemanticModelFile(
        name: 'model.onnx', size: 167030219, sha256: 'c0a9ca9d764ae40ebba313150305702fd82832312ae9e11a7eb449e5a388f090'),
    tokenizer: SemanticModelFile(
        name: 'tokenizer.json',
        size: 3375427,
        sha256: 'd491690794a1abea341790598b8d55d581c2d33b1e3e282d2666641f1b4e35ac'),
    identity: SemanticModelFile(
        name: 'model.json', size: 500, sha256: '317b75deb75b1158a327934173cf55dab63843002688746e9aa54bd09b383a76'),
    license: SemanticModelFile(
        name: 'LICENSE-AGPL-3.0.txt',
        size: 36318,
        sha256: '6fce79142e9d5f34747ea752013fb203f84611552faeca96b78c76de9119dafd'),
    notice: SemanticModelFile(
        name: 'Pardes_NOTICE.txt',
        size: 1995,
        sha256: 'd69c76d2efd180cf34cc8007fa3e50d50c261f2c0eb009b5da740464ac4c18e1'),
  ),
  SemanticQuantization.fp32: null,
};

/// Where a family's vector releases are published: release tags
/// `<releaseTagPrefix><libraryTag>` (bases) and `<deltaReleaseTagPrefix><libraryTag>`.
class SemanticVectorsFamily {
  const SemanticVectorsFamily({
    required this.identityAsset,
    required this.releaseTagPrefix,
    this.deltaReleaseTagPrefix,
    this.identityJson,
  });

  /// Meivin vectors with long-line windows (Otzaria's default family).
  static const windows = SemanticVectorsFamily(
    identityAsset: 'assets/semantic/meivin-qa491-windows-onnx/model.json',
    releaseTagPrefix: 'vectors-qa491-windows-',
    deltaReleaseTagPrefix: 'vectors-qa491-windows-delta-',
  );

  /// Meivin vectors without windows (the older layout).
  static const anchor = SemanticVectorsFamily(
    identityAsset: 'assets/semantic/meivin-qa491-onnx/model.json',
    releaseTagPrefix: 'vectors-qa491-',
  );

  static const pardesWindows = SemanticVectorsFamily(
    identityAsset: 'assets/semantic/pardesqa491-windows-onnx/model.json',
    releaseTagPrefix: 'vectors-pardesqa491-windows-',
    deltaReleaseTagPrefix: 'vectors-pardesqa491-windows-delta-',
  );

  static const values = [windows, anchor, pardesWindows];

  /// A catalog profile's family: its identity is the catalog's text; no deltas.
  factory SemanticVectorsFamily.catalog(
          {required String id, required String identityJson, required String releaseTagPrefix}) =>
      SemanticVectorsFamily(
          identityAsset: 'catalog:$id', identityJson: identityJson, releaseTagPrefix: releaseTagPrefix);

  final String identityAsset;
  final String releaseTagPrefix;
  final String? deltaReleaseTagPrefix;

  /// The model.json text, for catalog families (bundled ones read [identityAsset]).
  final String? identityJson;

  bool get isWindowed => this != anchor;

  @override
  bool operator ==(Object other) =>
      other is SemanticVectorsFamily &&
      other.identityAsset == identityAsset &&
      other.releaseTagPrefix == releaseTagPrefix &&
      other.deltaReleaseTagPrefix == deltaReleaseTagPrefix &&
      other.identityJson == identityJson;
  @override
  int get hashCode => Object.hash(identityAsset, releaseTagPrefix, deltaReleaseTagPrefix, identityJson);
}

/// A family the host can use, with the model it must have been made with.
typedef SemanticVectorsCandidate = ({SemanticVectorsFamily family, String modelFamilyId, int chunkingIdentity});

/// One downloadable file of a vector release.
class SemanticVectorsFile {
  const SemanticVectorsFile(
      {required this.name, required this.downloadUrl, required this.size, required this.sha256, required this.assetId});
  final String name, downloadUrl, sha256, assetId;
  final int size;

  @override
  bool operator ==(Object other) =>
      other is SemanticVectorsFile &&
      other.name == name &&
      other.downloadUrl == downloadUrl &&
      other.size == size &&
      other.sha256 == sha256 &&
      other.assetId == assetId;
  @override
  int get hashCode => Object.hash(name, downloadUrl, size, sha256, assetId);
}

/// A vector release (a base, or a delta from [fromLibraryVersion]) for one library version.
class SemanticVectorsRelease {
  const SemanticVectorsRelease({
    required this.libraryTag,
    required this.releaseTag,
    required this.toLibraryVersion,
    required this.kind,
    this.fromLibraryVersion = 0,
    required this.manifestJson,
    required this.publishedManifestSha256,
    required this.files,
    required this.segmentUncompressedSize,
    this.identityDigest = '',
    this.modelFamilyId = '',
    this.chunkingIdentity,
    this.family = SemanticVectorsFamily.anchor,
  });

  final String libraryTag, releaseTag, kind, manifestJson;
  final int toLibraryVersion, fromLibraryVersion, segmentUncompressedSize;

  /// The manifest's SHA-256 as published outside it (release notes or asset digest).
  final String? publishedManifestSha256;
  final List<SemanticVectorsFile> files;
  final String identityDigest, modelFamilyId;
  final int? chunkingIdentity;
  final SemanticVectorsFamily family;

  bool get isDelta => kind == 'delta';
  int get downloadSize => files.fold(0, (s, f) => s + f.size);

  /// The segment's file name (split assets `x.part-N` name one segment `x`).
  String get segmentFileName =>
      files.length == 1 ? files.single.name : files.first.name.replaceFirst(RegExp(r'\.part-\d+$'), '');

  /// The identity fields of a manifest.
  static ({String identityDigest, String modelFamilyId, int? chunkingIdentity}) identityOf(
      Map<String, dynamic> manifest,
      {String rawJson = ''}) {
    final model = switch (manifest['identity']) {
      {'model': final Map<String, dynamic> m} => m,
      _ => const <String, dynamic>{},
    };
    final digest = manifest['identityDigest'];
    final family = model['family_id'];
    final chunking = model['chunking_identity'];
    return (
      identityDigest: digest is String ? digest : '',
      modelFamilyId: family is String ? family : '',
      chunkingIdentity: chunking is num ? readChunkingIdentity(chunking, rawJson) : null,
    );
  }
}

/// Otzaria's update frequency setting for following new library versions.
/// Repairing a broken set and switching models always run; "update now" too.
enum SemanticUpdateFrequency {
  withLibrary('library'),
  monthly('monthly'),
  manual('manual');

  const SemanticUpdateFrequency(this.storageValue);
  final String storageValue;

  /// A stored value; unknown = [withLibrary].
  static SemanticUpdateFrequency fromStorage(String? value) {
    for (final f in values) {
      if (f.storageValue == value) return f;
    }
    return withLibrary;
  }
}

/// Whether a routine (background) vectors update for a new library version may
/// run now. [lastUpdate]: the last successful install (null = unknown). A clock
/// set back never blocks updates.
bool isSemanticRoutineUpdateDue(
    {required SemanticUpdateFrequency frequency, required DateTime? lastUpdate, required DateTime now}) {
  switch (frequency) {
    case SemanticUpdateFrequency.withLibrary:
      return true;
    case SemanticUpdateFrequency.manual:
      return false;
    case SemanticUpdateFrequency.monthly:
      if (lastUpdate == null) return true;
      final elapsed = now.difference(lastUpdate);
      return elapsed.isNegative || elapsed >= const Duration(days: 30);
  }
}

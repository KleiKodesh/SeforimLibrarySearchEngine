/// Otzaria's model catalog (`assets/semantic/catalog.json`, schema 1): the
/// models a host may switch to, each a model release plus the vector family
/// made with it. Read and checked as Otzaria's app does; a profile whose text
/// recipe is not one this engine knows is refused (it needs an app update).
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;

import 'package:seforim_search/src/otzaria/semantic_models.dart';

/// Folder prefix of a catalog model inside the host's model directory.
const kSemanticCatalogFolderPrefix = 'semantic-catalog-';

/// File name of the catalog cache.
const kSemanticCatalogCacheFileName = 'semantic-model-catalog.json';

/// The catalog's path in Otzaria's repository.
const kSemanticCatalogAsset = 'assets/semantic/catalog.json';

/// Model families bundled with Otzaria: a catalog profile may not reuse them.
const kBundledSemanticModelFamilies = {
  'otzaria/Meivin-Embed-QA491-native256',
  'otzaria/Pardes-QA491-int8-384',
  'ArieLLL123/judaic-semantic-round2-onnx-zayit@1ec8dc68888bcea774ae9f735b2fe7cd9dc7f3ca',
};

/// Text recipes this engine implements: `chunking_identity` -> (normalization
/// version, embedding text version), Otzaria's list. Every pair is one the
/// query model (semantic/semantic-query) runs: text versions 1-4, normalizations 1 / 2 / 4.
const Map<int, (int, int)> kKnownSemanticRecipes = {
  320260894818558297: (1, 2),
  2685558872390372738: (1, 2),
  -5112591541559345004: (2, 3),
  -5976147488481617769: (1, 4),
  5649720201833056504: (4, 3),
};

final _fileName = RegExp(r'^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$');
final _sha = RegExp(r'^[0-9a-f]{64}$');
final _slugPattern = RegExp(r'^[a-z0-9][a-z0-9-]{0,63}$');
final _vectorPrefix = RegExp(r'^vectors-[a-z0-9][a-z0-9-]*-$');
final _tagPattern = RegExp(r'^[A-Za-z0-9][A-Za-z0-9_.+-]{0,127}$');

/// One catalog model.
class SemanticCatalogProfile {
  SemanticCatalogProfile({required this.id, required this.label, required this.identity, required this.release});

  final String id;
  final String label;
  final SemanticModelIdentity identity;
  final SemanticModelRelease release;

  /// The model's folder name.
  String get folder => '$kSemanticCatalogFolderPrefix$id';
  SemanticVectorsFamily get family => release.family!;

  /// Reads and checks one profile; throws [FormatException] on anything Otzaria refuses.
  factory SemanticCatalogProfile.parse(Map<String, dynamic> json) {
    final id = json['id'];
    if (id is! String || !_slugPattern.hasMatch(id)) throw const FormatException('Invalid catalogue ID');
    final label = json['label'], raw = json['identityJson'];
    if (label is! String || label.isEmpty || label.length > 120 || raw is! String || raw.length > 16384) {
      throw const FormatException('Invalid catalogue profile');
    }
    final identity = SemanticModelIdentity.parse(raw);
    if (kBundledSemanticModelFamilies.contains(identity.familyId)) {
      throw const FormatException('Catalogue profile must use a new model family');
    }
    final fields = jsonDecode(raw) as Map<String, dynamic>;
    final recipe = kKnownSemanticRecipes[identity.chunkingIdentity];
    final int8 = identity.packageFor(SemanticQuantization.int8);
    if (recipe == null ||
        fields['normalization_version'] != recipe.$1 ||
        fields['embedding_text_version'] != recipe.$2 ||
        identity.embeddingDim < 1 ||
        identity.embeddingDim > 4096 ||
        fields['max_tokens'] != 512 ||
        fields['query_max_tokens'] != 128 ||
        fields['pooling'] != 'in-graph' ||
        int8 == null) {
      throw const FormatException('Unsupported catalogue model contract');
    }
    final prefix = json['vectorReleasePrefix'];
    if (prefix is! String || !_vectorPrefix.hasMatch(prefix)) {
      throw const FormatException('Invalid vectors release prefix');
    }
    final baseUrl = json['baseUrl'];
    if (baseUrl is! String || !_trustedOrigin(baseUrl)) {
      throw const FormatException('Untrusted catalogue artifact origin');
    }
    SemanticModelFile file(Object? v) {
      if (v is! Map<String, dynamic>) throw const FormatException('Missing catalogue file');
      final name = v['name'], size = v['size'], hash = v['sha256'];
      if (name is! String ||
          !_fileName.hasMatch(name) ||
          name.contains('..') ||
          size is! int ||
          size < 1 ||
          size > 2000000000 ||
          hash is! String ||
          !_sha.hasMatch(hash)) {
        throw const FormatException('Invalid catalogue file');
      }
      return SemanticModelFile(name: name, size: size, sha256: hash);
    }

    final graph = file(json['graph']);
    final tokenizer = file(json['tokenizer']);
    final identityFile = file(json['identity']);
    final license = file(json['license']);
    final notice = json['notice'] == null ? null : file(json['notice']);
    final rawBytes = utf8.encode(raw);
    final names = {graph.name, tokenizer.name, identityFile.name, license.name, if (notice != null) notice.name};
    if (!graph.name.endsWith('.onnx') ||
        onnxPackageChecksum([graph, tokenizer]) != int8.checksum ||
        tokenizer.name != 'tokenizer.json' ||
        identityFile.name != 'model.json' ||
        identityFile.size != rawBytes.length ||
        identityFile.sha256 != sha256.convert(rawBytes).toString() ||
        tokenizer.sha256 != identity.tokenizerChecksum ||
        names.length != (notice == null ? 4 : 5)) {
      throw const FormatException('Catalogue files disagree with model identity');
    }
    return SemanticCatalogProfile(
      id: id,
      label: label,
      identity: identity,
      release: SemanticModelRelease(
        baseUrl: baseUrl,
        family: SemanticVectorsFamily.catalog(id: id, identityJson: raw, releaseTagPrefix: prefix),
        graph: graph,
        tokenizer: tokenizer,
        identity: identityFile,
        license: license,
        notice: notice,
      ),
    );
  }
}

/// Only Otzaria's own model releases: `https://github.com/Otzaria/otzaria-semantic-search/releases/download/<tag>`.
bool _trustedOrigin(String url) {
  final u = Uri.tryParse(url);
  if (u == null ||
      u.scheme != 'https' ||
      u.host != 'github.com' ||
      u.port != 443 ||
      u.hasQuery ||
      u.hasFragment ||
      u.userInfo.isNotEmpty) {
    return false;
  }
  final s = u.pathSegments;
  if (s.length != 5 || s.take(4).join('/') != 'Otzaria/otzaria-semantic-search/releases/download') return false;
  final tag = s.last;
  return _tagPattern.hasMatch(tag) && !tag.contains('..') && tag != 'latest';
}

/// A whole catalog.
class SemanticModelCatalog {
  SemanticModelCatalog(
      {required this.revision,
      required this.recommended,
      required this.profiles,
      required this.replaceLegacySelection,
      required this.rawJson});

  final int revision;
  final String? recommended;
  final Map<String, SemanticCatalogProfile> profiles;

  /// Whether a user still on a bundled model is moved to [recommended].
  final bool replaceLegacySelection;
  final String rawJson;

  SemanticCatalogProfile? get preferred => profiles[recommended];

  factory SemanticModelCatalog.parse(String raw) {
    if (utf8.encode(raw).length > 262144) throw const FormatException('Catalogue too large');
    final json = jsonDecode(raw);
    if (json is! Map<String, dynamic> ||
        json['schemaVersion'] != 1 ||
        json['revision'] is! int ||
        (json['revision'] as int) < 1 ||
        json['profiles'] is! List ||
        (json['profiles'] as List).length > 16 ||
        (json['replaceLegacySelection'] != null && json['replaceLegacySelection'] is! bool)) {
      throw const FormatException('Invalid catalogue');
    }
    final profiles = <String, SemanticCatalogProfile>{};
    final families = <String>{};
    for (final item in json['profiles'] as List) {
      if (item is! Map<String, dynamic>) throw const FormatException('Invalid catalogue profile');
      final p = SemanticCatalogProfile.parse(item);
      if (profiles.containsKey(p.id) || !families.add(p.identity.familyId)) {
        throw const FormatException('Duplicate catalogue profile');
      }
      profiles[p.id] = p;
    }
    final rec = json['recommended'];
    if (rec != null && (rec is! String || !profiles.containsKey(rec))) {
      throw const FormatException('Unknown recommended profile');
    }
    return SemanticModelCatalog(
      revision: json['revision'] as int,
      recommended: rec as String?,
      profiles: profiles,
      replaceLegacySelection: json['replaceLegacySelection'] == true,
      rawJson: raw,
    );
  }
}

/// Fetches the catalog of one Otzaria build: `raw.githubusercontent.com/Otzaria/otzaria/<revision>/...`.
/// An empty [revision] means the [bundled] catalog (it belongs to that exact build).
class SemanticCatalogClient {
  SemanticCatalogClient({http.Client Function()? clientFactory, this.revision = '', required Future<String> Function() bundled})
      : _clientFactory = clientFactory ?? http.Client.new,
        _bundled = bundled;

  final http.Client Function() _clientFactory;
  final Future<String> Function() _bundled;

  /// The Otzaria commit (12 to 40 hex digits) whose catalog is read.
  final String revision;

  Future<String> bundled() => _bundled();

  Future<String> fetch() async {
    if (revision.isEmpty) return _bundled();
    if (!RegExp(r'^[0-9a-f]{12,40}$').hasMatch(revision)) throw const FormatException('Invalid catalogue revision');
    final client = _clientFactory();
    try {
      return await () async {
        final response = await client.send(http.Request(
            'GET', Uri.https('raw.githubusercontent.com', '/Otzaria/otzaria/$revision/$kSemanticCatalogAsset')));
        if (response.statusCode != 200) throw http.ClientException('Catalogue HTTP ${response.statusCode}');
        final bytes = <int>[];
        await for (final chunk in response.stream) {
          if (bytes.length + chunk.length > 262144) throw const FormatException('Catalogue too large');
          bytes.addAll(chunk);
        }
        return utf8.decode(bytes);
      }()
          .timeout(const Duration(seconds: 10));
    } finally {
      client.close();
    }
  }
}

/// The catalog as the host last accepted it, cached in [file] with every
/// profile ever seen (history): a profile ID never changes meaning, and a
/// catalog never goes back to an older revision of the same source.
class SemanticCatalogStore {
  SemanticCatalogStore(this.file, this.client);

  final File file;
  final SemanticCatalogClient client;
  SemanticModelCatalog? current;
  String? _sourceRevision;

  /// The catalog revision the host's model migration last ran for.
  int migrationRevision = 0;
  final Map<String, Map<String, dynamic>> _history = {};
  final Map<String, SemanticCatalogProfile> _profiles = {};

  bool get hasCurrentSource => current != null && _sourceRevision == client.revision;

  /// Every profile known: the current catalog's and older ones still installed.
  Iterable<SemanticCatalogProfile> get profiles => _profiles.values;
  SemanticCatalogProfile? get preferred => current?.preferred;

  SemanticCatalogProfile? forFamily(String? familyId) {
    for (final p in profiles) {
      if (p.identity.familyId == familyId) return p;
    }
    return null;
  }

  SemanticCatalogProfile? forFolder(String folder) {
    for (final p in profiles) {
      if (p.folder == folder) return p;
    }
    return null;
  }

  /// Reads the cache (nothing when there is none). Throws [FormatException] when it is corrupt.
  Future<void> load() async {
    if (!await file.exists()) return;
    if (await file.length() > 1048576) throw const FormatException('Catalogue cache too large');
    final json = jsonDecode(await file.readAsString());
    if (json is! Map<String, dynamic> ||
        json['catalogue'] is! String ||
        json['history'] is! List ||
        (json['history'] as List).length > 64 ||
        json['migrationRevision'] is! int ||
        (json['sourceRevision'] != null && json['sourceRevision'] is! String)) {
      throw const FormatException('Invalid catalogue cache');
    }
    final catalog = SemanticModelCatalog.parse(json['catalogue'] as String);
    final history = <String, Map<String, dynamic>>{};
    for (final raw in json['history'] as List) {
      if (raw is! Map<String, dynamic>) throw const FormatException('Invalid catalogue history');
      final p = SemanticCatalogProfile.parse(raw);
      if (history.containsKey(p.id)) throw const FormatException('Duplicate catalogue history');
      history[p.id] = raw;
    }
    _checkHistory(catalog, history);
    if (catalog.revision < (current?.revision ?? 0)) return;
    current = catalog;
    _sourceRevision = json['sourceRevision'] as String?;
    migrationRevision = json['migrationRevision'] as int;
    _history.addAll(history);
    _index();
  }

  /// Takes the client's catalog (or [rawJson]) and caches it. Throws
  /// [FormatException] on a rollback, a reused revision with other content, or
  /// a profile ID whose content changed.
  Future<void> refresh({String? rawJson}) async {
    final raw = rawJson ?? await client.fetch();
    final catalog = SemanticModelCatalog.parse(raw);
    try {
      await load();
    } on FormatException {
      // A valid catalog repairs a corrupt cache.
    }
    final previous = hasCurrentSource ? current : null;
    if (previous != null &&
        (catalog.revision < previous.revision ||
            (catalog.revision == previous.revision && !_jsonEquals(jsonDecode(raw), jsonDecode(previous.rawJson))))) {
      throw const FormatException('Catalogue revision rollback or reuse');
    }
    final history = Map<String, Map<String, dynamic>>.of(_history);
    _checkHistory(catalog, history);
    if (history.length > 64) throw const FormatException('Catalogue history capacity exceeded');
    final migration = hasCurrentSource ? migrationRevision : 0;
    await _write(catalog, history, migration);
    current = catalog;
    _sourceRevision = client.revision;
    migrationRevision = migration;
    _history
      ..clear()
      ..addAll(history);
    _index();
  }

  /// Records that the host's model migration ran for the current revision.
  Future<void> markMigration() async {
    final c = current;
    if (c == null) return;
    await _write(c, _history, c.revision);
    migrationRevision = c.revision;
  }

  void _checkHistory(SemanticModelCatalog catalog, Map<String, Map<String, dynamic>> history) {
    for (final raw in (jsonDecode(catalog.rawJson) as Map)['profiles'] as List) {
      final entry = raw as Map<String, dynamic>;
      final id = entry['id'] as String;
      final seen = history[id];
      if (seen != null && !_jsonEquals(seen, entry)) throw const FormatException('A catalogue profile ID is immutable');
      history[id] = entry;
    }
  }

  void _index() {
    _profiles
      ..clear()
      ..addAll({for (final e in _history.entries) e.key: SemanticCatalogProfile.parse(e.value)});
  }

  Future<void> _write(SemanticModelCatalog catalog, Map<String, Map<String, dynamic>> history, int migration) async {
    await file.parent.create(recursive: true);
    final tmp = File('${file.path}.tmp');
    await tmp.writeAsString(jsonEncode({
      'catalogue': catalog.rawJson,
      'history': history.values.toList(),
      'migrationRevision': migration,
      'sourceRevision': client.revision,
    }), flush: true);
    await tmp.rename(file.path);
  }
}

bool _jsonEquals(Object? a, Object? b) {
  if (a is Map && b is Map) {
    if (a.length != b.length) return false;
    for (final k in a.keys) {
      if (!b.containsKey(k) || !_jsonEquals(a[k], b[k])) return false;
    }
    return true;
  }
  if (a is List && b is List) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (!_jsonEquals(a[i], b[i])) return false;
    }
    return true;
  }
  return a == b;
}

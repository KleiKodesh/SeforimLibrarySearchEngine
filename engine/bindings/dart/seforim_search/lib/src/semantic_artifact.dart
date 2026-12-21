import 'dart:convert';
import 'dart:io';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'native.dart';
import 'otzaria/semantic_models.dart' show readChunkingIdentity;
import 'query_model.dart';
import 'semantic.dart';

/// A vector set and its query model opened together (Otzaria's
/// `openSemanticArtifact`): [vectors] is the index's open set, [model] embeds
/// its queries and passages. [close] releases both.
final class SemanticArtifact {
  SemanticArtifact._(this.index, this._vectors, this.model, this._inputs);

  /// The index the vector set is open on.
  final SeforimIndex index;
  /// vectorsDir, modelPath, modelIdentityJson, onnxRuntimePath: Otzaria's session key.
  final (String, String, String, String?) _inputs;
  VectorSetInfo _vectors;
  bool _closed = false;

  /// The open vector set, as last opened (an index's `retirePreviousSemanticGeneration` /
  /// `compactSemanticVectors` move it onto the set's new generation).
  VectorSetInfo get vectors => _vectors;

  /// Whether [close] (or `disableSemantic`) closed it.
  bool get isClosed => _closed;

  /// The query model; its [QueryModel.dimension] equals [VectorSetInfo.dims].
  final QueryModel model;

  /// Forgets the vector set and closes the model.
  void close() {
    if (_closed) return;
    _closed = true;
    if (identical(_openArtifacts[index], this)) _openArtifacts[index] = null;
    model.close();
    // Only the set this artifact opened: one the host opened since stays open.
    final open = index.vectorInfo();
    if (open != null && sameVectorsDir(open.path, _inputs.$1)) index.closeVectors();
  }
}

/// Whether two `openSemanticArtifact` inputs name one session, as Otzaria's
/// `SemanticArtifactKey` compares them: paths as paths (another spelling of the same file or
/// directory is the same), the identity as its parsed value (whitespace and key order aside).
bool _sameInputs((String, String, String, String?) a, (String, String, String, String?) b) {
  bool sameIdentity(String x, String y) {
    if (x == y) return true;
    try {
      return _jsonEquals(_identityKey(jsonDecode(x), x), _identityKey(jsonDecode(y), y));
    } on FormatException {
      return false;
    }
  }

  final (ad, am, ai, ao) = a;
  final (bd, bm, bi, bo) = b;
  return sameVectorsDir(ad, bd) &&
      sameVectorsDir(am, bm) &&
      sameIdentity(ai, bi) &&
      (ao == null ? bo == null : bo != null && sameVectorsDir(ao, bo));
}

/// Otzaria's `parse_model_identity` then `check_onnx_runtime_path`: the identity must read as its
/// `ModelIdentity` (every field present and of its type; `query_max_tokens` optional) and an
/// ONNX Runtime path, when given, must not be empty. Throws `vector install [invalid]: <field>: ..`.
void _checkOpenInputs(String identityJson, String? onnxRuntimePath) {
  Never bad(String field, String why) => throw SeforimEngineException('vector install [invalid]: $field: $why');
  Object? j;
  try {
    j = jsonDecode(identityJson);
  } on FormatException catch (e) {
    bad('model_identity_json', 'it is not a model identity: ${e.message}');
  }
  if (j is! Map) bad('model_identity_json', 'it is not a model identity: not a JSON object');
  bool isCount(Object? v) => v is int && v >= 0;
  for (final f in const ['family_id', 'tokenizer_checksum', 'pooling']) {
    if (j[f] is! String) bad('model_identity_json', 'it is not a model identity: `$f` is not a string');
  }
  for (final f in const ['embedding_dim', 'max_tokens', 'embedding_text_version', 'normalization_version']) {
    if (!isCount(j[f])) bad('model_identity_json', 'it is not a model identity: `$f` is not an unsigned number');
  }
  try {
    // a u64: from 2^63 it decodes as a double, read exactly from the text
    readChunkingIdentity(j['chunking_identity'], identityJson);
  } on FormatException {
    bad('model_identity_json', 'it is not a model identity: `chunking_identity` is not an unsigned 64-bit number');
  }
  if (j['query_max_tokens'] != null && !isCount(j['query_max_tokens'])) {
    bad('model_identity_json', 'it is not a model identity: `query_max_tokens` is not an unsigned number');
  }
  final packages = j['query_packages'];
  if (packages is! List || packages.any((p) => p is! Map || p['checksum'] is! String || p['quantization'] is! String)) {
    bad('model_identity_json', 'it is not a model identity: `query_packages` is not a list of {checksum, quantization}');
  }
  if (onnxRuntimePath != null && onnxRuntimePath.isEmpty) {
    bad('onnx_runtime_path', 'it is empty, so it names no file; pass the ONNX Runtime library, or null');
  }
}

/// The fields of Otzaria's `ModelIdentity` (sidecar versioning.rs), as its parsed key holds
/// them: other keys aside, an absent `query_max_tokens` = null, packages by checksum and
/// quantization, `chunking_identity` exact as a u64. Anything but an object is its own key.
Object? _identityKey(Object? j, String raw) {
  if (j is! Map) return j;
  Object? chunking;
  try {
    chunking = readChunkingIdentity(j['chunking_identity'], raw);
  } on FormatException {
    chunking = j['chunking_identity'];
  }
  return [
    for (final f in const [
      'family_id',
      'tokenizer_checksum',
      'embedding_dim',
      'pooling',
      'max_tokens',
      'query_max_tokens',
      'embedding_text_version',
      'normalization_version',
    ])
      j[f],
    chunking,
    [
      for (final p in (j['query_packages'] is List ? j['query_packages'] as List : const []))
        p is Map ? [p['checksum'], p['quantization']] : p
    ],
  ];
}

bool _jsonEquals(Object? x, Object? y) {
  if (x is Map && y is Map) {
    return x.length == y.length && x.keys.every((k) => y.containsKey(k) && _jsonEquals(x[k], y[k]));
  }
  if (x is List && y is List) {
    if (x.length != y.length) return false;
    for (var i = 0; i < x.length; i++) {
      if (!_jsonEquals(x[i], y[i])) return false;
    }
    return true;
  }
  return x == y;
}

/// Whether two spellings name the same directory (separators, a trailing separator, case on
/// Windows, symbolic links).
bool sameVectorsDir(String a, String b) {
  String norm(String p) {
    var n = Directory(p).absolute.path.replaceAll('\\', '/');
    while (n.length > 1 && n.endsWith('/')) {
      n = n.substring(0, n.length - 1);
    }
    return Platform.isWindows ? n.toLowerCase() : n;
  }

  if (norm(a) == norm(b)) return true;
  try {
    return norm(Directory(a).resolveSymbolicLinksSync()) == norm(Directory(b).resolveSymbolicLinksSync());
  } on FileSystemException {
    return false;
  }
}

/// The index's artifact now serves [vectors] (the index reopened its set). Library-internal.
void followArtifactVectors(SeforimIndex index, VectorSetInfo vectors) {
  final artifact = _openArtifacts[index];
  if (artifact != null && !artifact._closed) artifact._vectors = vectors;
}

/// The artifact open on each index (Otzaria's one semantic session per engine).
final Expando<SemanticArtifact> _openArtifacts = Expando<SemanticArtifact>('semanticArtifact');

/// The artifact [SemanticArtifactIndex.openSemanticArtifact] opened on [index] and not yet
/// closed; null when none.
SemanticArtifact? openSemanticArtifactOf(SeforimIndex index) => _openArtifacts[index];

/// Another semantic session is open on the index with other inputs (Otzaria's
/// `sessionConflict`): `disableSemantic` first.
class SemanticSessionConflictException implements Exception {
  const SemanticSessionConflictException(this.message);
  final String message;
  @override
  String toString() => 'SemanticSessionConflictException: $message';
}

extension SemanticArtifactIndex on SeforimIndex {
  /// Otzaria's `openSemanticArtifact(vectorsDir, modelPath, modelIdentityJson,
  /// onnxRuntimePath)`: opens the vector set directory [vectorsDir] and the
  /// query model whose ONNX graph is [modelPath] (`tokenizer.json` and
  /// `model.json` beside it) in one call. [modelIdentityJson] is the text of
  /// the model's identity file (its `model.json`), as Otzaria's app passes it:
  /// every identity field must equal the set's, the graph's package checksum
  /// (`otzaria-onnx-package-v1`) must be among `query_packages`, tokenizer.json
  /// must be `tokenizer_checksum`, and the model's vector length
  /// `embedding_dim` and the set's (`se_semantic_artifact_check`).
  /// [onnxRuntimePath] loads ONNX Runtime first ([QueryModel.initRuntime];
  /// null = already loaded). Fails, leaving nothing open, when any part fails;
  /// a mismatch is a [SeforimEngineException] whose message starts
  /// `vector install [incompatible]: model identity mismatch (<field>)`.
  /// The check reads the set's live generation just before it is opened; an
  /// install that flips the set between the two is not re-checked: install with
  /// the same model identity ([VectorSetWriter.install] with model.json) to keep them equal.
  ///
  /// One artifact is open per index, as Otzaria's one session per engine: opening it again
  /// with the same four inputs returns the open one; other inputs throw
  /// [SemanticSessionConflictException] (close it, or `disableSemantic`, first).
  SemanticArtifact openSemanticArtifact(String vectorsDir, String modelPath, String modelIdentityJson,
      {String? onnxRuntimePath}) {
    // Otzaria checks the inputs themselves before it looks for a session open already.
    _checkOpenInputs(modelIdentityJson, onnxRuntimePath);
    final inputs = (vectorsDir, modelPath, modelIdentityJson, onnxRuntimePath);
    var open = _openArtifacts[this];
    if (open != null) {
      // The host closed or replaced the set behind the artifact's back: it is gone.
      final served = vectorInfo();
      if (served == null || !sameVectorsDir(served.path, open._inputs.$1)) {
        open.model.close();
        open._closed = true;
        _openArtifacts[this] = null;
        open = null;
      }
    }
    if (open != null) {
      if (_sameInputs(open._inputs, inputs)) return open;
      throw const SemanticSessionConflictException(
          'another vector set or model is open on this index; disableSemantic (or close it) first');
    }
    if (onnxRuntimePath != null) QueryModel.initRuntime(onnxRuntimePath);
    final graph = File(modelPath);
    final model = QueryModel.open(graph.parent.path, graph: graph.uri.pathSegments.last);
    final VectorSetInfo vectors;
    try {
      final n = SeforimNative.instance;
      using((al) {
        final (s, sl) = utf8Native(vectorsDir, al);
        final (m, ml) = utf8Native(modelIdentityJson, al);
        final (g, gl) = utf8Native(modelPath, al);
        n.checkStatus(n.semanticArtifactCheck(s, sl, m, ml, g, gl, model.dimension));
      });
      vectors = openVectors(vectorsDir);
    } catch (_) {
      model.close();
      rethrow;
    }
    final artifact = SemanticArtifact._(this, vectors, model, inputs);
    _openArtifacts[this] = artifact;
    return artifact;
  }
}

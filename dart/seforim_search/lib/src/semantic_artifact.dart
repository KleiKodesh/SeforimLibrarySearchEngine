import 'dart:io';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'native.dart';
import 'query_model.dart';
import 'semantic.dart';

/// A vector set and its query model opened together (Otzaria's
/// `openSemanticArtifact`): [vectors] is the index's open set, [model] embeds
/// its queries and passages. [close] releases both.
final class SemanticArtifact {
  SemanticArtifact._(this.index, this._vectors, this.model, this._inputs);

  /// The index the vector set is open on.
  final SeforimIndex index;
  final (String, String, String) _inputs;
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
  /// with the same three inputs returns the open one; other inputs throw
  /// [SemanticSessionConflictException] (close it, or `disableSemantic`, first).
  SemanticArtifact openSemanticArtifact(String vectorsDir, String modelPath, String modelIdentityJson,
      {String? onnxRuntimePath}) {
    final inputs = (vectorsDir, modelPath, modelIdentityJson);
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
      if (open._inputs == inputs) return open;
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

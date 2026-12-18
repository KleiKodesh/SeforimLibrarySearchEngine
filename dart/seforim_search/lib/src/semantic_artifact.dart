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
  SemanticArtifact._(this.index, this.vectors, this.model);

  /// The index the vector set is open on.
  final SeforimIndex index;

  /// The open vector set.
  final VectorSetInfo vectors;

  /// The query model; its [QueryModel.dimension] equals [VectorSetInfo.dims].
  final QueryModel model;

  /// Forgets the vector set and closes the model.
  void close() {
    model.close();
    index.closeVectors();
  }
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
  SemanticArtifact openSemanticArtifact(String vectorsDir, String modelPath, String modelIdentityJson,
      {String? onnxRuntimePath}) {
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
    return SemanticArtifact._(this, vectors, model);
  }
}

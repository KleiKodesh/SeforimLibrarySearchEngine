import 'index.dart';
import 'native.dart';
import 'query_model.dart';
import 'semantic.dart';

/// A vector set and its query model opened together (Otzaria's
/// `openSemanticArtifact`): [vectors] is the index's open set, [model] embeds
/// its queries and passages. [close] releases both.
final class SemanticArtifact {
  SemanticArtifact._(this._index, this.vectors, this.model);
  final SeforimIndex _index;

  /// The open vector set.
  final VectorSetInfo vectors;

  /// The query model; its [QueryModel.dimension] equals [VectorSetInfo.dims].
  final QueryModel model;

  /// Forgets the vector set and closes the model.
  void close() {
    model.close();
    _index.closeVectors();
  }
}

extension SemanticArtifactIndex on SeforimIndex {
  /// Opens Otzaria's vector set at [vectorsPath] (as [SemanticIndex.openVectors])
  /// and the query model in [modelDirectory] (as [QueryModel.open]; [graph]
  /// names the query graph of Otzaria's model.json, null for Pardes) in one
  /// call, like Otzaria's `openSemanticArtifact`. [onnxRuntimePath] loads ONNX
  /// Runtime first ([QueryModel.initRuntime]; null = already loaded). Fails,
  /// leaving nothing open, when either fails or the model's vector length is
  /// not the set's.
  SemanticArtifact openSemanticArtifact(String vectorsPath, String modelDirectory, {String? graph, String? onnxRuntimePath}) {
    if (onnxRuntimePath != null) QueryModel.initRuntime(onnxRuntimePath);
    final model = QueryModel.open(modelDirectory, graph: graph);
    final VectorSetInfo vectors;
    try {
      vectors = openVectors(vectorsPath);
    } catch (_) {
      model.close();
      rethrow;
    }
    if (vectors.dims != model.dimension) {
      model.close();
      closeVectors();
      throw SeforimEngineException('semantic artifact: the model gives ${model.dimension} dims, the vector set holds ${vectors.dims}');
    }
    return SemanticArtifact._(this, vectors, model);
  }
}

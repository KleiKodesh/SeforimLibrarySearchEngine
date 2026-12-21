// The semantic query model (ABI 58, `se_query_*`): a model folder with Otzaria's
// model.json or Pardes's pardes-model.json, its tokenizer and ONNX graph, turned
// into a query vector in the engine (Rust), for any host.

import 'dart:typed_data';


import 'package:seforim_search/semantic.dart' as sem;

import '../engine/errors.dart';
import 'sem_native.dart';

/// A query model opened in the engine; freed by [close] or the GC.
final class QueryModel {
  QueryModel._(this._o, this.dimension);

  sem.SemanticObject? _o;

  /// The vector length.
  final int dimension;

  /// Loads ONNX Runtime from [onnxRuntimePath] once per process.
  static void initRuntime(String onnxRuntimePath) => semOp(0, 'query_runtime_init', {'path': onnxRuntimePath});

  /// Opens the model in [directory]; [graph] names the ONNX file for Otzaria's
  /// model.json (null for Pardes, whose manifest names its own).
  static QueryModel open(String directory, {String? graph}) {
    final o = semOpen('query_model', directory, {if (graph != null) 'graph': graph});
    try {
      return QueryModel._(o, (semOp(o.handle, 'dims') as Map)['dims'] as int);
    } catch (_) {
      o.close();
      rethrow;
    }
  }

  int get _live => (_o ?? (throw StateError('QueryModel is closed'))).handle;

  /// The query's vector (L2-normalized as the source's model requires).
  Float32List embed(String query) => embedBatch([query]).first;

  /// The token ids the model runs for [query].
  List<int> queryTokens(String query) => (semOp(_live, 'tokens', {'query': query}) as List).cast<int>();

  /// Each of [texts] embedded as a query, or with [asPassage] as a stored passage.
  List<Float32List> embedBatch(List<String> texts, {bool asPassage = false}) {
    if (texts.isEmpty) return const [];
    _live;
    return guard(() => _o!.embed(texts, asPassage: asPassage));
  }

  /// The token ids the model runs for each of [texts] in its role.
  List<List<int>> tokensBatch(List<String> texts, {bool asPassage = false}) => [
        for (final ids in semOp(_live, 'tokens_batch', {'texts': texts, 'as_passage': asPassage}) as List)
          (ids as List).cast<int>()
      ];

  /// Otzaria's `semanticQueryTokens`.
  QueryTokenCounts queryTokenCounts(List<String> texts) {
    final m = (semOp(_live, 'token_counts', {'texts': texts}) as Map).cast<String, dynamic>();
    return QueryTokenCounts(
      counts: (m['counts'] as List).cast<int>(),
      queryMaxTokens: m['query_max_tokens'] as int,
      overheadTokens: m['overhead_tokens'] as int,
    );
  }

  /// Frees the native model now.
  void close() {
    _o?.close();
    _o = null;
  }
}

/// Token counts of texts as queries (Otzaria's `QueryTokenCounts`): a text
/// whose count is at most [queryMaxTokens] is embedded whole; [overheadTokens]
/// are what the query recipe adds by itself.
final class QueryTokenCounts {
  const QueryTokenCounts({required this.counts, required this.queryMaxTokens, required this.overheadTokens});

  final List<int> counts;
  final int queryMaxTokens;
  final int overheadTokens;
}

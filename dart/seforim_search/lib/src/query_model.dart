// The semantic query model (ABI 58, `se_query_*`): a model folder with Otzaria's
// model.json or Pardes's pardes-model.json, its tokenizer and ONNX graph, turned
// into a query vector in the engine (Rust), for any host.

import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'native.dart';

/// A query model opened in the engine. Thread-safe on the native side; freed
/// by [close] or, failing that, by the garbage collector.
final class QueryModel implements Finalizable {
  QueryModel._(this._handle, this.dimension);

  Pointer<Void> _handle;

  /// The vector length.
  final int dimension;

  /// Loads ONNX Runtime from [onnxRuntimePath] once per process (later calls
  /// keep the first library).
  static void initRuntime(String onnxRuntimePath) {
    final n = SeforimNative.instance;
    using((al) {
      final (p, pl) = utf8Native(onnxRuntimePath, al);
      n.checkStatus(n.queryRuntimeInit(p, pl));
    });
  }

  /// Opens the model in [directory]; [graph] names the ONNX file for Otzaria's
  /// model.json (null for Pardes, whose manifest names its own).
  static QueryModel open(String directory, {String? graph}) {
    final n = SeforimNative.instance;
    final h = using((al) {
      final (d, dl) = utf8Native(directory, al);
      final (g, gl) = graph == null ? (nullptr.cast<Uint8>(), 0) : utf8Native(graph, al);
      return n.checkPtr(n.queryModelOpen(d, dl, g, gl));
    });
    final dims = n.queryModelDims(h);
    if (dims < 0) {
      n.queryModelClose(h);
      throw n.error();
    }
    final model = QueryModel._(h, dims);
    n.queryModelFinalizer.attach(model, h.cast(), detach: model);
    return model;
  }

  Pointer<Void> get _live {
    if (_handle == nullptr) throw StateError('QueryModel is closed');
    return _handle;
  }

  /// The query's vector (L2-normalized as the source's model requires).
  Float32List embed(String query) {
    final n = SeforimNative.instance;
    return using((al) {
      final (q, ql) = utf8Native(query, al);
      final out = al<Float>(dimension);
      final written = n.queryEmbed(_live, q, ql, out, dimension);
      if (written < 0) throw n.error();
      return Float32List.fromList(out.asTypedList(written));
    });
  }

  /// The token ids the model runs for [query].
  List<int> queryTokens(String query) {
    final n = SeforimNative.instance;
    return using((al) {
      final (q, ql) = utf8Native(query, al);
      return (jsonDecode(n.takeString(n.queryTokens(_live, q, ql))) as List).cast<int>();
    });
  }

  /// Each of [texts] embedded as a query, or with [asPassage] as a stored
  /// passage (Otzaria's `semanticEmbed(texts, asPassage)`: its passage recipe,
  /// `max_tokens`, and the FP32 `document.fp32.onnx` beside the query graph of
  /// a role-capped model). One vector per text, in order. Passages need an
  /// Otzaria model folder.
  List<Float32List> embedBatch(List<String> texts, {bool asPassage = false}) {
    if (texts.isEmpty) return const [];
    final n = SeforimNative.instance;
    return using((al) {
      final (t, tl) = utf8Native(jsonEncode(texts), al);
      final total = texts.length * dimension;
      final out = al<Float>(total);
      final count = n.queryEmbedBatch(_live, t, tl, asPassage ? 1 : 0, out, total);
      if (count < 0) throw n.error();
      final all = out.asTypedList(count * dimension);
      return [
        for (var i = 0; i < count; i++) Float32List.fromList(all.sublist(i * dimension, (i + 1) * dimension)),
      ];
    });
  }

  /// The token ids the model runs for each of [texts] in its role.
  List<List<int>> tokensBatch(List<String> texts, {bool asPassage = false}) {
    final n = SeforimNative.instance;
    return using((al) {
      final (t, tl) = utf8Native(jsonEncode(texts), al);
      final raw = jsonDecode(n.takeString(n.queryTokensBatch(_live, t, tl, asPassage ? 1 : 0))) as List;
      return [for (final ids in raw) (ids as List).cast<int>()];
    });
  }

  /// Otzaria's `semanticQueryTokens`: each text's tokens as a query before
  /// the cap (0 = no text once normalized). Otzaria model folders only.
  QueryTokenCounts queryTokenCounts(List<String> texts) {
    final n = SeforimNative.instance;
    return using((al) {
      final (t, tl) = utf8Native(jsonEncode(texts), al);
      final m = jsonDecode(n.takeString(n.queryTokenCounts(_live, t, tl))) as Map<String, dynamic>;
      return QueryTokenCounts(
        counts: (m['counts'] as List).cast<int>(),
        queryMaxTokens: m['query_max_tokens'] as int,
        overheadTokens: m['overhead_tokens'] as int,
      );
    });
  }

  /// Frees the native model now.
  void close() {
    if (_handle == nullptr) return;
    final n = SeforimNative.instance;
    n.queryModelFinalizer.detach(this);
    n.queryModelClose(_handle);
    _handle = nullptr;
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

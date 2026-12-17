// The semantic query model (ABI 57, `se_query_*`): a model folder with Otzaria's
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

  /// Frees the native model now.
  void close() {
    if (_handle == nullptr) return;
    final n = SeforimNative.instance;
    n.queryModelFinalizer.detach(this);
    n.queryModelClose(_handle);
    _handle = nullptr;
  }
}

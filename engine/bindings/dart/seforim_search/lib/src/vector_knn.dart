// A Lucene index of int8 vectors (e.g. Pardes's pardes.vec.lucene) searched as
// Lucene 10.5 searches it (`se_knn_*`, ABI 53): results identical to Lucene's.
// The Dart side of C#'s VectorKnnIndex.

import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'native.dart';

/// One k-NN hit: the vector's id and group (stored long fields), Lucene's
/// score `(1 + cos) / 2` and the index of the field it was found in.
final class KnnHit {
  const KnnHit(this.id, this.group, this.score, this.field);
  final int id, group, field;
  final double score;
}

/// The result of [VectorKnnIndex.search].
final class KnnResult {
  const KnnResult(this.hits, this.short);
  final List<KnnHit> hits;

  /// A field's graph walk came back with fewer than k.
  final bool short;
}

/// Options of [VectorKnnIndex.search] (Pardes's defaults).
final class KnnOptions {
  const KnnOptions({this.k = 150, this.fields, this.groups, this.exactLimit = 100000, this.exactShare = 8});
  final int k;

  /// Field indexes (order given to [VectorKnnIndex.open]); null or empty = all.
  final List<int>? fields;

  /// Only these groups (e.g. book ids); null = all, empty = none.
  final Iterable<int>? groups;
  final int exactLimit, exactShare;

  Map<String, Object?> toJson() => {
        'k': k,
        'exact_limit': exactLimit,
        'exact_share': exactShare,
        if (fields != null && fields!.isNotEmpty) 'fields': fields,
        if (groups != null) 'groups': groups!.toList(),
      };
}

/// An open vector index. Read-only and thread-safe on the native side; freed
/// by [close] or, failing that, by the garbage collector.
final class VectorKnnIndex implements Finalizable {
  VectorKnnIndex._(this._handle);
  Pointer<Void> _handle;

  /// Opens the index in [directory]: [vectorFields] = its byte vector fields
  /// (searches name them by index), [idField] / [groupField] = the stored long
  /// fields holding each vector's id and group.
  static VectorKnnIndex open(String directory, List<String> vectorFields, String idField, String groupField) {
    final n = SeforimNative.instance;
    final h = using((al) {
      final (d, dl) = utf8Native(directory, al);
      final (r, rl) =
          utf8Native(jsonEncode({'vector_fields': vectorFields, 'id_field': idField, 'group_field': groupField}), al);
      return n.checkPtr(n.knnOpen(d, dl, r, rl));
    });
    final set = VectorKnnIndex._(h);
    n.knnFinalizer.attach(set, h.cast(), detach: set);
    return set;
  }

  Pointer<Void> get _live {
    if (_handle == nullptr) throw StateError('VectorKnnIndex is closed');
    return _handle;
  }

  /// The set's facts: `dims`, `fields`, `vectors`, `documents`, `user_data`.
  Map<String, dynamic> info() {
    final n = SeforimNative.instance;
    return jsonDecode(n.takeString(n.knnInfo(_live))) as Map<String, dynamic>;
  }

  /// Reads the graph and vector pages once so the first searches need no disk
  /// reads (blocking: run it in a background isolate after [open]). Returns
  /// the bytes read.
  int prefetch() {
    final n = SeforimNative.instance;
    final read = n.knnPrefetch(_live);
    if (read < 0) throw n.error();
    return read;
  }

  /// The [KnnOptions.k] nearest vectors to the host's float [query]
  /// (quantized to int8 as Pardes does).
  KnnResult search(Float32List query, [KnnOptions options = const KnnOptions()]) {
    final n = SeforimNative.instance;
    final text = using((al) {
      final q = al<Float>(query.isEmpty ? 1 : query.length);
      q.asTypedList(query.length).setAll(0, query);
      final (r, rl) = utf8Native(jsonEncode(options.toJson()), al);
      return n.takeString(n.knnSearch(_live, q, query.length, r, rl));
    });
    final j = jsonDecode(text) as Map<String, dynamic>;
    return KnnResult([
      for (final h in (j['hits'] as List).cast<Map<String, dynamic>>())
        KnnHit(h['id'] as int, h['group'] as int, (h['score'] as num).toDouble(), h['field'] as int),
    ], j['short'] as bool);
  }

  void close() {
    if (_handle == nullptr) return;
    final n = SeforimNative.instance;
    n.knnFinalizer.detach(this);
    n.knnClose(_handle);
    _handle = nullptr;
  }
}

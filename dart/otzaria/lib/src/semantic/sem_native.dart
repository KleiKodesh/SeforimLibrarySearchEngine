// The semantic ops of the engine's thin API (package:seforim_search/semantic.dart)
// with Otzaria's typed errors and row encoding.
import 'dart:typed_data';

import 'package:seforim_search/semantic.dart' as sem;
import 'package:seforim_search/seforim_search.dart' as se;

import '../engine/errors.dart';
import '../engine/index.dart';

/// A cancel token handle for a call: [cancel], else [address] (0 = none).
se.Cancel? cancelOf(SearchCancelToken? cancel, [int? address]) =>
    cancel?.token ?? (address == null || address == 0 ? null : se.Cancel.borrow(address));

/// A semantic op on handle [h] (0 = stateless), decoded once.
Object? semOp(int h, String op, [Map<String, Object?>? args, SearchCancelToken? cancel, int? cancelAddress]) =>
    guard(() => sem.semanticCall(h, op, args, cancelOf(cancel, cancelAddress)));

/// Opens a semantic object.
sem.SemanticObject semOpen(String kind, String path, [Map<String, Object?>? options]) =>
    guard(() => sem.SemanticObject.open(kind, path, options));

/// Opens a semantic object and takes its handle (close with `se.Engine.closeHandle`).
int semOpenHandle(String kind, String path, [Map<String, Object?>? options]) =>
    semOpen(kind, path, options).detach();

/// Raw row bytes as the engine's `content` (a string when valid UTF-8, else the bytes).
Object rawContent(Uint8List raw) {
  try {
    return rawText(raw);
  } on FormatException {
    return raw.toList();
  }
}

/// Rows `{line_id, content}` and their notes for the row ops.
Map<String, Object?> rowsArgs(List<int> ids, List<Uint8List> rows, List<Map<String, Object?>> notes,
        {String? name}) =>
    {
      'rows': [for (var i = 0; i < rows.length; i++) {'line_id': i < ids.length ? ids[i] : 0, 'content': rawContent(rows[i])}],
      'notes': notes,
      if (name != null) 'name': name,
    };

/// A JSON value as the text the old string replies gave.

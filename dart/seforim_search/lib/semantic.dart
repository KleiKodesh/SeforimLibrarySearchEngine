/// Semantic search over the simple semantic C ABI (semantic/ffi/simple.rs):
/// open an object (`vectors`, `hybrid`, `knn`, `query_model`, `coverage`,
/// `live_keys`), call its ops, embed texts. Requests are JSON, encoded once;
/// replies decoded once.
library;

import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'seforim_search.dart';
import 'src/ffi.dart';

/// A semantic object (close it before its index).
class SemanticObject extends Handle {
  SemanticObject._(super.handle);

  /// Opens [kind] at [path] with its [options] (e.g. `vectors` `{index}`:
  /// the line index handle).
  factory SemanticObject.open(String kind, String path, [Map<String, Object?>? options]) =>
      SemanticObject._(using((a) {
        final f = Ffi.I;
        final k = encodeString(kind), p = encodeString(path), o = encode(options);
        final out = a<Uint64>();
        if (f.semOpen(native(a, k), k.length, native(a, p), p.length, native(a, o), o.length, out) != 0) {
          _throw(f);
        }
        return out.value;
      }));

  /// An op `{op, args}` on this object.
  Object? call(String op, [Map<String, Object?>? args, Cancel? cancel]) => semanticCall(handle, op, args, cancel);

  /// Embeds [texts] (`query_model`): one Float32List per text.
  List<Float32List> embed(List<String> texts, {bool asPassage = false}) => using((a) {
        final f = Ffi.I;
        final t = encode(texts);
        final out = a<SeBytes>();
        if (f.semEmbed(handle, native(a, t), t.length, asPassage ? 1 : 0, out) != 0) _throw(f);
        final b = take(f, out.ref);
        final d = ByteData.sublistView(b);
        final n = d.getUint32(0, Endian.little), dims = d.getUint32(4, Endian.little);
        return [for (var i = 0; i < n; i++) Float32List.sublistView(b, 8 + i * dims * 4, 8 + (i + 1) * dims * 4)];
      });
}

/// A semantic op on handle [h] (0 = the stateless ops).
Object? semanticCall(int h, String op, [Map<String, Object?>? args, Cancel? cancel]) => using((a) {
      final f = Ffi.I;
      final r = encode({'op': op, if (args != null) 'args': args});
      final out = a<SeBytes>();
      if (f.semCall(h, native(a, r), r.length, cancel?.handle ?? 0, out) != 0) _throw(f);
      return takeJson(f, out.ref);
    });

Never _throw(Ffi f) {
  final e = lastError(f);
  final code = e['cancelled'] == true ? EngineError.cancelled : (e['code'] as int? ?? 0);
  throw EngineError(code == 0 ? EngineError.other : code, e['message'] as String? ?? 'native call failed');
}

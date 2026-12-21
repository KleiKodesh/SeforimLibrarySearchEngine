// Private bindings of the simple C ABI (engine-ffi/src/api.rs,
// semantic/ffi/simple.rs). Not exported: the public API is
// lib/seforim_search.dart.
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

/// `SeBytes {u8* ptr; usize len}`, returned through an out pointer.
final class SeBytes extends Struct {
  external Pointer<Uint8> ptr;
  @Size()
  external int len;
}

/// The library's own path, through the Dart native asset the build hook
/// bundles (throws when no asset is bundled).
@Native<Pointer<Utf8> Function()>(
    symbol: 'se_native_library_path', assetId: 'package:seforim_search/seforim_search_native')
external Pointer<Utf8> _assetLibraryPath();

typedef P = Pointer<Uint8>;

/// The loaded library's entry points (one per isolate; handles are
/// process-wide, so any isolate can use a handle another one opened).
final class Ffi {
  Ffi._(this.lib, this.path)
      : free = lib.lookupFunction<Void Function(SeBytes), void Function(SeBytes)>('se_free'),
        error = lib.lookupFunction<Int32 Function(Pointer<SeBytes>), int Function(Pointer<SeBytes>)>('se_error'),
        about = lib.lookupFunction<Int32 Function(Pointer<SeBytes>), int Function(Pointer<SeBytes>)>('se_about'),
        open = lib.lookupFunction<Int32 Function(P, Size, P, Size, Pointer<Uint64>),
            int Function(P, int, P, int, Pointer<Uint64>)>('se_open'),
        close = lib.lookupFunction<Int32 Function(Uint64), int Function(int)>('se_close'),
        call = lib.lookupFunction<Int32 Function(Uint64, P, Size, Pointer<SeBytes>),
            int Function(int, P, int, Pointer<SeBytes>)>('se_call'),
        searchOpen = lib.lookupFunction<Int32 Function(Uint64, P, Size, Uint64, Pointer<Uint64>),
            int Function(int, P, int, int, Pointer<Uint64>)>('se_search_open'),
        next = lib.lookupFunction<Int32 Function(Uint64, Uint64, Pointer<SeBytes>),
            int Function(int, int, Pointer<SeBytes>)>('se_next'),
        sessionInfo = lib.lookupFunction<Int32 Function(Uint64, Pointer<SeBytes>),
            int Function(int, Pointer<SeBytes>)>('se_session_info'),
        sessionCall = lib.lookupFunction<Int32 Function(Uint64, P, Size, Pointer<SeBytes>),
            int Function(int, P, int, Pointer<SeBytes>)>('se_session_call'),
        cancelNew = lib.lookupFunction<Int32 Function(Pointer<Uint64>), int Function(Pointer<Uint64>)>('se_cancel_new'),
        cancel = lib.lookupFunction<Int32 Function(Uint64), int Function(int)>('se_cancel'),
        cancelFree = lib.lookupFunction<Int32 Function(Uint64), int Function(int)>('se_cancel_free'),
        writerNew = lib.lookupFunction<Int32 Function(Uint64, P, Size, Pointer<Uint64>),
            int Function(int, P, int, Pointer<Uint64>)>('se_writer_new'),
        writerFeed = lib.lookupFunction<Int32 Function(Uint64, Uint32, P, Size), int Function(int, int, P, int)>(
            'se_writer_feed'),
        writerOp = lib.lookupFunction<Int32 Function(Uint64, P, Size, Pointer<SeBytes>),
            int Function(int, P, int, Pointer<SeBytes>)>('se_writer_op'),
        writerSave = lib.lookupFunction<Int32 Function(Uint64, Uint32, P, Size, Uint64, Pointer<SeBytes>),
            int Function(int, int, P, int, int, Pointer<SeBytes>)>('se_writer_save'),
        semOpen = lib.lookupFunction<Int32 Function(P, Size, P, Size, P, Size, Pointer<Uint64>),
            int Function(P, int, P, int, P, int, Pointer<Uint64>)>('se_sem_open'),
        semCall = lib.lookupFunction<Int32 Function(Uint64, P, Size, Uint64, Pointer<SeBytes>),
            int Function(int, P, int, int, Pointer<SeBytes>)>('se_sem_call'),
        semEmbed = lib.lookupFunction<Int32 Function(Uint64, P, Size, Int32, Pointer<SeBytes>),
            int Function(int, P, int, int, Pointer<SeBytes>)>('se_sem_embed');

  final DynamicLibrary lib;
  final String path;
  final void Function(SeBytes) free;
  final int Function(Pointer<SeBytes>) error, about;
  final int Function(P, int, P, int, Pointer<Uint64>) open;
  final int Function(int) close, cancel, cancelFree;
  final int Function(int, P, int, Pointer<SeBytes>) call, sessionCall, writerOp;
  final int Function(int, P, int, int, Pointer<Uint64>) searchOpen;
  final int Function(int, int, Pointer<SeBytes>) next;
  final int Function(int, Pointer<SeBytes>) sessionInfo;
  final int Function(Pointer<Uint64>) cancelNew;
  final int Function(int, P, int, Pointer<Uint64>) writerNew;
  final int Function(int, int, P, int) writerFeed;
  final int Function(int, int, P, int, int, Pointer<SeBytes>) writerSave;
  final int Function(P, int, P, int, P, int, Pointer<Uint64>) semOpen;
  final int Function(int, P, int, int, Pointer<SeBytes>) semCall;
  final int Function(int, P, int, int, Pointer<SeBytes>) semEmbed;

  static Ffi? _instance;

  /// The library for this isolate: [path], else `SEFORIM_SEARCH_NATIVE`, else
  /// the bundled native asset, else the platform name on the loader path.
  static Ffi load([String? path]) {
    if (path == null && _instance != null) return _instance!;
    final name = Platform.isWindows
        ? 'seforim_search_native.dll'
        : Platform.isMacOS || Platform.isIOS
            ? 'libseforim_search_native.dylib'
            : 'libseforim_search_native.so';
    final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
    final candidate = path ?? (env != null && env.isNotEmpty ? env : _asset()) ?? name;
    final lib = Platform.isIOS && path == null ? DynamicLibrary.process() : DynamicLibrary.open(candidate);
    return _instance = Ffi._(lib, candidate);
  }

  static String? _asset() {
    try {
      final p = _assetLibraryPath().toDartString();
      return p.isEmpty ? null : p;
    } catch (_) {
      return null;
    }
  }

  static Ffi get I => _instance ?? load();
}

/// The thread's last error, decoded once: `{code, cancelled, message}`.
Map<String, Object?> lastError(Ffi f) {
  return using((a) {
    final out = a<SeBytes>();
    if (f.error(out) != 0) return const {'code': 1, 'cancelled': false, 'message': 'native call failed'};
    return (takeJson(f, out.ref) as Map).cast<String, Object?>();
  });
}

/// Copies and frees an engine buffer.
Uint8List take(Ffi f, SeBytes b) {
  if (b.ptr == nullptr || b.len == 0) {
    if (b.ptr != nullptr) f.free(b);
    return Uint8List(0);
  }
  try {
    return Uint8List.fromList(b.ptr.asTypedList(b.len));
  } finally {
    f.free(b);
  }
}

final _decoder = const Utf8Decoder().fuse(const JsonDecoder());

/// An engine reply decoded once, straight from the native bytes (null = empty).
Object? takeJson(Ffi f, SeBytes b) {
  if (b.ptr == nullptr || b.len == 0) {
    if (b.ptr != nullptr) f.free(b);
    return null;
  }
  try {
    return _decoder.convert(b.ptr.asTypedList(b.len));
  } finally {
    f.free(b);
  }
}

/// [bytes] in native memory from [a] (at least 1 byte, never null).
Pointer<Uint8> native(Allocator a, List<int> bytes) {
  final p = a<Uint8>(bytes.isEmpty ? 1 : bytes.length);
  p.asTypedList(bytes.length).setAll(0, bytes);
  return p;
}

/// A request encoded once (JSON, UTF-8).
Uint8List encode(Object? v) =>
    v == null ? Uint8List(0) : _encoder.convert(v) as Uint8List;

final _encoder = JsonUtf8Encoder();

/// UTF-8 bytes of a plain string argument (a path, a kind).
Uint8List encodeString(String s) => utf8.encode(s);

/// A JSON block decoded once from its bytes.
Object? decodeJson(Uint8List b) => _decoder.convert(b);

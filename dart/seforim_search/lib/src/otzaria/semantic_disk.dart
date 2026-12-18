/// Free space on a folder's volume, for the disk-space check before a
/// download (Otzaria's `insufficientDiskSpace`).
library;

import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

/// Free bytes on a volume (-1: unknown, the check is skipped) and an id that
/// tells volumes apart (null: unknown).
class SemanticDiskSpace {
  const SemanticDiskSpace(this.freeBytes, [this.volumeId]);
  final int freeBytes;
  final String? volumeId;
  static const unknown = SemanticDiskSpace(-1);
}

/// Reads the free space of the volume holding [path] (the nearest existing
/// folder up from it): GetDiskFreeSpaceExW on Windows, `df -Pk` elsewhere.
Future<SemanticDiskSpace> semanticDiskSpace(String path) async {
  var dir = Directory(path).absolute;
  while (!await dir.exists()) {
    final parent = dir.parent;
    if (parent.path == dir.path) return SemanticDiskSpace.unknown;
    dir = parent;
  }
  try {
    return Platform.isWindows ? _windows(dir.path) : await _df(dir.path);
  } catch (_) {
    return SemanticDiskSpace.unknown;
  }
}

typedef _FreeNative = Int32 Function(Pointer<Utf16>, Pointer<Uint64>, Pointer<Uint64>, Pointer<Uint64>);
typedef _FreeDart = int Function(Pointer<Utf16>, Pointer<Uint64>, Pointer<Uint64>, Pointer<Uint64>);
typedef _RootNative = Int32 Function(Pointer<Utf16>, Pointer<Utf16>, Uint32);
typedef _RootDart = int Function(Pointer<Utf16>, Pointer<Utf16>, int);

SemanticDiskSpace _windows(String path) {
  final k32 = DynamicLibrary.open('kernel32.dll');
  final free = k32.lookupFunction<_FreeNative, _FreeDart>('GetDiskFreeSpaceExW');
  final root = k32.lookupFunction<_RootNative, _RootDart>('GetVolumePathNameW');
  return using((arena) {
    final p = path.toNativeUtf16(allocator: arena);
    final avail = arena<Uint64>();
    if (free(p, avail, nullptr, nullptr) == 0) return SemanticDiskSpace.unknown;
    final buf = arena<Uint16>(1024).cast<Utf16>();
    final volume = root(p, buf, 1024) != 0 ? buf.toDartString().toLowerCase() : null;
    return SemanticDiskSpace(avail.value, volume);
  });
}

Future<SemanticDiskSpace> _df(String path) async {
  final r = await Process.run('df', ['-Pk', path]);
  if (r.exitCode != 0) return SemanticDiskSpace.unknown;
  final lines = (r.stdout as String).trim().split('\n');
  if (lines.length < 2) return SemanticDiskSpace.unknown;
  final cols = lines.last.trim().split(RegExp(r'\s+'));
  if (cols.length < 6) return SemanticDiskSpace.unknown;
  final kb = int.tryParse(cols[3]);
  return kb == null ? SemanticDiskSpace.unknown : SemanticDiskSpace(kb * 1024, cols[0]);
}

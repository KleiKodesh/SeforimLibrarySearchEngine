/// The one-file zip a model release may publish beside a file (Otzaria's
/// `tokenizer.json.zip`): read with dart:io's raw deflate, no archive package.
library;

import 'dart:io';
import 'dart:typed_data';

/// Extracts the single entry of [archive] to [dest] when it is one file named
/// [name] of [size] bytes (stored or deflated, no zip64). Returns false for
/// any other archive, a damaged one included; [dest] is then removed.
Future<bool> extractSingleZipEntry(String archive, String name, int size, String dest) async {
  final raf = await File(archive).open();
  try {
    final entry = await _singleEntry(raf);
    if (entry == null || entry.name != name || entry.size != size || entry.isDir) return false;
    await raf.setPosition(entry.localOffset);
    final local = await raf.read(30);
    if (local.length != 30 || _u32(local, 0) != 0x04034b50) return false;
    final dataStart = entry.localOffset + 30 + _u16(local, 26) + _u16(local, 28);
    await raf.setPosition(dataStart);
    final out = File(dest).openWrite();
    var ok = false;
    try {
      final compressed = _range(raf, entry.compressedSize);
      final Stream<List<int>> data = switch (entry.method) {
        0 => compressed,
        8 => compressed.transform(ZLibDecoder(raw: true)),
        _ => throw const FormatException('zip method'),
      };
      await out.addStream(data);
      ok = true;
    } on FormatException {
      ok = false;
    } finally {
      await out.flush();
      await out.close();
    }
    if (!ok || await File(dest).length() != size) {
      await File(dest).delete();
      return false;
    }
    return true;
  } on FileSystemException {
    if (await File(dest).exists()) await File(dest).delete();
    rethrow;
  } catch (_) {
    // a damaged archive (bad offsets, truncated data) holds no file
    if (await File(dest).exists()) await File(dest).delete();
    return false;
  } finally {
    await raf.close();
  }
}

Stream<List<int>> _range(RandomAccessFile raf, int length) async* {
  var left = length;
  while (left > 0) {
    final chunk = await raf.read(left < 1 << 16 ? left : 1 << 16);
    if (chunk.isEmpty) throw const FormatException('zip truncated');
    left -= chunk.length;
    yield chunk;
  }
}

typedef _Entry = ({String name, int size, int compressedSize, int method, int localOffset, bool isDir});

Future<_Entry?> _singleEntry(RandomAccessFile raf) async {
  final len = await raf.length();
  if (len < 22) return null;
  final tailLen = len < 65557 ? len : 65557;
  await raf.setPosition(len - tailLen);
  final tail = await raf.read(tailLen);
  var eocd = -1;
  for (var i = tail.length - 22; i >= 0; i--) {
    if (_u32(tail, i) == 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0 || _u16(tail, eocd + 10) != 1) return null;
  final cdSize = _u32(tail, eocd + 12), cdOffset = _u32(tail, eocd + 16);
  if (cdOffset == 0xffffffff || cdOffset + cdSize > len) return null;
  await raf.setPosition(cdOffset);
  final cd = await raf.read(cdSize);
  if (cd.length < 46 || _u32(cd, 0) != 0x02014b50) return null;
  final nameLen = _u16(cd, 28);
  if (46 + nameLen > cd.length) return null;
  final name = String.fromCharCodes(cd.sublist(46, 46 + nameLen));
  final csize = _u32(cd, 20), usize = _u32(cd, 24);
  if (csize == 0xffffffff || usize == 0xffffffff) return null;
  return (
    name: name,
    size: usize,
    compressedSize: csize,
    method: _u16(cd, 10),
    localOffset: _u32(cd, 42),
    isDir: name.endsWith('/')
  );
}

int _u16(Uint8List b, int o) => b[o] | b[o + 1] << 8;
int _u32(Uint8List b, int o) => b[o] | b[o + 1] << 8 | b[o + 2] << 16 | b[o + 3] << 24;

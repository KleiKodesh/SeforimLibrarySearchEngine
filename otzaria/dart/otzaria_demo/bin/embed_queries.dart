// Query vectors for the hash-set measurement (docs/SEMANTIC-HASH-PLAN.md,
// .github/workflows/hasheval.yml; a prototype, not a feature): each line's
// text embedded exactly as `semantic-search` embeds a query (Meivin query
// recipe, normalization, L2 norm), in two forms: the first N words (a short
// typed query) and the full line. Output for seforim-vectors/examples/hash_eval.rs:
// "HQV1", u32 count, u32 dims, then per query u64 line id, u8 kind (0 short,
// 1 full), 3 pad bytes, f32 x dims (little-endian).
//
// dart run bin/embed_queries.dart --db seforim.db --native dll --ort dll --model dir
//   --lines a,b,c --out queries.bin [--words 5]

import 'dart:io';
import 'dart:typed_data';

import 'package:otzaria_demo/seforim_db.dart';
import 'package:seforim_search/seforim_search.dart';

void main(List<String> args) {
  String? opt(String name) {
    final i = args.indexOf(name);
    return i >= 0 && i + 1 < args.length ? args[i + 1] : null;
  }

  String need(String name) => opt(name) ?? (throw ArgumentError('missing $name'));
  SeforimNative.load(opt('--native'));
  final db = SeforimDb.open(need('--db'));
  final words = int.parse(opt('--words') ?? '5');
  final lines = [for (final p in need('--lines').split(',')) if (p.trim().isNotEmpty) int.parse(p.trim())];
  final texts = db.lineTexts(lines);
  final emb = MeivinEmbedder.open(need('--model'), need('--ort'));
  final out = BytesBuilder();
  var count = 0, dims = 0, skipped = 0;
  final sw = Stopwatch()..start();
  try {
    for (final id in lines) {
      final full = (texts[id] ?? '').replaceAll(RegExp(r'<[^>]*>'), ' ').trim();
      final short = full.split(RegExp(r'\s+')).where((w) => w.isNotEmpty).take(words).join(' ');
      final forms = [(0, short), (1, full)];
      final vectors = <(int, Float32List)>[];
      try {
        for (final (kind, text) in forms) {
          vectors.add((kind, emb.embedQuery(text)));
        }
      } on ArgumentError {
        skipped++; // no text left to embed
        continue;
      }
      for (final (kind, v) in vectors) {
        dims = v.length;
        final rec = ByteData(12);
        rec.setUint64(0, id, Endian.little);
        rec.setUint8(8, kind);
        out.add(rec.buffer.asUint8List());
        final f = ByteData(4 * v.length);
        for (var d = 0; d < v.length; d++) {
          f.setFloat32(4 * d, v[d], Endian.little);
        }
        out.add(f.buffer.asUint8List());
        count++;
      }
    }
  } finally {
    emb.dispose();
    db.close();
  }
  final head = ByteData(12)
    ..setUint8(0, 0x48) // H
    ..setUint8(1, 0x51) // Q
    ..setUint8(2, 0x56) // V
    ..setUint8(3, 0x31) // 1
    ..setUint32(4, count, Endian.little)
    ..setUint32(8, dims, Endian.little);
  File(need('--out')).writeAsBytesSync([...head.buffer.asUint8List(), ...out.takeBytes()]);
  stdout.writeln('embedded $count query vectors ($dims dims) from ${lines.length} lines, '
      '$skipped lines skipped (no text), embed total ${_ms(sw.elapsedMilliseconds)}');
}

String _ms(int ms) => ms < 1000 ? '$ms ms' : '${(ms / 60000).toStringAsFixed(2)} min';

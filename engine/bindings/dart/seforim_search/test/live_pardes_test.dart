// Live: Pardes's real semantic pack through Dart (QueryModel + VectorKnnIndex,
// C ABI se_query_* + se_knn_*, Rust), the Dart leg of semantic-live.yml beside
// engine/bindings/ffi/engine-ffi/tests/live_pardes.rs, with the same checks. Needs the pack unpacked
// and KitveiHakodesh's reference (SemanticSearchCheck/testdata: queries.txt,
// vectors.f32 = Pardes's own query vectors, hits.txt = the k-NN ids that matched
// Pardes): SEFORIM_TEST_ORT, SEFORIM_TEST_PARDES_PACK (folder holding
// pardes-model/ and pardes.vec.lucene/), SEFORIM_TEST_PARDES_REF. Skipped when
// unset, unless SEFORIM_TEST_REQUIRE is set: then it fails. Prints counts only.
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

String? _nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/${SeforimNative.defaultFileName}');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

void main() {
  final env = Platform.environment;
  final ort = env['SEFORIM_TEST_ORT'];
  final pack = env['SEFORIM_TEST_PARDES_PACK'];
  final refDir = env['SEFORIM_TEST_PARDES_REF'];
  final native = _nativePath();
  final ready = ort != null && pack != null && refDir != null && native != null;
  if (!ready) {
    if (env['SEFORIM_TEST_REQUIRE'] != null) {
      test('pardes live inputs present', () => fail('SEFORIM_TEST_REQUIRE set but inputs missing'));
    }
    return;
  }

  test('pardes pack: reference hits through Dart', () {
    SeforimNative.load(native);
    final queries = [for (final l in File('$refDir/queries.txt').readAsLinesSync()) l.trim()];
    final want = [
      for (final l in File('$refDir/hits.txt').readAsLinesSync())
        if (l.trim().isNotEmpty) [for (final x in l.trim().split(' ')) int.parse(x)]
    ];
    final raw = File('$refDir/vectors.f32').readAsBytesSync();
    final reference = raw.buffer.asByteData(raw.offsetInBytes, raw.lengthInBytes);
    expect(want.length, queries.length);
    final n = queries.length;
    final dims = raw.lengthInBytes ~/ 4 ~/ n;

    QueryModel.initRuntime(ort);
    final model = QueryModel.open('$pack/pardes-model');
    final set = VectorKnnIndex.open('$pack/pardes.vec.lucene', ['vec', 'vec_base'], 'line_id', 'book_id');
    try {
      expect(model.dimension, dims);
      final info = set.info();
      stdout.writeln('pack: ${info['vectors']} vectors, ${info['dims']} dims');
      expect(info['dims'], dims);
      expect(info['vectors'] as int, greaterThan(1000000), reason: 'pack too small');
      expect(set.prefetch(), greaterThan(0));

      var same = 0, top10 = 0, overlap = 0;
      final sw = Stopwatch()..start();
      for (var q = 0; q < n; q++) {
        // Pardes's own query vector: the engine's k-NN must give the hits that matched Pardes.
        final v = Float32List(dims);
        for (var i = 0; i < dims; i++) {
          v[i] = reference.getFloat32((q * dims + i) * 4, Endian.little);
        }
        final got = [for (final h in set.search(v).hits) h.id];
        if (_eq(got, want[q])) same++;
        if (got.length >= 10 && _eq(got.sublist(0, 10), want[q].sublist(0, 10))) top10++;
        // The engine's own query vector, end to end (int8 kernels differ by CPU: overlap, not order).
        final ours = [for (final h in set.search(model.embed(queries[q])).hits) h.id];
        final wantTop = want[q].take(10).toSet();
        overlap += ours.take(10).where(wantTop.contains).length;
      }
      stdout.writeln('pardes k-NN (Dart): reference vectors $same/$n lists identical, $top10/$n top-10 identical; '
          'engine-embedded queries: top-10 overlap $overlap/${n * 10}; '
          '${(sw.elapsedMilliseconds / (2 * n)).toStringAsFixed(1)} ms/query');
      // As live_pardes.rs and SemanticSearchCheck.
      expect(top10 + 2, greaterThanOrEqualTo(n), reason: 'k-NN hits differ from the reference');
      expect(overlap * 10, greaterThanOrEqualTo(n * 10 * 8), reason: 'engine-embedded queries: top-10 overlap');
    } finally {
      set.close();
      model.close();
    }
    // A closed set refuses further use.
    expect(() => set.info(), throwsStateError);
  }, timeout: const Timeout(Duration(minutes: 30)));
}

bool _eq(List<int> a, List<int> b) {
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] != b[i]) return false;
  }
  return true;
}

// Live end-to-end check of Otzaria's semantic search on the engine (semantic-live.yml): Otzaria's real
// library index, its vector set and query model opened with Otzaria's call (openSemanticArtifact: identity
// check, C ABI, Rust), real queries embedded, then semantic and hybrid searches. Reference: library lines
// as queries must find themselves (the vectors are Otzaria's own, embedded by Otzaria's passage encoder),
// as KitveiHakodesh's SemanticSearchCheck checks the app. Prints counts only (no Hebrew in the log).
// [replayFile]: every query, its vector, options and hits, and every row and text the engine asked
// for, written as JSON for the same check straight through the C ABI from Rust
// (engine/bindings/ffi/engine-ffi/tests/live_otzaria.rs), which must give the same vectors and hits.

import 'dart:convert';

import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart';

import 'seforim_db.dart';

String _hex(Uint8List b) {
  final sb = StringBuffer();
  for (final x in b) {
    sb.write(x.toRadixString(16).padLeft(2, '0'));
  }
  return sb.toString();
}

String _plain(String s) => s.replaceAll(RegExp(r'<[^>]*>'), ' ').replaceAll(RegExp(r'\s+'), ' ').trim();

/// Returns the number of failed checks (0 = all passed).
int semanticLiveCommand(SeforimDb db, String indexDir,
    {required String vectorsDir,
    required String modelGraph,
    required String identityJson,
    required String ortLibrary,
    String? queriesFile,
    String? segment,
    String? manifestJson,
    int lines = 40,
    int threads = 0,
    String? replayFile}) {
  var failures = 0;
  void fail(String what) {
    failures++;
    stdout.writeln('FAIL $what');
  }

  // 0. Otzaria's release installed into the set folder through the engine, as Otzaria installs it:
  // segment verified against its manifest, the release's model checked against the query model's model.json.
  if (segment != null && manifestJson != null) {
    final sw = Stopwatch()..start();
    final r = installVectorSegment(vectorsDir, segment, manifestJson, expectedModelJson: identityJson);
    stdout.writeln('install ${sw.elapsed.inSeconds} s: ${r.kind}, library ${r.libraryVersion}, generation ${r.generation}, '
        'slots ${r.slotsAdded}, ${r.bytesOnDisk >> 20} MB');
    if (r.slotsAdded == 0 && !r.alreadyApplied) fail('install added no vectors');
  }
  // What the engine asked the host for and what it answered, for the Rust replay.
  // Each row is recorded once (the resolver asks for the same books' rows again on every search; recording
  // every batch made a replay of tens of GB): a batch keeps only the rows no earlier batch recorded.
  final rowBatches = <Map<String, Object?>>[];
  final recordedRows = <int>{};
  final servedTexts = <String, String>{};
  final asked = <Map<String, Object?>>[];
  List<SemanticRow> rows(List<int> ids) {
    final r = db.semanticRows(ids);
    if (replayFile != null) {
      final fresh = [for (final x in r) if (recordedRows.add(x.lineId)) x];
      if (fresh.isNotEmpty) {
        rowBatches.add({
          'ids': [for (final x in fresh) x.lineId],
          'raw': [for (final x in fresh) _hex(x.raw)],
          'notes': rowNotes(fresh),
        });
      }
    }
    return r;
  }

  Map<int, Uint8List> texts(List<int> ids) {
    final t = db.rawContents(ids);
    if (replayFile != null) {
      for (final id in ids) {
        servedTexts['$id'] = _hex(t[id] ?? Uint8List(0));
      }
    }
    return t;
  }

  Map<String, Object?> record(String text, Float32List q) {
    final m = <String, Object?>{'text': text, 'vector': [for (final x in q) x], 'hybrid': <Object?>[]};
    if (replayFile != null) asked.add(m);
    return m;
  }

  final index = SeforimIndex.open(indexDir);
  try {
    final sw = Stopwatch()..start();
    final artifact = index.openSemanticArtifact(vectorsDir, modelGraph, identityJson, onnxRuntimePath: ortLibrary);
    final v = artifact.vectors;
    stdout.writeln('artifact open ${sw.elapsedMilliseconds} ms: set library ${v.libraryReleaseTag}, dims ${v.dims}, '
        'slots ${v.slotsLive}, books mapped ${v.booksMapped}, unmapped ${v.booksUnmapped}; model dims ${artifact.model.dimension}');
    if (v.booksMapped == 0) fail('no book of the set is in the index');
    if (v.booksUnmapped > v.booksMapped ~/ 50) fail('${v.booksUnmapped} set books not in the index (library mismatch)');
    try {
      // 1. Library lines as queries: semantic search, then Otzaria's hybrid session.
      final max = db.db.select('SELECT MAX(id) AS m FROM line').first['m'] as int;
      final random = Random(7);
      var lineCount = 0, first = 0, top10 = 0, hybridTop10 = 0, semanticOnlyTop10 = 0;
      for (var tries = 0; lineCount < lines && tries < 4000; tries++) {
        final id = 1 + random.nextInt(max - 1);
        final plain = _plain(db.lineTexts([id])[id] ?? '');
        if (plain.length < 60 || plain.length > 250) continue;
        lineCount++;
        // progress (a slow runner shows where the time goes)
        if (lineCount % 10 == 1) stdout.writeln('  line $lineCount at ${sw.elapsed.inSeconds} s');
        final q = artifact.model.embed(plain);
        final rec = record(plain, q);
        final options = SemanticOptions(k: 50, threads: threads);
        final r = index.semanticSearch(q, options, null, null, rows);
        rec['semantic'] = {'options': options.toJson(), 'ids': [for (final h in r.hits) h.lineId]};
        final ownIds = <int>{};
        // The same words may stand in several books: a hit with the same text counts.
        final hitTexts = db.lineTexts([for (final h in r.hits) h.lineId]);
        bool own(int lineId) => lineId == id || _plain(hitTexts[lineId] ?? '') == plain;
        ownIds.addAll([for (final h in r.hits) if (own(h.lineId)) h.lineId]);
        final rank = r.hits.indexWhere((h) => own(h.lineId));
        if (rank == 0) first++;
        if (rank >= 0 && rank < 10) top10++;
        for (final retrieval in [HybridRetrieval.hybrid, HybridRetrieval.semanticOnly]) {
          final hybridOptions = HybridOptions(retrieval: retrieval, threads: threads);
          final h = index.hybridSession(plain, q, hybridOptions);
          try {
            final page = h.page(0, 10, texts: texts, rows: rows);
            (rec['hybrid'] as List).add({'options': hybridOptions.toJson(), 'ids': [for (final f in page.hits) f.lineId]});
            final pageTexts = db.lineTexts([for (final f in page.hits) f.lineId]);
            ownIds.addAll([
              for (final f in page.hits)
                if (f.lineId == id || _plain(pageTexts[f.lineId] ?? '') == plain) f.lineId
            ]);
            if (page.hits.any((f) => f.lineId == id || _plain(pageTexts[f.lineId] ?? '') == plain)) {
              retrieval == HybridRetrieval.hybrid ? hybridTop10++ : semanticOnlyTop10++;
            }
          } finally {
            h.close();
          }
        }
        rec['own'] = ownIds.toList();
      }
      stdout.writeln('own line: semantic first $first/$lineCount, top 10 $top10/$lineCount; '
          'hybrid top 10 $hybridTop10/$lineCount; hybrid semantic-only top 10 $semanticOnlyTop10/$lineCount');
      if (lineCount < lines) fail('only $lineCount library lines to ask');
      if (top10 < lineCount * 8 ~/ 10) fail('lines do not find themselves (semantic)');
      if (hybridTop10 < lineCount * 8 ~/ 10) fail('lines do not find themselves (hybrid)');
      if (semanticOnlyTop10 < lineCount * 8 ~/ 10) fail('lines do not find themselves (hybrid, semantic only)');

      // 2. Real user queries (KitveiHakodesh's test queries): every one gets semantic hits and a hybrid page.
      if (queriesFile != null) {
        final queries = [
          for (final l in File(queriesFile).readAsLinesSync())
            if (l.trim().isNotEmpty) l.trim()
        ];
        var empty = 0, hybridEmpty = 0, exactNoMatch = 0;
        final times = <int>[];
        stdout.writeln('  queries from ${sw.elapsed.inSeconds} s');
        for (final query in queries) {
          final t = Stopwatch()..start();
          final q = artifact.model.embed(query);
          final options = SemanticOptions(k: 10, threads: threads);
          final r = index.semanticSearch(q, options, null, null, rows);
          times.add(t.elapsedMilliseconds);
          final rec = record(query, q);
          rec['semantic'] = {'options': options.toJson(), 'ids': [for (final h in r.hits) h.lineId]};
          if (r.hits.isEmpty) empty++;
          final hybridOptions = HybridOptions(threads: threads);
          final h = index.hybridSession(query, q, hybridOptions);
          try {
            final page = h.page(0, 10, texts: texts, rows: rows);
            (rec['hybrid'] as List).add({'options': hybridOptions.toJson(), 'ids': [for (final f in page.hits) f.lineId]});
            if (page.hits.isEmpty) {
              // Otzaria's rule: a query that is one quotation is exact, the semantic side is skipped (it runs
              // lexical only), so no lexical match means no hits. Anything else must have hits.
              final m = page.meta;
              if (m.executedMode == HybridRetrieval.lexicalOnly && m.lexicalTotal == 0 && m.fallbackKind == null) {
                exactNoMatch++;
              } else {
                hybridEmpty++;
              }
            }
          } finally {
            h.close();
          }
        }
        times.sort();
        stdout.writeln('${queries.length} queries: $empty without semantic hits, $hybridEmpty without hybrid hits '
            '($exactNoMatch exact queries without a lexical match, as Otzaria); '
            'embed + search median ${times[times.length ~/ 2]} ms, slowest ${times.last} ms');
        if (empty > 0) fail('$empty queries with no semantic hits');
        if (hybridEmpty > 0) fail('$hybridEmpty queries with no hybrid hits');
      }
    } finally {
      artifact.close();
    }
  } finally {
    index.close();
  }
  if (replayFile != null) {
    // streamed to the file: one JSON string of the whole replay would need its size again in memory
    final file = File(replayFile).openSync(mode: FileMode.write);
    try {
      final sink = JsonUtf8Encoder().startChunkedConversion(_FileSink(file));
      sink.add({'rows': rowBatches, 'texts': servedTexts, 'queries': asked});
      sink.close();
    } finally {
      file.closeSync();
    }
    stdout.writeln('replay: ${asked.length} queries, ${rowBatches.length} row batches (${recordedRows.length} rows), '
        '${servedTexts.length} texts, ${File(replayFile).lengthSync() >> 20} MB');
  }
  stdout.writeln(failures == 0 ? 'ALL OK' : '$failures FAILED');
  return failures;
}

/// A byte sink writing to an open file (the caller closes the file).
final class _FileSink implements Sink<List<int>> {
  _FileSink(this._file);
  final RandomAccessFile _file;
  @override
  void add(List<int> data) => _file.writeFromSync(data);
  @override
  void close() {}
}

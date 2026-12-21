// Otzaria's SemanticSearchResponse built from an engine page: every field
// Otzaria's app reads, from a page with hits (no native library needed).
import 'dart:convert';
import 'dart:typed_data';

import 'package:seforim_search/otzaria_semantic.dart';
import 'package:seforim_search/seforim_search.dart';
import 'package:test/test.dart';

void main() {
  const hits = [
    FusedHit(10, 3, 0, 0.9, 1.5, 0.8, 'both', 2, 7),
    FusedHit(11, 4, null, 0.5, null, 0.5, 'semantic', 0x80000000, 0, true, 3, [(12, 4), (13, 5)]),
  ];
  const meta = HybridMeta(42, true, 17, false, HybridRetrieval.hybrid, HybridRetrieval.hybrid, true,
      'candidate window capped', null, true, 1, 0, false, 9,
      HybridTimings(2, 1.5, 4.0, null, 4.0, null, 0.5, 0.25, 0.1, 6.35));
  const page = HybridPage(hits, true, 200, 42, false, meta);

  test('fields map as Otzaria reads them', () {
    final r = SemanticSearchResponse.fromPage(page,
        displays: [
          const SemanticResultDisplay(
              title: 'Book', reference: 'Book 1:1', snippetHtml: '<b>x</b>', isHighlighted: true, segment: 41)
        ],
        elapsed: const Duration(milliseconds: 12),
        sessionRestarted: true,
        embedded: const Duration(milliseconds: 3),
        painted: const Duration(milliseconds: 1));
    expect((r.totalCount, r.lexicalTotalCount, r.countsAreExact, r.truncated, r.candidateWindowTruncated),
        (17, 42, false, true, true));
    expect((r.requestedMode, r.executedMode, r.semanticAvailable), (
      SemanticRetrievalMode.hybrid,
      SemanticExecutedMode.hybrid,
      true,
    ));
    expect((r.hasMore, r.sessionRestarted, r.latencyMs, r.fallbackKind, r.groupCount),
        (true, true, BigInt.from(12), null, 9));
    expect(r.fallbackReason, 'candidate window capped');
    final t = r.timings!;
    expect((t.expansions, t.lexicalMs, t.semanticMs, t.embedMs, t.scanMs, t.resolveMs),
        (2, 1.5, 7.0, 3.0, 4.0, null), reason: 'the query embedding counts in the semantic half');
    expect((t.fuseMs, t.hydrateMs, t.pageMs, t.totalMs), (0.5, 0.25, 1.1, 12.0),
        reason: 'the host display reading counts in the page; total = the whole call');
    final a = r.results[0], b = r.results[1];
    expect((a.id, a.segment, a.title, a.reference, a.snippetHtml, a.isHighlighted),
        (BigInt.from(10), BigInt.from(41), 'Book', 'Book 1:1', '<b>x</b>', true),
        reason: 'segment = the line index the host gives');
    expect((a.source, a.lexicalScore, a.semanticScore, a.fusedScore, a.matchedWindow, a.mergedCount),
        (SemanticResultSource.both, 1.5, 0.8, 0.9, 2, 1));
    expect((b.source, b.lexicalScore, b.textStatus, b.matchedWindow), (
      SemanticResultSource.semantic,
      null,
      TextStatus.unavailable,
      255,
    ), reason: 'no display given for the second hit; bit 31 = through a neighbour');
    expect(b.mergedCount, 3);
    expect(b.merged.map((m) => (m.id.toInt(), m.segment.toInt())), [(12, 0), (13, 0)],
        reason: 'no display: ids only, segment 0');
    expect(otzariaMatchedWindow(3), 3);
    expect(r.page, same(page));
  });

  test('display from row texts: escaped, cut, stale and missing lines', () {
    final d = semanticDisplaysFromTexts(hits, (ids) => {10: Uint8List.fromList(utf8.encode('a<b>&' * 100))},
        maxChars: 5);
    expect((d[0].snippetHtml, d[0].textStatus), ('a&lt;b&gt;&amp;', TextStatus.ok));
    expect(d[1].textStatus, TextStatus.unavailable);
    final stale = semanticDisplaysFromTexts(hits, (ids) => {for (final i in ids) i: Uint8List.fromList([65])});
    expect(stale[1].textStatus, TextStatus.stale);
  });

  test('fallback kind and the disabled mode', () {
    const lex = HybridMeta(0, false, 0, true, HybridRetrieval.hybrid, HybridRetrieval.lexicalOnly, false, 'no model',
        'not_configured', false, 0);
    final r = SemanticSearchResponse.fromPage(const HybridPage([], false, 0, 0, true, lex),
        displays: const [], elapsed: Duration.zero, modelOpen: false);
    expect((r.executedMode, r.fallbackKind), (SemanticExecutedMode.disabled, SemanticFailureKind.notConfigured));
    expect((r.timings, r.groupCount), (null, null), reason: 'Otzaria: the fallback has no timings');
    const asked = HybridMeta(0, false, 0, true, HybridRetrieval.lexicalOnly, HybridRetrieval.lexicalOnly, false, null,
        null, false, 0);
    final plain = SemanticSearchResponse.fromPage(const HybridPage([], false, 0, 0, true, asked),
        displays: const [], elapsed: Duration.zero, modelOpen: false);
    expect(plain.executedMode, SemanticExecutedMode.lexicalOnly, reason: 'ran as asked');
    expect(semanticFailureKindNamed('query_failed'), SemanticFailureKind.queryFailed);
    expect(semanticFailureKindNamed(null), isNull);
    expect(hybridRetrievalOf(semanticRetrievalModeOf(HybridRetrieval.semanticOnly)), HybridRetrieval.semanticOnly);
  });
}

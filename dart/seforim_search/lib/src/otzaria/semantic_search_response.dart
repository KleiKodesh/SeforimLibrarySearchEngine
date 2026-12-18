/// Otzaria's search envelope (`SemanticSearchResponse` and its parts, as
/// otzaria_search_engine 7.6.1 returns them), built from this engine's
/// [HybridPage]: a host written against Otzaria's backend reads the same
/// fields. Written from the field list, not copied.
library;

import 'dart:convert';
import 'dart:typed_data';

import '../semantic.dart';
import 'semantic_failure.dart';

enum SemanticRetrievalMode { hybrid, semanticOnly, lexicalOnly }

enum SemanticExecutedMode { disabled, hybrid, semanticOnly, lexicalOnly }

enum SemanticResultSource { lexical, semantic, both }

enum TextStatus { ok, stale, unavailable }

SemanticRetrievalMode semanticRetrievalModeOf(HybridRetrieval r) => switch (r) {
      HybridRetrieval.hybrid => SemanticRetrievalMode.hybrid,
      HybridRetrieval.semanticOnly => SemanticRetrievalMode.semanticOnly,
      HybridRetrieval.lexicalOnly => SemanticRetrievalMode.lexicalOnly,
    };

HybridRetrieval hybridRetrievalOf(SemanticRetrievalMode r) => switch (r) {
      SemanticRetrievalMode.hybrid => HybridRetrieval.hybrid,
      SemanticRetrievalMode.semanticOnly => HybridRetrieval.semanticOnly,
      SemanticRetrievalMode.lexicalOnly => HybridRetrieval.lexicalOnly,
    };

/// A line merged into a result under grouping (the engine's [FusedHit.merged]).
class MergedSibling {
  const MergedSibling(
      {required this.title,
      required this.reference,
      required this.id,
      required this.segment,
      required this.isPdf,
      required this.filePath});
  final String title, reference, filePath;
  final BigInt id, segment;
  final bool isPdf;
}

/// What the host shows for one hit: its book title, reference, the line's
/// display HTML and where it lives. The host reads these from its own
/// database (the engine keeps no doc store).
class SemanticResultDisplay {
  const SemanticResultDisplay(
      {this.title = '',
      this.reference = '',
      required this.snippetHtml,
      this.isHighlighted = false,
      this.isPdf = false,
      this.filePath = '',
      this.textStatus = TextStatus.ok,
      this.merged});
  final String title, reference, snippetHtml, filePath;

  /// The display of the hit's merged lines ([FusedHit.merged], in order);
  /// null: their ids alone, title and reference empty.
  final List<MergedSibling>? merged;
  final bool isHighlighted, isPdf;
  final TextStatus textStatus;

  static const unavailable = SemanticResultDisplay(snippetHtml: '', textStatus: TextStatus.unavailable);
}

/// Reads the display of [hits] (one per hit, in order).
typedef SemanticResultDisplays = List<SemanticResultDisplay> Function(List<FusedHit> hits);

/// The display of [hits] from row texts alone: the HTML-escaped line, cut at
/// [maxChars]; title and reference empty. A line [texts] does not return is
/// `unavailable`; a stale hit `stale`.
List<SemanticResultDisplay> semanticDisplaysFromTexts(
    List<FusedHit> hits, Map<int, Uint8List> Function(List<int> lineIds) texts,
    {int maxChars = 400}) {
  final got = hits.isEmpty ? const <int, Uint8List>{} : texts([for (final h in hits) h.lineId]);
  return [
    for (final h in hits)
      if (got[h.lineId] case final raw?)
        SemanticResultDisplay(
            snippetHtml: const HtmlEscape().convert(_cut(utf8.decode(raw, allowMalformed: true), maxChars)),
            textStatus: h.stale ? TextStatus.stale : TextStatus.ok)
      else
        SemanticResultDisplay.unavailable
  ];
}

String _cut(String s, int max) {
  final runes = s.runes;
  return runes.length <= max ? s : String.fromCharCodes(runes.take(max));
}

class SemanticSearchResult {
  const SemanticSearchResult(
      {required this.title,
      required this.reference,
      required this.snippetHtml,
      required this.isHighlighted,
      required this.id,
      required this.segment,
      required this.isPdf,
      required this.filePath,
      required this.mergedCount,
      required this.merged,
      this.lexicalScore,
      this.semanticScore,
      required this.fusedScore,
      required this.source,
      required this.needsHydration,
      required this.textStatus,
      required this.matchedWindow,
      required this.hit});
  final String title, reference, snippetHtml, filePath;
  final bool isHighlighted, isPdf, needsHydration;

  /// The line id. [segment] is the book id (this engine has no index segments).
  final BigInt id, segment;
  final int mergedCount;
  final List<MergedSibling> merged;
  final double? lexicalScore, semanticScore;
  final double fusedScore;
  final SemanticResultSource source;
  final TextStatus textStatus;
  final int matchedWindow;

  /// The engine's own hit (line, book, position, section).
  final FusedHit hit;
}

/// Where the time went. This engine reports only the whole search: [totalMs];
/// the stage fields are 0 / null.
class SemanticTimings {
  const SemanticTimings({required this.totalMs});
  final int expansions = 0;
  final double lexicalMs = 0, semanticMs = 0, fuseMs = 0, hydrateMs = 0, pageMs = 0;
  final double? embedMs = null, scanMs = null, resolveMs = null;
  final double totalMs;
}

class SemanticSearchResponse {
  const SemanticSearchResponse(
      {required this.results,
      required this.totalCount,
      required this.lexicalTotalCount,
      this.groupCount,
      required this.countsAreExact,
      required this.requestedMode,
      required this.executedMode,
      required this.semanticAvailable,
      this.fallbackReason,
      this.fallbackKind,
      required this.latencyMs,
      required this.candidateWindowTruncated,
      required this.truncated,
      this.hasMore = false,
      this.sessionRestarted = false,
      this.timings,
      this.lexicalCountSkipped = false,
      required this.page});
  final List<SemanticSearchResult> results;
  final int totalCount, lexicalTotalCount;
  final int? groupCount;
  final bool countsAreExact, semanticAvailable, candidateWindowTruncated, truncated, hasMore, sessionRestarted;
  final SemanticRetrievalMode requestedMode;
  final SemanticExecutedMode executedMode;
  final String? fallbackReason;

  /// Otzaria's `SemanticErrorKind`, as the same-named [SemanticFailureKind].
  final SemanticFailureKind? fallbackKind;
  final BigInt latencyMs;
  final SemanticTimings? timings;
  final bool lexicalCountSkipped;

  /// The engine's page this envelope was built from.
  final HybridPage page;

  /// The envelope of [page]; [displays] gives each hit's display.
  factory SemanticSearchResponse.fromPage(HybridPage page,
      {required List<SemanticResultDisplay> displays,
      required Duration elapsed,
      bool sessionRestarted = false,
      bool modelOpen = true}) {
    final m = page.meta;
    final results = <SemanticSearchResult>[
      for (var i = 0; i < page.hits.length; i++)
        _result(page.hits[i], i < displays.length ? displays[i] : SemanticResultDisplay.unavailable)
    ];
    final ms = elapsed.inMicroseconds / 1000;
    return SemanticSearchResponse(
        results: results,
        totalCount: m.totalCount,
        lexicalTotalCount: m.lexicalTotal,
        countsAreExact: m.countsAreExact,
        requestedMode: semanticRetrievalModeOf(m.requestedMode),
        executedMode: !modelOpen &&
                m.requestedMode != HybridRetrieval.lexicalOnly &&
                m.executedMode == HybridRetrieval.lexicalOnly
            ? SemanticExecutedMode.disabled
            : switch (m.executedMode) {
                HybridRetrieval.hybrid => SemanticExecutedMode.hybrid,
                HybridRetrieval.semanticOnly => SemanticExecutedMode.semanticOnly,
                HybridRetrieval.lexicalOnly => SemanticExecutedMode.lexicalOnly,
              },
        semanticAvailable: m.semanticAvailable,
        fallbackReason: m.fallbackReason,
        fallbackKind: semanticFailureKindNamed(m.fallbackKind),
        latencyMs: BigInt.from(elapsed.inMilliseconds),
        candidateWindowTruncated: m.candidateWindowTruncated,
        truncated: m.lexicalTruncated,
        hasMore: page.more,
        sessionRestarted: sessionRestarted,
        timings: SemanticTimings(totalMs: ms),
        lexicalCountSkipped: m.lexicalCountSkipped,
        page: page);
  }

  static SemanticSearchResult _result(FusedHit h, SemanticResultDisplay d) => SemanticSearchResult(
      title: d.title,
      reference: d.reference,
      snippetHtml: d.snippetHtml,
      isHighlighted: d.isHighlighted,
      id: BigInt.from(h.lineId),
      segment: BigInt.from(h.bookId),
      isPdf: d.isPdf,
      filePath: d.filePath,
      mergedCount: h.mergedCount,
      merged: d.merged ??
          [
            for (final (line, book) in h.merged)
              MergedSibling(
                  title: '', reference: '', id: BigInt.from(line), segment: BigInt.from(book), isPdf: false, filePath: '')
          ],
      lexicalScore: h.lexical,
      semanticScore: h.semantic,
      fusedScore: h.fused,
      source: SemanticResultSource.values.firstWhere((s) => s.name == h.source,
          orElse: () => SemanticResultSource.both),
      needsHydration: false,
      textStatus: d.textStatus,
      matchedWindow: otzariaMatchedWindow(h.matchedWindow),
      hit: h);
}

/// The [SemanticFailureKind] of the engine's fallback kind (`not_configured`,
/// `query_failed`), null for none.
SemanticFailureKind? semanticFailureKindNamed(String? name) => name == null || name.isEmpty || name == 'none'
    ? null
    : SemanticFailureKind.fromEngineName(name.replaceAllMapped(RegExp(r'_([a-z])'), (m) => m[1]!.toUpperCase()));

/// Otzaria's `matched_window` of the engine's: 255 for a line found through a
/// neighbour's vector (engine bit 31), else the window (at most 254).
int otzariaMatchedWindow(int engine) => engine & 0x80000000 != 0 ? 255 : (engine > 254 ? 254 : engine);

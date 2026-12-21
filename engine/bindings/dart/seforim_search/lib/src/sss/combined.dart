// Combined search (se_sss_combined_*): one query through the full-text engine and
// SeforimSemanticSearch, one list ranked by both. Part of sss.dart.

part of 'sss.dart';

/// How a combined search fuses its two sides.
enum CombinedFusionMode {
  /// Weighted reciprocal-rank fusion: weight / (rrfK + rank) per side.
  rrf,

  /// Weighted sum of each side's score, min-max normalised over its own candidates.
  blend,
}

/// The fusion options of a combined search (defaults: RRF, k 60, weights 1).
class CombinedFusion {
  const CombinedFusion({
    this.mode = CombinedFusionMode.rrf,
    this.rrfK = 60,
    this.fullTextWeight = 1,
    this.semanticWeight = 1,
  });
  final CombinedFusionMode mode;
  final double rrfK, fullTextWeight, semanticWeight;

  Map<String, Object?> toJson() => {
        'mode': mode.name,
        'rrf_k': rrfK,
        'fulltext_weight': fullTextWeight,
        'semantic_weight': semanticWeight,
      };
}

/// One line of a combined search, with what each side said about it.
class CombinedHit {
  CombinedHit.fromJson(Map<String, Object?> j)
      : bookId = (j['book_id'] as num).toInt(),
        lineIndex = (j['line_index'] as num?)?.toInt(),
        lineId = (j['line_id'] as num?)?.toInt(),
        position = (j['position'] as num?)?.toInt(),
        foundByFullText = j['found_by'] != 'semantic',
        foundBySemantic = j['found_by'] != 'fulltext',
        score = (j['score'] as num).toDouble(),
        fullTextRank = (j['fulltext_rank'] as num?)?.toInt(),
        fullTextScore = (j['fulltext_score'] as num?)?.toDouble(),
        semanticRank = (j['semantic_rank'] as num?)?.toInt(),
        semanticScore = (j['semantic_score'] as num?)?.toDouble(),
        semanticWindow = (j['semantic_window'] as num?)?.toInt();
  final int bookId;

  /// The line's index in its book; null for a full-text line the host did not map.
  final int? lineIndex;

  /// The full-text side's line id; null when only the semantic side found the line.
  final int? lineId, position;
  final bool foundByFullText, foundBySemantic;

  /// The fused score the list is ordered by.
  final double score;
  final int? fullTextRank, semanticRank, semanticWindow;

  /// [fullTextScore] is null when the full-text side ran without relevance scores.
  final double? fullTextScore, semanticScore;
}

/// A page of a combined search and how the search ran.
class CombinedPage {
  CombinedPage.fromJson(Map<String, Object?> j)
      : hits = [for (final h in j['hits'] as List) CombinedHit.fromJson(_map(h))],
        total = (j['total'] as num).toInt(),
        fullTextTotal = (j['fulltext_total'] as num).toInt(),
        fullTextCandidates = (j['fulltext_candidates'] as num).toInt(),
        semanticCandidates = (j['semantic_candidates'] as num).toInt(),
        fullTextRelevance = j['fulltext_relevance'] as bool,
        semanticAvailable = j['semantic_available'] as bool,
        fallbackReason = j['fallback_reason'] as String?,
        generation = (j['generation'] as num).toInt(),
        unmappedLines = (j['unmapped_lines'] as num).toInt();
  final List<CombinedHit> hits;

  /// [total]: lines in the fused list; [fullTextTotal]: every full-text hit.
  final int total, fullTextTotal, fullTextCandidates, semanticCandidates, generation, unmappedLines;

  /// False when the full-text side could not rank by relevance (catalog order, no scores).
  final bool fullTextRelevance, semanticAvailable;
  final String? fallbackReason;
}

/// One query through the full-text engine and SeforimSemanticSearch, one list ranked by both.
/// After [CombinedSearch.run], map the full-text lines the host's database knows ([needLines],
/// then [addLines] with each line's index in its book), then read pages. [dispose] when done.
final class CombinedSearch {
  CombinedSearch._(this._p);
  _P _p;
  _Sss get _s => _Sss.instance;

  _P get _h {
    if (_p == nullptr) throw StateError('CombinedSearch is disposed');
    return _p;
  }

  /// Runs both searches. [fullText] is the full-text search (ranked by relevance whatever its
  /// order); [query] the semantic side's text; [books] filters both (or set
  /// [SearchOptions.books]; both set: equal). [fullTextCancel] / [cancel] stop each side.
  static CombinedSearch run(
    SeforimIndex index,
    SearchOptions fullText,
    SemanticEngine engine,
    String query, {
    List<int>? books,
    int fullTextPool = 200,
    int semanticPool = 200,
    CombinedFusion fusion = const CombinedFusion(),
    SearchCancelToken? fullTextCancel,
    SemanticCancelToken? cancel,
  }) {
    final s = _Sss.instance;
    final request = {
      'query': query,
      if (books != null) 'books': books,
      'fulltext_pool': fullTextPool,
      'semantic_pool': semanticPool,
      'fusion': fusion.toJson(),
    };
    final engineHandle = engine._p;
    if (engineHandle == nullptr) throw StateError('SemanticEngine is closed');
    final p = s.withJson(
        fullText.toJson(),
        (f, fl) => s.withJson(
            request,
            (r, rl) => s.combinedSearch(
                index.handle, f, fl, engineHandle, r, rl, fullTextCancel?.handle ?? nullptr, _tok(cancel))));
    if (p == nullptr) throw s.error();
    return CombinedSearch._(p);
  }

  /// The full-text candidates' line ids not mapped yet, best first.
  List<int> needLines() => [for (final id in _s.take(_s.combinedNeedLines(_h)) as List) (id as num).toInt()];

  /// Each full-text line's index in its book, from the host's database.
  void addLines(Iterable<(int lineId, int lineIndex)> lines) {
    final r = _s.withJson({
      'lines': [for (final (id, index) in lines) [id, index]]
    }, (p, l) => _s.combinedAddLines(_h, p, l));
    if (r != 0) throw _s.error();
  }

  /// Hits [offset, offset + count) of the fused list.
  CombinedPage page(int offset, int count) =>
      CombinedPage.fromJson(_map(_s.take(_s.combinedPage(_h, offset < 0 ? 0 : offset, count < 0 ? 0 : count))));

  void dispose() {
    if (_p == nullptr) return;
    _s.combinedFree(_p);
    _p = nullptr;
  }
}

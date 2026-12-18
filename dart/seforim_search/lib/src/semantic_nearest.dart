import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'native.dart';
import 'semantic.dart';
import 'semantic_artifact.dart';

/// Otzaria's `SemanticPool`.
enum SemanticPool {
  /// One list: every line any point found, once, at its best score over the points.
  best('best'),

  /// One list per point, in the order the points were given.
  perPoint('per_point');

  const SemanticPool(this.json);
  final String json;
}

/// Lines never returned (Otzaria's `SemanticLineSpan`, by the host's line
/// ids): the lines of [bookId] whose id is [fromLine] to [toLine] inclusive.
final class SemanticLineSpan {
  const SemanticLineSpan(this.bookId, this.fromLine, this.toLine);
  final int bookId, fromLine, toLine;

  Map<String, Object?> toJson() => {'book_id': bookId, 'from_line': fromLine, 'to_line': toLine};
}

/// A point a nearest search starts from (Otzaria's `SemanticPoint`): a text
/// (embedded as a query, or as a stored passage with [asPassage]) or a vector
/// of the set's width (scaled to unit length).
final class SemanticPoint {
  const SemanticPoint.text(String this.text, {this.asPassage = false}) : vector = null;
  const SemanticPoint.vector(Float32List this.vector)
      : text = null,
        asPassage = false;
  final String? text;
  final bool asPassage;
  final Float32List? vector;
}

/// What a nearest search looks for besides its points (Otzaria's
/// `SemanticNearestInput`; [books] = its `facets` / `bookPaths` resolved by
/// the host to book ids).
final class SemanticNearestOptions {
  const SemanticNearestOptions(
      {this.topK = 10,
      this.books,
      this.exclude = const [],
      this.minScore,
      this.pool = SemanticPool.best,
      this.maxCandidates = 1000,
      this.rescore = false,
      this.threads = 0,
      this.windowPenalty = 0.04,
      this.aliasPenalty = 0.04,
      this.otzariaCompat = false});

  /// Vectors each point's scan keeps, 1 to 2000.
  final int topK;

  /// Only these books; null = all (an empty list is refused).
  final List<int>? books;
  final List<SemanticLineSpan> exclude;

  /// Lines scoring under it are dropped.
  final double? minScore;
  final SemanticPool pool;

  /// [SemanticPool.best] only: the most vectors pooled, 1 to 5000.
  final int maxCandidates;

  /// [SemanticPool.best] only: every line scored against every point.
  final bool rescore;
  final int threads;
  final double windowPenalty, aliasPenalty;
  final bool otzariaCompat;

  Map<String, Object?> toJson() => {
        'top_k': topK,
        'books': books,
        'exclude': [for (final e in exclude) e.toJson()],
        'min_score': minScore,
        'pool': pool.json,
        'max_candidates': maxCandidates,
        'rescore': rescore,
        'threads': threads,
        'window_penalty': windowPenalty,
        'alias_penalty': aliasPenalty,
        'otzaria_compat': otzariaCompat,
      };
}

/// One line a nearest search found (Otzaria's `SemanticNearestHit`; title,
/// reference and ordinal come from the host's catalog).
final class SemanticNearestHit {
  const SemanticNearestHit(
      this.lineId, this.bookId, this.score, this.point, this.matchedWindow, this.pointScores, this.stale);
  final int lineId, bookId;

  /// The similarity to the point that found the line best, minus its window / alias penalty.
  final double score;

  /// That point's index.
  final int point;

  /// The occurrence's window (0 first, n the n-th, bit 31 an alias).
  final int matchedWindow;

  /// With rescore: the line's score for each point (null where the set no
  /// longer holds its vector); empty otherwise.
  final List<double?> pointScores;
  final bool stale;

  factory SemanticNearestHit.fromJson(Map<String, dynamic> j) => SemanticNearestHit(
      j['line_id'] as int,
      j['book_id'] as int,
      (j['score'] as num).toDouble(),
      j['point'] as int,
      j['matched_window'] as int,
      [for (final s in (j['point_scores'] as List?) ?? const []) (s as num?)?.toDouble()],
      j['stale'] as bool? ?? false);
}

/// What a nearest search found (Otzaria's `SemanticNearestResponse`).
final class SemanticNearestResponse {
  const SemanticNearestResponse(this.hits, this.perPoint, this.generation, this.unresolved, this.truncated);

  /// [SemanticPool.best]: every line, best first.
  final List<SemanticNearestHit> hits;

  /// [SemanticPool.perPoint]: one list per point.
  final List<List<SemanticNearestHit>> perPoint;
  final int generation;

  /// Vectors found that no live line of the admitted books holds.
  final int unresolved;

  /// The best pool held more than maxCandidates vectors and kept the best.
  final bool truncated;
}

/// Otzaria's votes (Rocchio, `moved_query`): [query] plus 1.0 times the mean
/// of [relevant], minus 0.3 times the mean of [irrelevant] (the voted lines'
/// passage embeddings), each at unit length, the sum at unit length. Null with
/// no votes, or when the sum vanishes.
Float32List? movedQuery(Float32List query, List<Float32List> relevant, List<Float32List> irrelevant) {
  final n = SeforimNative.instance;
  final dims = query.length;
  return using((al) {
    Pointer<Float> pack(List<Float32List> vs) {
      final p = al<Float>(vs.isEmpty ? 1 : vs.length * dims);
      final t = p.asTypedList(vs.length * dims);
      for (final (i, v) in vs.indexed) {
        if (v.length != dims) throw ArgumentError('a vote vector of ${v.length} dims, the query has $dims');
        t.setAll(i * dims, v);
      }
      return p;
    }

    final q = al<Float>(dims == 0 ? 1 : dims);
    q.asTypedList(dims).setAll(0, query);
    final out = al<Float>(dims == 0 ? 1 : dims);
    final rc = n.semanticMovedQuery(q, dims, pack(relevant), relevant.length, pack(irrelevant), irrelevant.length, out);
    if (rc < 0) throw n.error();
    return rc == 0 ? null : Float32List.fromList(out.asTypedList(dims));
  });
}

extension SemanticNearestIndex on SeforimIndex {
  /// Otzaria's `semanticNearest` over the open vector set, from [points]
  /// (vectors of the set's width). [rows] reads the host rows a window check
  /// needs (without it such a search throws).
  SemanticNearestResponse semanticNearestVectors(List<Float32List> points,
      [SemanticNearestOptions options = const SemanticNearestOptions(),
      SearchCancelToken? cancel,
      List<SemanticRow> Function(List<int> lineIds)? rows]) {
    final n = SeforimNative.instance;
    final dims = points.isEmpty ? 0 : points.first.length;
    while (true) {
      final text = using((al) {
        final p = al<Float>(points.isEmpty || dims == 0 ? 1 : points.length * dims);
        final t = p.asTypedList(points.length * dims);
        for (final (i, v) in points.indexed) {
          if (v.length != dims) throw ArgumentError('point $i: ${v.length} dims, point 0 has $dims');
          t.setAll(i * dims, v);
        }
        final (j, jl) = utf8Native(jsonEncode(options.toJson()), al);
        return n.takeString(n.semanticNearest(handle, p, points.length, dims, j, jl, cancel?.handle ?? nullptr));
      });
      final j = jsonDecode(text) as Map<String, dynamic>;
      final need = (j['need_rows'] as List?) ?? const [];
      if (need.isNotEmpty) {
        if (rows == null) throw StateError('the nearest search needs host rows: pass rows');
        addSemanticRows(rows([for (final e in need) e as int]));
        continue;
      }
      List<SemanticNearestHit> hits(List l) => [for (final h in l) SemanticNearestHit.fromJson(h as Map<String, dynamic>)];
      return SemanticNearestResponse(hits(j['hits'] as List), [for (final l in j['per_point'] as List) hits(l as List)],
          j['generation'] as int, j['unresolved'] as int, j['truncated'] as bool);
    }
  }
}

extension SemanticArtifactSearch on SemanticArtifact {
  /// Otzaria's `semanticNearest(input)`: text points embedded by the
  /// artifact's model (as a query, or as a passage with
  /// [SemanticPoint.asPassage]), vector points as given; then
  /// [SemanticNearestIndex.semanticNearestVectors].
  SemanticNearestResponse semanticNearest(List<SemanticPoint> points,
      [SemanticNearestOptions options = const SemanticNearestOptions(),
      SearchCancelToken? cancel,
      List<SemanticRow> Function(List<int> lineIds)? rows]) {
    final vectors = List<Float32List?>.filled(points.length, null);
    for (final asPassage in [false, true]) {
      final at = [
        for (final (i, p) in points.indexed)
          if (p.text != null && p.asPassage == asPassage) i
      ];
      if (at.isEmpty) continue;
      final embedded = model.embedBatch([for (final i in at) points[i].text!], asPassage: asPassage);
      for (final (k, i) in at.indexed) {
        vectors[i] = embedded[k];
      }
    }
    for (final (i, p) in points.indexed) {
      if ((p.text == null) == (p.vector == null)) {
        throw ArgumentError('point $i: a point is a text or a vector, exactly one of them');
      }
      vectors[i] ??= p.vector;
    }
    return index.semanticNearestVectors([for (final v in vectors) v!], options, cancel, rows);
  }

  /// The query vector Otzaria searches with under [votes] (its
  /// `voted_query_vector`): [query] embedded as a query, moved toward the
  /// texts voted relevant and away from those voted irrelevant (each voted
  /// line's plain text, embedded as a passage). No vote with text: the
  /// query's own vector.
  Float32List votedQuery(String query, List<SemanticVoteText> votes) {
    final q = model.embed(query);
    final voted = [for (final v in votes) if (v.text.trim().isNotEmpty) v];
    if (voted.isEmpty) return q;
    final vectors = model.embedBatch([for (final v in voted) v.text], asPassage: true);
    final relevant = [for (final (i, v) in voted.indexed) if (v.relevant) vectors[i]];
    final irrelevant = [for (final (i, v) in voted.indexed) if (!v.relevant) vectors[i]];
    return movedQuery(q, relevant, irrelevant) ?? q;
  }
}

/// A user's mark on a line (Otzaria's `SemanticVote`), with the line's plain
/// text, which the host reads from its library.
final class SemanticVoteText {
  const SemanticVoteText(this.lineId, this.text, {required this.relevant});
  final int lineId;
  final String text;
  final bool relevant;
}

/// Otzaria's paging by `paginationSessionId` (`searchSemanticWithLexicalCount`
/// with an id, `endSemanticSession(id)`): one hybrid session per id, reused by
/// every page of that list while its query, options and vector stay the same;
/// a changed query vector (votes) re-ranks what was not shown yet
/// ([HybridSession.setVector]); other changes start the list afresh.
final class SemanticSessions {
  SemanticSessions(this._index);
  final SeforimIndex _index;
  final _sessions = <String, (String, HybridSession, Float32List)>{};

  /// The page [offset] .. [offset] + [limit] of the list [sessionId] for
  /// [query] with [vector] (the query's embedding, moved by its votes).
  HybridPage page(String sessionId, String query, Float32List vector, HybridOptions options, int offset, int limit,
      {Map<int, Uint8List> Function(List<int> lineIds)? texts,
      List<SemanticRow> Function(List<int> lineIds)? rows,
      SearchCancelToken? cancel}) {
    final key = '$query\u0000${jsonEncode(options.toJson())}';
    var held = _sessions[sessionId];
    if (held != null && held.$1 != key) {
      held.$2.close();
      held = null;
    }
    if (held == null) {
      held = (key, _index.hybridSession(query, vector, options), Float32List.fromList(vector));
      _sessions[sessionId] = held;
    } else if (!_same(held.$3, vector)) {
      held.$2.setVector(vector);
      held = (key, held.$2, Float32List.fromList(vector));
      _sessions[sessionId] = held;
    }
    return held.$2.page(offset, limit, texts: texts, rows: rows, cancel: cancel);
  }

  /// Otzaria's `endSemanticSession`: lets go of the list's session; its next
  /// page starts afresh.
  void end(String sessionId) => _sessions.remove(sessionId)?.$2.close();

  /// Ends every list.
  void close() {
    for (final s in _sessions.values) {
      s.$2.close();
    }
    _sessions.clear();
  }

  static bool _same(Float32List a, Float32List b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i] != b[i]) return false;
    }
    return true;
  }
}

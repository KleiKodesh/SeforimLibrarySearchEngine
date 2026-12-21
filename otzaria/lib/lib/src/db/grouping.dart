/// Otzaria's result grouping (`ResultGrouping`, otzaria_search_engine v5.0.0,
/// `api/search_engine.rs`), done by the host over the engine's hits.
///
/// - sameSection: hits under the same heading (`tocEntryId`) form one card
///   with a count. A hit without a section (0) is its own group.
///   (Otzaria's identicalText grouping keyed on the old semantic code's line
///   hashes; it went with that code, branch `old-semantic`.)
///
/// As in Otzaria, groups are ordered by their best member (hit
/// order here), a page counts groups, and a card lists at most [mergedSiblingsCap]
/// siblings besides its representative.
enum Grouping { sameSection }

/// Otzaria `MERGED_SIBLINGS_CAP`.
const mergedSiblingsCap = 10;

/// Otzaria's group key: (kind, value). Section: (0, toc or the line id when
/// there is none, made unique with kind 2).
(int, int) groupKey(Grouping g, {required int tocEntryId, required int lineId}) {
  switch (g) {
    case Grouping.sameSection:
      return tocEntryId != 0 ? (0, tocEntryId) : (2, lineId);
  }
}

/// One card: the hits of a group, in hit order.
class HitGroup<T> {
  HitGroup(this.key);
  final (int, int) key;
  final List<T> members = [];
}

/// Groups `items` (already in hit order) by `keyOf`, keeping first-seen
/// order: a group's first member is its best one, so groups come out sorted
/// by their representative, as Otzaria's `finalize_grouped`.
List<HitGroup<T>> groupInOrder<T>(Iterable<T> items, (int, int) Function(T) keyOf) {
  final byKey = <(int, int), HitGroup<T>>{};
  final order = <HitGroup<T>>[];
  for (final item in items) {
    final k = keyOf(item);
    final g = byKey.putIfAbsent(k, () {
      final n = HitGroup<T>(k);
      order.add(n);
      return n;
    });
    g.members.add(item);
  }
  return order;
}

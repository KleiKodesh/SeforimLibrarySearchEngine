# Open items

[Back to README](../README.md)

- Semantic search (issue #18): the full-library latency and text check run on
  CI (`vectors.yml`); the embedder's vectors are checked only by retrieval
  (Otzaria's golden vectors are for another graph).
- Quoted phrases: a whole-query phrase may cross a line in our engine but
  not in FtsLib (no cross-line there), and the C# demo locates the
  line alone, so it keeps FtsLib's per-line hits. The negative query reads
  quotes as plain words. Parity sets hold no quoted query yet.
- Otzaria gaps found by the Dart demo (see `dart/README.md`):
  - ראשי תיבות and תרגום ארמי are done host-side in the Dart demo
    (Otzaria's dictionary assets → phrase / word alternatives).
  - Grouping (sameSection cards, identicalText merging) is done host-side
    in the Dart demo, with sections read from SQLite (`line_toc`) by the
    hits' line ids; identicalText keys on the index's `line_hash` (no text
    read). The sameSection scope and its exclusion are the
    engine's (Otzaria's heading sections: keys from the host rule, stored in the index).
  - Category (facet) counts, Otzaria's search navigation tree, a one-snapshot
    result page (counts + category counts + one page grouped by book then
    section) and the count status label (exact / partial / truncated) are
    host-side in the Dart demo (`lib/facets.dart`, issue #11): the engine's
    per-book counts summed up seforim.db's category tree; no engine change.
- Full-DB rerun pending for index format `tantivy16` / FtsLib `fts12`
  (unterminated `<`, cross-line content edges, fuzzy swap = one edit; doc
  order = catalog order; transparent vocalized `<sup>`; base text = `isBaseBook` flag only, issue #6; footnotes as notes books with 64-bit ids, issue #13): the unit tests pass; the rebuilds, parity sets,
  the Otzaria hit-count comparison and the first-page profile have not been
  rerun.
- First-page latency (profiled, see FTS-SPECS-AND-COMPARISONS.md "First-page
  latency"): ours 350-420 ms vs Otzaria 55-110 ms for a common word. Causes:
  the C# host opened the SQLite corpus per search and paid cold first-use
  costs; the engine collects and sorted ALL hits before the first page.
  Built (`tantivy11`, full-DB numbers pending): the hosts keep seforim.db
  open, and hits arrive sorted (see "Doc order = catalog order"). Built
  (issue #21): the search streams on an index with positions, the first
  batch in 7-28 ms engine time on the full library (every hit still kept).
- Vocalized matching (nikud / te'amim) needs an index built with
  `keep_marks`; matching marks on a plain index is not built.
- Choosing span query vs post-filter for very broad expansions (needs a
  benchmark).

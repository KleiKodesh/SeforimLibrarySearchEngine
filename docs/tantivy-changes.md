# Changes made to tantivy, and why

[Back to README](../README.md)

Our tantivy copy is upstream 0.27.0 (commit `67889269`) plus the changes below,
all in `src/query/` and `src/termdict/`. Every change is opt-in: a query that
doesn't use it runs upstream's exact code path, at no cost.

The changes are kept **ready for an upstream pull request**, and what we run
is that same code: nothing Hebrew or FtsLib-specific lives in tantivy (the
quote rule is passed in by hebrew-fts), both term dictionaries (FST and
quickwit's SSTable) are supported, upstream's tests are untouched, rustfmt
is clean, and CHANGELOG.md has the entry.

1. **MatchedTermsSink: return the matched words with the search.**
   (`query/automaton_weight.rs`, plus `fuzzy_query.rs` and `regex_query.rs`
   to attach a sink)
   - *What:* a sink attached to a fuzzy/regex/any-automaton query collects
     every dictionary word the walk matched, during the search.
   - *Why:* tantivy walks the FST to expand the query and already has each
     matched word, but upstream discards them (`without_keys`). The snippet
     and highlight stage needs exactly those words (FtsLib's
     PreparedQueryGroups). Keeping them costs one copy per matched word,
     outside the per-document loop, and avoids a second query or re-walk to
     learn them.
   - The sink also says when a capped expansion left terms out
     (`is_truncated`; `mark_truncated` for callers that cap an expansion
     themselves), at no cost unless a cap is hit.

2. **Shortest-first term dictionary walk.**
   (`termdict/fst_termdict/shortest_first.rs`, `termdict/mod.rs`)
   - *What:* a breadth-first walk of the FST by word length in characters.
     All matches of length L come before any of length L+1, and the caller
     stops pulling levels when it has enough. The caller may name
     characters that count as zero width (`ZeroWidthChars`: ASCII bytes
     plus ranges of multi-byte characters); hebrew-fts passes the
     intra-word quote, and the marks on an index that keeps them, so רש"י is as short as רשי, as in FtsLib whose
     terms carried no quotes. With quickwit's SSTable dictionary (no FST to
     walk) the same API streams the whole expansion once and groups it by
     length: same result, full-walk cost.
   - *Why:* upstream walks matches in alphabetical order. To keep the best
     N, it would have to walk the whole expansion and then cut. This walk
     makes the cap work inside the walk: the bare word first, then the
     shortest affixes, and the long tail of a broad pattern is never
     visited.

3. **Expansion cap instead of errors.**
   (`query/automaton_weight.rs`: `set_max_expansions`,
   `set_expansion_rank`, `set_zero_width_chars`; `fuzzy_query.rs`,
   `regex_query.rs`, `phrase_query/regex_phrase_weight.rs`)
   - *What:* an automaton query can be capped at N words (we use FtsLib's
     2000). Unranked queries use the shortest-first walk, with ties going to
     the more frequent word. Fuzzy is ranked by edit distance first.
   - *Relevance per walk kind (appendix G, tests `cap_relevance_tests.rs`):*
     wildcard and regex by word: fewest letters, then doc count; fuzzy: fewest
     edits, then fewest letters, then doc count; ktiv: the typed spelling,
     then fewest ktiv changes (letters added / dropped), then shortest, then
     doc count; grammatical / open-letter affixes: the bare word, then fewest
     added letters, then doc count; nikud / quotes ignored: the typed form's
     slot first (pinned), then the kind's order. The FM sidecar cuts with the
     same rank (FM == walk at the cut). A wildcard core under 2 letters runs
     the walk (FM measured 3x slower there; same terms).
   - *FtsLib deviation (named):* FtsLib caps shortest first, then doc count,
     for every kind. A ktiv word whose expansion overflows the cap now keeps
     fewer-change forms before shorter many-change forms (only with affix
     options widening a ktiv walk past the cap; plain ktiv never reaches 2000).
   - *Why:* upstream either expands without limit or fails the whole query
     ("exceeded max expansions"). FtsLib caps broad patterns and still
     returns results, and so must we.

4. **One cap across segments, pinned terms.** (`query/automaton_weight.rs`:
   `set_cap_across_segments`, `set_pinned_terms`)
   - *What:* with `set_cap_across_segments(searcher.segment_readers())`
     the segments' shortest-first walks run together (shortest level of any
     segment first, a term's doc count summed over segments) and are cut at
     N once; the first scorer computes it, every segment uses it. Pinned
     terms (the exact word typed and its quote-free twin) always keep a slot
     when the automaton matches them, taken from the worst kept slot.
   - *Why:* the result must not depend on how the index is split (an
     update adds segments); FtsLib had one term index. On one segment it is
     the per-segment walk and costs nothing. The typed word must never be
     cut by its own expansion (issue #5).

5. **SpanQuery: per-pair word distance over any walk.**
   (`query/span_query.rs`, new)
   - *What:* "word A, then within N words word B, then within M words word
     C". Each gap has its own limit, gaps count words between, order is
     optional, and one word never fills two slots. Each slot can be any term
     source: an exact word, fuzzy, regex, or any of our Hebrew walks.
   - *Why:* upstream's PhraseQuery has one shared slop budget and plain
     terms only (RegexPhraseQuery: regex only). Otzaria's custom per-pair
     spacing over expanded words needs both.
   - *Window mode* (`set_window(Some(max_span))`): every slot at its own
     position, in any order, all inside one window of `max_span` positions
     (Otzaria's any-order proximity). One sweep over the slots' merged
     positions; a bipartite slot/position matching runs only when one
     position can fill several slots (a repeated word, overlapping walks).
   - The ordered check is a linear forward sweep per slot (every position
     where a valid chain can end), no backtracking.

6. **Indexing in the OS background mode, live memory budget** (issue #19;
   `indexer/thread_priority.rs`, `indexer/index_writer.rs`,
   `indexer/segment_updater.rs`). `IndexWriterOptions::low_priority_threads`
   puts the indexing workers and the policy's merges in the OS background
   mode, set on each thread itself: Windows `THREAD_MODE_BACKGROUND_BEGIN`
   (CPU + I/O + memory priority, fallback `THREAD_PRIORITY_LOWEST`;
   [doc](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-setthreadpriority)),
   Linux `SCHED_IDLE` (`SCHED_BATCH` without `RLIMIT_NICE` headroom) + `IOPRIO_CLASS_IDLE`
   ([sched](https://man7.org/linux/man-pages/man7/sched.7.html),
   [ioprio_set](https://man7.org/linux/man-pages/man2/ioprio_set.2.html)),
   Android nice 10 = `THREAD_PRIORITY_BACKGROUND`
   ([doc](https://developer.android.com/reference/android/os/Process#THREAD_PRIORITY_BACKGROUND))
   + idle I/O, Apple `QOS_CLASS_BACKGROUND`
   ([doc](https://developer.apple.com/library/archive/documentation/Performance/Conceptual/EnergyGuide-iOS/PrioritizeWorkWithQoS.html)).
   Nesting-safe per thread (depth counter, as FtsLib's
   `BackgroundPriorityScope`), with `NormalPrioritySection` to leave it
   around sections foreground work waits for: a worker's commit-driven
   flush and an explicit `IndexWriter::merge` run at normal priority by
   themselves. `IndexWriter::memory_budget()` is a live handle each worker
   reads once per batch: lowering it flushes the segments above it (the
   buffer is released, as Elasticsearch's IndexingMemoryController forcing a
   flush). Public, for any thread of the application.
7. **Reordering merge** (`indexer/reorder.rs`, `merger.rs`, the postings / store /
   fast-field merge plugins; issue #29 follow-up).
   - *What:* `IndexWriter::merge_reordered(segment_ids, plan, control)` merges segments
     into one segment whose docs are in the order a caller's plan gives (any permutation
     of the alive docs), and can replace the values of `u64` fast fields on the way (the
     sort field renumbered, so an index with `sort_by_field` stays sorted; a plan against
     the sort field is refused). `ReorderControl` cancels it (the merge then fails and
     the index keeps its segments) and reports progress (plan, postings terms, store, fast
     fields). Background priority when the writer has `low_priority_threads`.
   - *Why:* a catalog order change (books moving in the tree) re-sorts the whole index
     without re-indexing: one merge instead of a full build (see "Re-sort into a new
     catalog order" below).
   - *How:* a new mapping type, `Reordered`: upstream's sorted merge assumes the new ids
     of one segment increase with its old ones (a k-way merge of postings, a sequential
     store read). For `Reordered` the postings of each term are buffered (docs with their
     positions), sorted by new doc id and written; a term with more than 256K docs goes
     in windows of new doc ids (its postings read once per window), so the buffers stay
     small (about 256K docs per window for a term spread over the index); the store reads each doc by address; the fast fields go through the normal
     columnar merge, and a replaced field's values are a function of the doc's old
     address (`FastFieldValueFn`), computed while the column is written (columnar
     `merge_columnar_replacing`), never held at once. So a reordering merge needs no more
     memory than a plain merge. Other merges are unchanged.

Also small: `get_match_term_infos` honours the cap and the sink, and
`RegexPhraseWeight` is reachable crate-internally so SpanQuery can reuse its
positioned union. `PhraseScorer` is public (its constructor already was), so
the relevance order scores a phrase with tantivy's own BM25 over a union of
the matched terms per position. `FuzzyTermQuery`'s Debug text is unchanged (the new fields
are not printed), so upstream's query-parser tests stay as they are.
`MmapDirectory`'s atomic write (`meta.json` on commit) replaces the file with
`std::fs::rename` (POSIX semantics on Windows, so a reader holding it open with
delete sharing does not block), and on Windows retries access-denied / sharing
errors for about 500 ms before a clear error; a failed commit keeps the pending
changes, so the host can retry it (issue #7 A12, as Otzaria's index directory).

**`Searcher::union`** (issue #44): one searcher over the segments of several
searchers whose schemas start with the first one's fields (a part may add
fields after them). The user index searches together with the library this
way: every query, collector and statistic sees one index with more segments.

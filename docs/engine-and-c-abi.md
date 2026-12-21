# seforim-engine and the C ABI (engine-ffi)

[Back to README](../README.md)

- **One word model** (no option): FtsLib's = Otzaria's (see the
  tokenizer). A one-letter word or digit run is a query slot of its own,
  matched at its position (`a x b` checks `x`), and every word counts in
  distances, on both index flavours.
- **Book updates are atomic by host policy** (issue #32): one book update = delete
  its lines + add its new lines + ONE commit. Never commit, `merge_all` or
  `se_writer_merge_and_close` (C# `MergeAndClose` / Dart `mergeAndClose`) in between. A crash before
  that commit leaves the old book whole (a tantivy commit is atomic). Use the commit
  payload as the host's pending/done record (e.g. the last finished book) to resume.
  The book's delete is one call, `LineWriter::delete_book` (issue #29, below). Tested in
  `seforim-engine/tests/book_update_atomicity.rs`.
- **Per-book updates and the background merge** (issue #29, Otzaria's rule). Engine:
  `LineWriter::delete_book(book_id)` deletes every line of a book (a delete query on the
  `book_id` fast field, no new index field; C ABI `se_writer_delete_book`, C#
  `SeforimIndexWriter.DeleteBook`, Dart `IndexWriter.deleteBook`), and
  `LineIndex::start_background_merge(book_order)` runs the FULL merge to one segment on its
  own thread at background priority, then rebuilds the FM sidecar; searches go on and switch
  to the merged segment when it is published (atomic). No book order = a plain merge
  (positions kept; same memory as `merge_all`, scheduled through a merge-everything merge
  policy so it runs on tantivy's merge thread in the background mode; not interruptible
  once started). A book order = a REPACK: the re-sort's one reordering merge (above, same
  memory as a plain merge) that renumbers every position densely in that order. The
  request is recorded in `background_merge.json` beside the index and removed when done;
  `LineIndex::open` restarts an unfinished one, or merges an index left with several
  segments (resumability = restart: a merge is atomic, partial files go at the next
  writer's garbage collection; best effort, a read-only index still opens). The merge is
  per index directory in the process: a merge left running by a closed handle is still
  stopped or waited for by the next handle's writer. A host that opens a writer while a
  plain merge runs waits for it (minutes on the full DB).
  `record_background_merge` records without starting (a host records a repack BEFORE its
  update, so a crash mid-update still repacks). Opening a writer stops a running merge first
  (a repack at its next check, a running plain merge is waited for), so the one-writer rule
  holds. C ABI `se_index_start_background_merge(index, ids|null, count, flags)` (flag 1 =
  record only), `se_index_background_merge_state` (bit 0 running, bit 1 pending),
  `se_index_wait_background_merge`, `se_index_stop_background_merge`; C#
  `SeforimIndex.StartBackgroundMerge` / `RecordBackgroundMerge` / `BackgroundMergeRunning` /
  `BackgroundMergePending` / `WaitBackgroundMerge` / `StopBackgroundMerge`, Dart the same in
  lowerCamelCase. Hosts (C# `TantivySeforimIndex.UpdateChangedBooks`, demo `update [--wait]
  [--watch]`; Dart `updateChangedBooks` in `otzaria_demo/lib/book_updates.dart`, demo
  `update [--wait] [--watch]`): the payload records each book's seforim.db
  `book.contentHash` and line counts (an index built before records them at its first update
  while its DB is unchanged); on app start and on a DB change (`--watch`: the DB file stamp,
  file + WAL) every changed, new or removed book is deleted and its current lines added,
  with its virtual notes book (issue #13); the books to write are recorded in the payload
  first (`Pending`), each commit holds whole books only (issue #32) with their new hashes,
  and the next run redoes what a crash left. **Positions design:** a written book's lines get
  their positions in the CURRENT seforim.db catalog numbering. When no line count changed and
  no book was added or removed that numbering equals the index's: a plain merge, every other
  book keeps its positions. Otherwise the books after the change moved: the host asks for a
  repack in the current catalog order (recorded before the first write), which renumbers
  every line densely = what a fresh build gives, so the index ends sorted and dense without
  a rebuild. The payload also records a stamp of the catalog book order the positions
  follow: when it changed (a book moved in the tree) an update with changed books repacks
  too (else the written books' new positions would overlap the others' old ones); an order
  change alone is not acted on (re-sorting stays the host's choice). Until the merge publishes, the index has several segments and hits are sorted
  by position; a grown book's lines may interleave with the next book's for that while.
  Counts stay exact while books are pending (Otzaria's behaviour, no stale flag). A DB
  without `book.contentHash`, an index format change or an index without the record whose
  DB already changed falls back to the full rebuild. Tests: `seforim-engine/src/background_merge.rs`
  (same-count update keeps every other line, grown and new books repacked, removed book,
  restart on open after a crash, writer stops the merge), C# selftest "per-book update",
  Dart `otzaria_demo/test/book_updates_test.dart` (both: changed / grown / removed books,
  a crash between two books' commits, positions and resume after the merge). Not measured
  on the full DB yet.
  **A book that cannot be read skips, not fails, the build** (C# demo host and Dart): its lines
  written so far are deleted, its catalog positions stay free (order holds), and it is recorded
  with its error (C# `BuildState.Skipped`, payload `v3`; Dart `skipped`); the build goes on.
  The complete build lists the skipped books as `Pending` (+ the per-book record), so the
  per-book update writes them into their reserved positions and drops them from the list.
  The C# coordinator shows them in `FtsIndexStatus.SkippedBooks`, logs each one, tries them
  right after the build and again at each start. A failure that is not one book's (the DB
  itself, the catalog pass, a book's line count) still fails the build as before.
- **Re-sort into a new catalog order** (optional; a build never needs it): when books
  move in the catalog tree, `LineWriter::resort_and_close(book_order, cancel, progress)`
  (C ABI `se_writer_resort_and_close` with `se_resort_progress_new` / `_get` / `_free`;
  C# `SeforimIndexWriter.ResortAndClose` / `ResortAndCloseAsync`, Dart
  `IndexWriter.resortAndClose` + `ResortProgressCell`; demo `resort
  [--simulate-move-tenth]`) brings an existing index to the new order without
  re-indexing. The host passes every indexed book id in the new order (books without
  lines may appear; indexed books it does not list go last, in their old order; a book
  listed twice is an error). Each book
  keeps its lines in their order and spacing and the books are packed from position 0,
  so when the old positions were the host's dense catalog numbering the new ones are
  what a fresh build in the new order gives. ONE reordering merge (tantivy item 7)
  writes every line in the new order into one segment with `position` rewritten: the
  index stays catalog-ordered (no sort at search time), the publish is atomic (searches
  see the old order until the new segment is complete), the order stamp changes (a
  resume from a page of the old order fails with `StaleResume`, issue #12), the old
  segment's files and sidecar are removed (issue #29) and the FM sidecar is rebuilt.
  Cancelling before the publish leaves the old index (`Cancelled`); progress stages:
  plan, postings (terms), store, per-line fields, publish, FM sidecar, done. Background
  priority when the writer has it (issue #19). The commit payload is kept: a host that
  records its catalog in the payload commits the new record afterwards. Peak disk: the
  old and the new segment together (about twice the index). Full DB (7.9M lines, index
  with positions 1.76 GB, SSD): 2.56 min (plan 263 ms, postings 1.9 min, per-line fields + store 0.3 min, FM sidecar
  0.1 min; one tenth of the books moved), peak working set 2,582 MB, peak disk 3,434 MB (old +
  new segment); a plain one-segment merge on the same SSD takes 1.23 min with its sidecar. Memory (Rust probe, same copy on SSD, peak private bytes): the re-sort's merge
  200 MB, a plain one-segment merge 198 MB (fast-field columns and positions are
  streamed, not held whole); time 1.91 min with the sidecar. The FM sidecar rebuild after it peaks at 123 MB
  (issue #20, see FM-index sidecar). Tests: `seforim-engine/src/resort.rs`,
  tantivy `indexer/reorder.rs`, Dart `resortAndClose`.
- **Index:** create or open; positions optional; add/delete/commit lines
  (`line_id`, `position`, `book_id`, text indexed but not stored; see the
  bare-minimum rule above) with a host payload (resume watermark,
  provenance stamp) committed atomically with the documents. C ABI:
  `se_index_create` / `_open` / `_exists` / `_info` / `_close`,
  `se_writer_open` / `se_writer_open_ex` (flags: `SE_WRITER_AUTO`, the
  SDKs' default, see "Writer resources" below; `SE_WRITER_LOW_PRIORITY`: fixed
  resources with the indexing threads and background merges in the OS
  background mode; Dart `openWriter()` / `openWriter(heapBytes:, threads:,
  lowPriority:)`, C# `OpenWriter()` / `OpenWriter(heapBytes, threads,
  lowPriority)`; a fixed writer's default heap is 50 MB per thread, so the
  default threads, cores up to 4, are always granted), `se_writer_memory_budget`
  (current budget per thread), `se_thread_background_begin` / `_end` (the
  calling host thread in the OS background mode; C# `BackgroundPriority.Enter()`,
  Dart `runInBackgroundPriority`), `se_writer_add` / `se_writer_add_line` (per-line flags,
  see cross-line below), `se_writer_add_lines` (a batch in one call:
  48-byte `SeLineRecord`s of `se_writer_add_line`'s fields + text length,
  the UTF-8 texts concatenated in one buffer; Dart `IndexWriter.addAll`),
  `se_writer_delete`, `se_writer_delete_book`, `se_writer_commit` /
  `_rollback` / `_merge_and_close`, `se_index_build_fm_sidecar` /
  `se_index_has_fm_sidecar`, `se_index_num_lines` (a cheap count, no JSON; C#
  `SeforimIndex.NumLines`, Dart `numLines`), `se_index_order_stamp` (the
  order stamp a default search reports; changes when the catalog order
  changes, so apps can invalidate their own caches; Dart `orderStamp`, no C#),
  `se_index_reload`. One shared
  reader per open index (issue #22): every search, count and sidecar check
  takes its searcher from it; the index's own writers reload it after every
  commit, rollback and merge (no file watcher), and a running search keeps
  the snapshot it started with. A commit is reported by its durability: if
  the reload after it fails, the commit still succeeds, searches keep the
  previous snapshot and the next search or count retries the reload (Rust
  `LineIndex::reload_pending`; `se_index_reload` forces it and reports the
  error). After every commit, rollback and merge, and when a writer opens,
  the writer deletes the files no snapshot uses (issue #29: merged-away
  segments and their `.fmi` sidecars), plus leftover sidecar build temps (same rule as on open). A search still holding an old snapshot keeps reading it; a file
  that could not be deleted then is retried at the next write or writer
  open. When another process or another handle on
  the same directory writes the index, the host calls `se_index_reload`
  (C# `Reload()`, Dart `reload()`) or reopens. Releasing memory (issue #40,
  Otzaria's `releaseMemory`): `se_index_release_memory` (C# `ReleaseMemory()`,
  Dart `releaseMemory()`, also on `SearchWorker`; `LineIndex::release_memory`)
  drops every rebuildable cache without closing the index: the FM sidecar
  mapping, the compiled user-regex words, the line-search flag cache, the
  vector store mapping and the reader's segment readers (a fresh snapshot).
  Each reopens lazily on the next search. Running searches and open sessions
  keep the `Arc`s they hold, so a mapping is freed only when its last holder
  ends; safe to call mid-search. Cold start: `LineIndex::open` registers a warmer on its reader: after
  the open and every reload, on a background thread and once per segment, tantivy's
  `PageWarmer` (our tantivy) reads every page of the term dictionaries, fast fields and field
  norms, and the FM sidecar is opened through the index's own cache and its pages read, so the
  first search waits on no page fault. It runs no search and needs no host call; postings and
  positions are not read (the whole index). A newly created index (a build) does not warm. The schema is strict both ways: create's
  options JSON must be an object holding a valid schema spec (malformed JSON, an
  unknown key or a missing schema is an error); open reads the stored
  `schema_spec.json` and checks the index agrees with it (every declared
  field's type and options, the sort key, the required roles), so a missing,
  malformed or mismatched spec fails the open.
- **Hits:** `PlacedHit` = position, line_id, book_id; the C ABI's
  `se_search_copy_hits` writes 3 u64 per hit in that order.
- **Filtered search by book:** `books` in the request (C# `Books`, Dart
  `books`, demo `--book TEXT`): only lines whose `book_id` is in the set
  come back (an empty set = no hits). The Dart demo's `--book` also adds
  each matched book's virtual notes book (host-side; the engine knows
  nothing of notes). Checked per doc on the `book_id` fast
  column during collection, so it covers the main query, phrase
  alternatives and exclusion alike.
- **Filtered search by catalog position** (issue G-K1):
  `position_ranges` (`[[first, last], ...]`, inclusive, any order, overlaps
  allowed; C# `PositionRanges`, Dart `positionRanges`): only lines whose
  position lies in a range come back (an empty list = no hits). Same check
  as the book filter (one `HitScope` per doc on the fast columns, both must
  admit the line), so it covers every way of matching, cross-line pairs (by
  their first line) and the counts. A catalog-ordered scan
  jumps between the scope's doc ranges instead of checking every candidate.
- **Filtered search by the host's doc keys** (ABI 73): `doc_keys`
  (`[[first, last], ...]` of key-role values, e.g. line ids; one id =
  `[id, id]`; inclusive, any order, overlaps allowed; Dart `docKeys`): only
  lines whose key lies in a range come back (an empty list = no hits). The
  engine resolves the keys itself, so the host never translates its ids into
  positions: per segment the key field's term index gives the matching docs
  (only keys present are visited), which narrow the scan's doc ranges like
  position ranges, and every hit is checked against the key column in the
  same `HitScope` (with books, position ranges and skipped positions).
- **Skip held positions** (FtsLib's `skipPositions`):
  `skip_positions` (base64 bitmap, bit `p & 7` of byte `p >> 3` = position
  `p`, 0-based; C# `SkipPositions` byte[], Dart `skipPositions` Uint8List): a
  line at a set position is no hit, so a search whose settings were loosened
  returns only the lines that did not pass before. Same `HitScope` check as
  the book filter.
- **Substring query** (issue G-K1, FtsLib's `FindSubstringCandidates`, the
  in-book and commentary find): option `substring` (C# `Substring`, Dart
  `substring`): every whitespace word is cut into the indexer's terms, and
  each term is one slot of EVERY dictionary term containing it at any place
  (`GroupSpec::Substring`, read off the FM sidecar with no affix budget,
  quotes and marks ignored as the sidecar's text); all slots on one line, any
  order and distance; the hits are a superset (the host confirms the
  substring on the text). As FtsLib, the search is DECLINED (no hit,
  `declined`) when a word has no indexable term or the index has no usable FM
  sidecar (an index of several segments, e.g. right after a per-book update
  until its background merge lands: the host then scans, as FtsLib did
  without an FM-index). Over the cap: FtsLib's dictionary is quote- and
  mark-free, so a term's quote- and mark-free form is what counts (a quoted
  twin and its plain term count once). Parity with the real FtsLib:
  `tools/parity/substring_fixture.py` (a 3,200-line fixture: acronyms, nikud,
  maqaf, inline tags; 71 cases of one to 40 ranges) run through `FtsLibDump
  substring` and `KitveiHakodesh.Demo substring`, compared by
  `substring_compare.py`: identical on both index flavours (19 declined,
  929 candidates).
- **Decline instead of truncating** (issue G-K1): option `decline_over_cap`
  (C# `DeclineOverCap`, Dart `declineOverCap`): when any word's expansion
  exceeds its cap the search returns no hit and `declined` (C ABI
  `se_search_info` `"declined"`, C# `SearchInfo.Declined`, Dart
  `SearchInfo.declined`, Rust `SearchResult::declined`) instead of the capped
  hits, so the host answers by reading the lines itself. An FM-sidecar
  expansion declines before any doc is read; a walk's cap is known after its
  scorer is built. Off: capped hits + the truncation flag (unchanged).
- **Exact totals and per-book counts** (Otzaria's `count` /
  `count_by_book`): the number of lines that pass EVERY filter (distance,
  order, proximity, phrase alternatives, negative query), in all and per
  `book_id`. Rust `SearchResult::counts` / `count_batch`, C ABI
  `se_search_count_needs_text` / `se_search_count_batch` /
  `se_search_counts` (JSON `{total, books:[[book_id,lines]], validated,
  exact}`), C# `SearchSession.CountNeedsText` / `CountBatch` / `GetCounts`
  (demo: `TantivySeforimIndex.CountByBook`, command `count`), Dart
  `countNeedsText` / `countBatch` / `counts()` (demo `--count`).
  - When no check is left for the text (no FtsLib distance/order, the
    proximity or phrases already ran as span queries on positions, no
    text-level negative; or a one-word query), the hit list IS the answer: counted from the
    `book_id` fast column, no text read.
  - On an index with positions every hit is decided from its positions
    during the search (issue #21, see "Hits decided from positions"): the
    hit list holds only passing lines, `count_needs_text` is false and the
    counts are exact once the search is complete, with no text read.
    Cross-line pairs too: the cross-line pass decides them on the two
    lines' joined positions.
  - Otherwise (an index without positions) the host
    feeds the hits' texts in hit order (any batch size); the engine
    validates each batch across all cores with exactly the snippet
    locator's test (no snippet, no term table) and adds the passing lines.
    `exact` turns true when every hit is counted. This is FtsLib's path.
- **Cross-line matching** (Otzaria's `continues_to_next_line`,
  `cross_line.rs`; `cross_line` in `SearchOptions` / `SearchRequest`, C#
  `CrossLine`, Dart `crossLine`, Otzaria demo `--cross-line`; off by
  default, so FtsLib mode is unchanged). A match may start at the end of
  line L and end at the start of line L+1 of the same book (L+1 = the next
  catalog position), at most one break, for every way of matching: the
  main query's rule (Otzaria's ordered or any-order proximity, per-pair
  gaps in order, FtsLib's distance / order, words anywhere, partial
  matching) and each phrase alternative (so several user-regex words under a distance rule too).
  `seforim-engine/src/cross_line.rs`:
  - The two lines are one virtual line of their content words (Otzaria's
    `content_range`, `hebrew-fts/src/line_edges.rs`): L's positions up to
    its last content word, then L+1's from its first content word, right
    after it; a trailing enumerator of L and a leading one of L+1 (`(x)`,
    `[x]`, `{x}`, `(49):`; 1-5 letters, digits, quotes or `*`; a `(X) [Y]`
    paired reading is content) take part neither in the gaps nor in the
    matching. The rule must hold there with a matched word on each line. A line with the no-cross flag (headings; the C# and Dart
    builds set it for a line starting with `<h`, Otzaria's rule) takes part
    in no cross-line match, into or out of it; a line with no content word
    (empty, or only an enumerator) neither.
  - Candidates by shift-and-AND over per-slot line bitmaps (catalog
    positions), built from the terms the walks already matched (the
    sinks: postings only, no second walk): in order, for each split s the
    lines holding slots 0..s AND the lines holding slots s.. shifted down
    one; in any order, each slot on L or L+1 with a slot on each line (a
    per-line count for partial matching). Then L+1 alive in the same book,
    neither line flagged, the book filter, the negative query and the
    negative section scope on L (Otzaria applies its filters to the
    attributed line).
  - The pass that finds them: the bitmap pass by default (each slot's
    lines as bitmaps, candidates by shift-and-AND, the pairs' positions
    read again). The chained pass (`SEFORIM_CROSS_LINE=chained`, opt-in):
    each way of
    matching's postings are read once in doc order, like a phrase scorer,
    except that a match may continue from L into L+1: every line's slots
    and positions are kept until the next line is read and the pair is
    decided there by the rules above and below (no bitmaps, no second read
    of the positions; lines of several segments merged by position). It
    measured SLOWER (typespeed run 46339044079: common phrase / distance
    totals 281-330 ms vs 200-242 ms with the bitmap pass), so it stays an
    A/B option (`tools/bench/typespeed.py` rows); every test search crossing lines runs both and asserts equal
    pairs (`cross_line_chained_pass_equals_legacy` compares hits, next line
    ids, windows and counts end to end).
  - In-line wins: a line found in-line is not a cross-line hit (removed
    from the candidates when the in-line hits are exact; otherwise the
    text check tries the line alone first).
  - Exact check: words anywhere and partial matching are exact from the
    bitmaps (unless an enumerator sits at the break: then the text check
    decides, its word may be the slot's only occurrence there); proximity, gaps and phrases are checked on the postings'
    positions of both lines on an index with positions (the locator's own
    window rules over synthetic tokens, `proximity_across_positions`);
    without positions, and for FtsLib's distance / order, the host's two
    texts are checked by the locator over the joined text (`tokenize_pair`
    drops the break's enumerators the same way). Both flavours give the
    same hits.
  - The host feeds the per-line data at indexing with
    `se_writer_add_line` (flags `SE_LINE_NO_CROSS` = 1 for a heading,
    `SE_LINE_HAS_SCOPE_KEY` = 2 when `scope_key` is given: the line's
    scope for the same-section search; without it a line is its own scope).
  - In a vocalized search only lines carrying a mark take part (both L and
    L + 1), as in-line.
  - A cross-line hit is reported on L with `next_line_id` (C ABI
    `se_search_copy_next_lines`, `u64::MAX` = none; C# / Dart
    `PlacedHit.NextLineId` / `nextLineId`). The host locates it with both
    texts (`SnippetSession::locate_pair` / `try_locate_pairs`, C ABI
    `se_search_locate_pairs`: per hit `[0]`, `[1, snippet]` in-line or
    `[2, break, snippet]` cross-line; C# `LocatePairs`, Dart
    `locatePairs`); counts take the pairs too (`count_batch_pairs`,
    `se_search_count_batch_pairs`, `CountBatchPairs`, `countBatchPairs`).
    A cross-line snippet's offsets are UTF-16 into `line + "\n" + next`
    and `break_at` (C# `BreakAt`, Dart `breakAt`) is that `\n`'s offset
    (render a line break there). Each line is tokenized on its own (no
    word, paired reading or tag state crosses the break).
  - Deviations, named: the content edges are computed by the engine at
    indexing, not supplied by the host (they must equal the index
    positions, which only the engine's scanner numbers). Relevance order: cross-line hits score 0
    (after every in-line hit; Otzaria scores them below typical in-line
    hits). Per-pair `gaps` in either order (low-level request only) are
    refused with cross-line. On an index with several segments the
    candidates come from the union of the segments' matched terms (merged
    indexes have one segment).
  - Needs an index with the per-line fields (`se_index_info` `line_data`);
    an older index returns a clear error.
- **Same-section scope** (Otzaria's `SearchScope::SameSection`, ported from
  otzaria_search_engine 5babbce `section_scope.rs`; `same_section` in
  `SearchOptions`, C# `SameSection`, Dart `sameSection`, Otzaria demo
  `--scope section`): every word (or `word_match`'s count) anywhere in one
  section, the words spread over its lines.
  - The section is Otzaria's (`add_text_book`'s `reference_of_line`): within
    a book a new section starts at each heading line (raw text starting with
    `<h`); the heading belongs to the section it opens; the lines before a
    book's first heading are one section. This rule is usage, so it lives in
    the hosts: the engine stores the u64 scope key a host gives
    per line and knows no headings. The C# and Dart packages compute it in
    their line writers while a book's lines are fed in order (C#
    `ScopeKeys`, Dart `scope_keys.dart`; key = the opening line's id, unique
    across books), so their callers are unchanged. A footnote line (a virtual
    notes book) takes its anchor line's section (`SectionOf` / `sectionOf`,
    set from the note id), as Otzaria indexes a note inside its line. A
    writer that resumes a book an earlier writer left half fed continues the
    committed section, read through the engine's generic lookups
    (`se_writer_scope_of`: a document's stored scope; `se_writer_scope_before`:
    the scope of the group's last document before a sort key; both read the
    last commit, `se_index_scope_of` / `_before` the current view); a per-book
    update (delete the book, feed it again) recomputes it. One shared file,
    `testdata/scope_keys.json` (12 cases generated from the former Rust rule),
    keeps the C#, Dart and KitveiHakodesh ports identical: the Rust reference
    test, the C# selftest and the Dart test all run it. User documents
   : each `put_document` line carries `scope_key` = the index,
    within the document, of the line opening its scope (absent = itself;
    the engine stores that line's id); the C# `PutDocument` and Dart
    `putDocument` apply the same `ScopeKeys` rule per document, plus a new
    scope wherever the line's host section (a PDF page) changes. The engine
    holds no heading rule at all.
  - Two passes, as Otzaria: (1) per word, the set of sections its lines fall
    in (Otzaria's `SectionIdsCollector`, every (word, segment) pair on its
    own rayon task; the walk runs there and fills the sink), the sets
    intersected (or counted per section for at-least-N / most); (2) the
    union of the words' lines (kept from pass 1, so the walks run once)
    wrapped in `SectionFilteredQuery` (Otzaria's), which admits a line only
    in a surviving section, inside the normal search pass. One surviving
    word is enough below 2 (Otzaria's flat OR, no filter). Distance, order and proximity do not
  apply; phrase alternatives still add their own lines; `cross_line` is
  ignored. Both index flavours; no text check (`count_needs_text` false).
  Relevance: the count score (1 per slot the line holds).
  - The negative query's scope (`exclude.same_section`, C# / Dart
    `ExcludeOptions.SameSection` / `sameSection`, Otzaria demo
    `--exclude-scope section`): a section holding every negative word
    (each anywhere in it; a negative phrase alternative: its words
    anywhere in it) is dropped whole, in the collector, through the same
    section sets (pass 1 in parallel, as above). This replaces the Dart
    demo's host-side multi-search exclusion.
  - Hosts feed no TOC entries (`line_toc`): the section definition
    is Otzaria's heading rule, so hit counts follow Otzaria's. Known
    differences: Otzaria caps the at-least-N section counts
    (`SECTION_COUNT_BUDGET`, a truncation flag); ours counts every section.
    A single changed line added on its own (delete + add, no book update)
    continues the committed section before it; when a line turns into or
    out of a heading, the lines after it keep their old sections until
    the book is updated. An index without the field returns a clear error.
- **Resume after a position** (KitveiHakodesh 277de7a9, FtsLib's
  `afterPosition` = `rowid > position`): `after_position` in
  `SearchOptions` / `SearchRequest` (C ABI JSON `"after_position"`, C#
  `SearchOptions.AfterPosition`, Dart `afterPosition`) keeps only the lines
  at catalog positions strictly after it; None = from the start, no cost.
  - Applied while collecting: a position-sorted segment (every segment of a
    `sort_by_field` index) seeks straight to the first doc past the bound
    (binary search on the `position` column), and the collector also drops
    any position at or before it, so several segments, an update's extra
    segment and an unsorted index stay correct (alive bitset checked as
    always). Cross-line hits are bounded by their first line. Totals and counts are the rest's,
    as FtsLib's resumed query sees only the rest.
  - Resume guard (issue #12): every search reports an `order_stamp`
    (`SearchInfo`; C# `SearchInfo.OrderStamp`, Dart `orderStamp`), a hash
    of the searched snapshot's segment ids and delete opstamps. Passed back
    as `resume_stamp` (C# `ResumeStamp`, Dart `resumeStamp`) with
    `after_position`, a changed index (rebuild, update, merge) fails with
    `Error::StaleResume` (message prefix `stale resume:`; C#
    `SeforimEngineException.IsStaleResume`, Dart `StaleResumeException`)
    instead of skipping or repeating hits: the host restarts. No stamp = no
    check (FtsLib). The C# demo resumes by line id, re-placed on
    the current index (Core's Restarted), so it needs no stamp.
  - C# demo, as Core: `SeforimDbFtsEngine.PositionOfLine(lineId)` (book
    position ranges cached, plus the line's rank in its book:
    `FtsLineRankInBook`), `SeforimDbFtsSearcher.SearchInBatches(...,
    afterPosition)` (a resumed run seeds no snippet texts) and
    `TantivySeforimIndex.Search(..., afterPosition)`. Positions there are
    FtsLib's (from 1); the demo passes `afterPosition - 1` to the engine
    (whose positions start at 0). A line that cannot be placed (null) means
    restart from the start, with `Restarted` on the first frame.
  - C# demo stream coordinator (Core's ftsSearchStream, ported step for
    step): `SeforimDbFtsIndexCoordinator.StreamSearch(query,
    maxWordDistance, requireOrdered, contextWords, emit, clientCt,
    resumeAfterLineId)` pushes `FtsStreamChunk` frames (same fields as
    Core: Ready, Results, NewTerms, SnippetTexts, Done, Error, Restarted,
    Stage): a `validate` frame first (carrying `Restarted`), stage-only
    frames until the first results frame, then stages folded into results
    frames, then one `Done`. Each stream has its own term table, so a
    resumed stream numbers its terms from 0 again (the receiver maps
    them). No totals ride on the stream (as Core). A new search supersedes
    the previous one; a cancelled client gets no `Done` frame. `search
    --resume-after <lineId>` runs through it and prints the flag.
    `matchMode` (Core's last parameter): `AllMatches` marks every full
    occurrence of the whole line (issue #14; no word-level window then).
    A demo-only `WordOptions` property (Otzaria's per-word options; null =
    Core's behaviour); the rest of Core's coordinator is in the C# demo
    section ("Core's coordinator, drop-in").
- **Non-blocking search** (issue #16, in our packages): Dart `SearchWorker`
  (`dart/otzaria/lib/src/engine/async_search.dart`): a worker isolate that opens
  its own index and serves searches one at a time, reused across searches (pool
  several for parallel ones). `searchStream(options, cancel:, pageSize:)` streams
  `HitBatch`es (request id, offset, hit count, hits), pulled page by page; the
  native session is freed on the worker when the stream ends, errors, or the
  listener cancels (which cancels its own token). `search(...)` returns an
  `AsyncSearchSession` with the sync session's calls as Futures (hits, locate
  batch / lines / pairs, count batch / pairs, counts, info, new terms, match
  mode). Cancel through `SearchCancelToken` (its native flag is set from the
  calling isolate, so a busy worker still stops); errors arrive typed
  (`SearchCancelledException`, `StaleResumeException`). Line ids only: texts stay
  in the host. C# `SeforimAsyncExtensions` (`csharp/SeforimSearch.Engine/AsyncSearch.cs`):
  `SearchAsync`, `SearchBatchesAsync` / `HitBatchesAsync` (`IAsyncEnumerable<PlacedHit[]>`
  via Microsoft.Bcl.AsyncInterfaces on netstandard2.0; the session is disposed when
  the enumeration ends), `GetHitsAsync`, `LocateBatchAsync` / `LinesAsync` /
  `PairsAsync`, `CountBatchAsync` / `PairsAsync`, `GetCountsAsync`; the
  `CancellationToken` drives the native cancel. Sync APIs unchanged; the Dart
  demo's result page runs through `SearchWorker`.
  Writing off the UI isolate (issue #38): the same `SearchWorker` also serves the
  index writer. `openWriter(...)` returns an `AsyncIndexWriter` with the sync
  writer's calls as Futures (`add`, `addAll`, `delete`, `deleteBook`, `commit`,
  `rollback`, `memoryBudgetPerThread`; terminal `mergeAndClose`,
  `resortAndClose(order, cancel:, progress:)` and `close`), plus the index's
  `buildFmSidecar`, `reload`, `numLines` and background-merge calls
  (`startBackgroundMerge`, `recordBackgroundMerge`, `waitBackgroundMerge`,
  `stopBackgroundMerge`, `backgroundMergeRunning`). The re-sort's progress is read
  on the calling isolate from its `ResortProgressCell` and its cancel is the
  `SearchCancelToken`, both passed by native address. Requests run in order on the
  worker: searches sent during a long merge wait for it (use a second worker).
  Dart only, no new native API.
  Opening off the UI thread (issue #34): C# `SeforimIndex.OpenAsync` /
  `CreateAsync` (thread pool, a token cancelled before the open gives a cancelled
  task); in Dart `SearchWorker` already opens its index inside the worker isolate.
  No FM preload: the FM sidecar is memory-mapped (`fm_sidecar.rs`, as FtsLib's
  `FmIndex` uses a `MemoryMappedFile`), so opening keeps only the mapping and the
  OS pages it in on use; a preload would gain almost nothing. Cold start / first
  frame are not timed yet (needs a full-DB run, on request).
- **Cancellation and streaming** (Otzaria's cancel token / streamed pages):
  a `CancelToken` (Rust `LineIndex::search_cancellable` /
  `search_options_cancellable`; C ABI `se_cancel_token_new` / `_cancel` /
  `_free`, `se_search_cancellable`, `se_last_error_cancelled`; C#
  `SeforimIndex.Search(SearchOptions, CancellationToken)`, which throws
  `OperationCanceledException`; Dart `search(options, cancel:
  SearchCancelToken())`, `SearchCancelledException`, `cancelAt(address)`, `isCancelled` (Dart side: set by `cancel()`, not by `cancelAt`)
  from another isolate).
  - Checked before the walks, per segment, every 4096 collected docs (the
    collection then walks the scorer itself), and per chunk of every
    `try_locate_many` / `count_batch` of the session (`locate_many` gives
    all-None once cancelled). The 4096 counts matched docs, deleted ones
    included. A search without a token runs no check (no
    cost); with one, the same speed (234k-hit count: 99-123 ms with a
    token, 117-310 ms without: run-to-run noise). The C# demo
    binds its ct to `CountByBook` only: its search sessions outlive the
    enumeration, and FtsLib's locate calls never throw.
  - Streaming is pull-based, by design of the bare-minimum rule (texts come
    from the host): the host pages the hits (`copy_hits` / `GetHits`) and
    locates or counts them batch by batch, each batch cancellable. The
    walks themselves run inside tantivy's scorer creation and are not
    interrupted (they are capped).
  - On an index with positions the search itself streams (issue #21): the
    hits are decided on a producer thread in chunks (1024 candidates first,
    doubling to 65536) and sent in the search's order as each chunk is done;
    a catalog-order search of the position-sorted index reads them straight
    from the query's scorer, any other order collects and sorts first, then
    streams the decision. Rust `LineIndex::search_streaming` /
    `search_options_streaming` return after the first batch,
    `SearchResult::pull(min_hits, timeout)` takes more in,
    `is_complete()`; C ABI `se_search_stream` / `se_search_stream_pull`
   ; C# `SeforimIndex.SearchStreaming`, `SearchSession.Pull` /
    `IsComplete`, `SearchStreamingAsync` / `PullAsync` (and
    `SearchBatchesAsync` / `AllHits` wait for each page); Dart
    `searchStreaming`, `SearchSession.pull` / `isComplete`, worker
    `searchStreaming` / `AsyncSearchSession.pull`, `searchStream` pages as
    they arrive (`HitBatch.complete`). Every session call (copies, locates,
    counts) works on the hits taken in so far; the counts are exact once
    complete, or earlier when no hit can be rejected after the scorer
    (`count_needs_text` false and no position filter): the scan counts
    every hit per book in the same pass (walking the catalog-sorted book
    doc ranges, no column read) and sends the exact counts with the second
    batch; repeated counts calls are cached, never rebuilt; the cancel token stops the producer at its next chunk (the
    next pull fails as cancelled). The blocking `search` drains the stream,
    so its results are complete as before. A cross-line search streams too:
    each chunk's cross-line pairs (lines `L` from the previous chunk's end to
    the chunk's last in-line hit; `L + 1` may be the next chunk's line, read
    from the index) are decided with the chunk and merged into it in catalog
    order. An index without positions streams a catalog-order search too: the
    scan hands out its candidates as it reads them, undecided (the host checks
    each fetched line's text, as FtsLib's FTS5 stream), so the first page does
    not wait for the last candidate; cross-line pairs without positions,
    relevance and generation order are complete at once.
- **Search:** every matching line in catalog order (or by relevance /
  generation, see the result order item), plus a snippet session.
  - The session locates snippets for a whole batch across all cores.
  - Batch parallelism (issue #24): a batch of texts (locate, count) runs on the caller's thread while it is small,
    and on a persistent normal-priority search pool (rayon, one thread per
    core, built once on first use; `pools::search_pool`) from a measured
    cut-off: 32 KiB of text. Positions reads use the same pool. A per-call
    thread spawn would cost about 1 ms a batch (16 short lines: 0.04 ms, 32: 1.1
    ms); see `examples/search_pool_bench.rs` and `pools.rs` for the numbers.
  - It applies the word-distance and order filters. A short window's
    neighbour context is the host's job, presentation only (no neighbour or
    DB logic in the engine, and no second locate).
  - It keeps the term table.
- **Search API: one `SearchOptions` object** (Rust `LineIndex::search_options`,
  C ABI `se_search` with a JSON that has `"terms"`, C# `SeforimIndex.Search(SearchOptions)`,
  Dart `SeforimIndex.search(SearchOptions)`; same field names in each
  language's casing). Callers never build walks or slot kinds: the engine
  builds one walk per word with all its options; the query syntax is the app's.
  - `terms` (appendix H; the only form): the request = words + flags, no syntax.
    Each entry `{"text": "...", <word flags>}` is one typed word (its place
    is what proximity gaps count by); its flags are the `WordOptions` below
    plus the word's kind and role: `wildcard` (a `*` / `?` pattern),
    `ftslib_grammar` (`{"prefixes":true,"suffixes":false}`, FtsLib's `%`),
    `regex` (one word's pattern, no slashes; several words = several words),
    `fuzzy_distance`, `exclude` (a negative word with its own flags; the
    search's `exclude` distance / phrase / same-section fields still apply),
    `phrase` (words with one id = one quoted phrase), `gap_to_next` (up to N
    words between this word and the next, typed order, 0 = adjacent; when any
    word sets it the words keep their typed order and a pair without it has
    no word limit, `ProximitySpec::NO_LIMIT`; not with `proximity`).
    `alternatives` / `unmarked_alternatives` / `lexical_forms` /
    `unmarked_lexical_forms` take strings (plain words: no syntax read, the
    word rule may cut them into sub-words) or word objects (this
    word's options + their own overrides; kind flags never inherited).
    Search-level `line_regex` = the line kind of the user regex, the bare
    pattern without slashes (rejected in library search). One lowering (`options.rs` `lower_words`); test queries
    keep FtsLib syntax through the test-only crate `test-support/ftslib-syntax`
    (`terms(q)`: edge stars stay FtsLib wildcards, the form for hosts with FtsLib syntax and KitveiHakodesh parity; `terms_with_flags(q)`: Otzaria-style, edge stars as `advanced_prefixes` / `advanced_suffixes` / `part_of_word`);
    `tests/terms_flags.rs` checks the flags' semantics.
    Hosts (appendix H step 3): C# `new SearchOptions(IEnumerable<WordSpec>)` (`WordSpec` = `Text` +
    `Options`; `WordOptions` gained `Wildcard`, `FtsLibGrammarPrefixes` / `Suffixes`, `Exclude`,
    `Phrase`, `GapToNext`, `AlternativeWords`; no `regex`: the C# package has no user regex), Dart
    `SearchOptions(terms: [WordSpec(...)], lineRegex: ...)` (`WordSpec` with every flag,
    `alternatives` as `WordSpec` or `String`; `LexicalDictionary.expand` fills the positive terms).
    Each demo parses its own syntax: the C# app's `csharp/KitveiHakodesh/Search/FtsQuerySyntax.cs` (a port of `terms(q)`:
    `-`, `"..."`, `|`, `%`, `~N`, `*`, `?`, `>N`, FtsLib's `^`; used by `TantivySeforimIndex`; the
    selftest "query syntax": every parity query searches, `-word` / `>N` equal their flags); the Dart demo's `otzaria_query.dart` builds terms directly (phrase ids, regex words /
    line regex, negative words, alternatives; Otzaria's edge-star mapping `otzariaWord`).
  - Quoted phrases (issue #2 H57): the words with one `phrase` id (the app
    reads its own quote rule, e.g. Otzaria's `smartSearchQuotedPhrases`:
    `"`, gershayim and the typographic double quotes, unless the quote stands
    between two Hebrew letters). A phrase's words are literal: their operators, options and
    alternatives are dropped, only the quote / nikud / te'amim rules stay.
    One phrase holding every word is Otzaria's literal phrase search: its
    words adjacent and in order (the distance, order, partial-matching and
    same-section settings give way), and the match may cross into the next
    line (`cross_line` forced on). A phrase among other words is required in
    the hit's line besides them (`SearchRequest::required_phrases`: a span
    query with positions, an AND checked on the text without; cross-line off,
    as Otzaria's smart search is per line). FtsLib follows the same rule, per
    line only (it has no cross-line matching). Only with `lexical_fuzzy`
    (Otzaria's fuzzy mode with its dictionary) a quoted word keeps its own
    slot (fuzzy, dictionary forms) and the phrase allows at most one word
    between neighbours, in order (Otzaria's lexical fuzzy phrase, slop 1;
    `SearchRequest::required_phrase_gaps`, per pair; a whole quoted query
    is per line then). A fuzzy suffix before a closing quote is still the
    word's suffix (`"a~1 b~1" c~1`) in the FtsLib-syntax parsers: outside
    lexical fuzzy mode (and in FtsLib) the phrase words stay literal.
  - Word options, for every word: `grammar_prefixes`, `grammar_suffixes`,
    `aramaic_prefixes`, `aramaic_suffixes`, `ktiv_male_haser`,
    `part_of_word`, `advanced_prefixes`, `advanced_suffixes`,
    `ignore_quotes`, `exact_quotes`, `spelling_errors`, `match_nikud`,
    `match_teamim`, `typo_mode`, `ktiv_rules` (`"otzaria"`, the default, or
    `"ftslib"`: which rules `ktiv_male_haser` uses), `prefix_max_letters`,
    `suffix_max_letters`, `part_of_word_max_letters`,
    `grammar_prefix_max_letters`. Wildcard, fuzzy and `%` words take only
    `ignore_quotes` (as FtsLib's parser), and `ktiv_male_haser` for a
    star-only wildcard core or a `%` word (their spelling variants ORed
    in, as FtsLib's ketiv, by the word's `ktiv_rules`).
  - A word's own flags (on its `terms` entry): the same fields, each optional
    (null = inherit); when the word rule splits a word (maqaf, punctuation)
    its flags and alternatives go to every part. Plus `alternatives` (extra words ORed into that
    word's slot, searched with its options; if the word itself cannot
    search, e.g. `,`, its alternatives stand in for it). This is Otzaria's
    `wordOptions` / `alternativeWords`. `unmarked_alternatives` (C#
    `UnmarkedAlternatives`, Dart `unmarkedAlternatives`; low level
    `GroupSpec::Unmarked`) are searched the same way but their terms are
    not marked in the snippet unless a marked word of the search (main
    query or a phrase alternative) matched the same term: Otzaria's
    dictionary forms of a blacklisted lemma, which add hits and stay out of
    the highlight (issue #10). Costs nothing when unused; when used, those
    members and the marked ones are walked once more to tell their terms apart.
    The window is chosen as before (a slot matched only by an unmarked
    term still has to be in it), and only its marks leave those terms out.
    `lexical_forms` / `unmarked_lexical_forms` (C# `LexicalForms` /
    `UnmarkedLexicalForms`, Dart `lexicalForms` / `unmarkedLexicalForms`;
    low level `GroupSpec::Lexical`) are a word's dictionary forms from the
    host (Otzaria's MagicDictionary): exact words in its slot (each with its
    quote-inserted spellings, Otzaria's spelling terms), the second list not
    marked; under relevance order they score Otzaria's lexical tier (30).
    `max_expanded_terms` on a word (low level `GroupSpec::Capped`) is that
    word's own expansion cap instead of the request's.
    `fuzzy_distance` on a word (C# `FuzzyDistance`, Dart `fuzzyDistance`; 0 to
    2) makes the word and its alternatives fuzzy words at that distance
    (`GroupSpec::Fuzzy`); 0 means no fuzzy expansion and is
    Otzaria's distance-0 fuzzy word (the word itself, quotes zero-width, or its
    quote-free form's spellings: a word with a quote ORs that form's word walk,
    `GroupSpec::Any`), the hybrid session's smart-search lexical side. A
    distance above 2 is refused (Otzaria's limit), on a negative word too.
    The low-level `GroupSpec::Fuzzy` keeps distance 0 as the word itself.
  - Query level: `max_word_distance`, `require_ordered`, `min_groups`,
    `word_match` (`{"mode":"all"|"any_word"|"most_words"}` /
    `{"mode":"at_least","count":N}`: Otzaria's wordMatchMode, the engine
    counts the distinct slots it searches, a dropped word not counted and
    a repeated identical slot counted once; any mode but `all` applies no
    distance, order or proximity, even when it needs every word; wins over
    `min_groups`), `context_words`, `proximity` (per TYPED word, see the
    proximity item), `exclude` (`{phrase_alternatives, max_word_distance,
    require_ordered, proximity, same_section}`: the negative query's rules;
    its words are the `terms` with `exclude`, each a word like any other,
    the global options its default; no separate global set for the
    negative query),
    `books`, `phrase_alternatives` (`[{terms, ignore_quotes}]`), `order`
    (`"catalog"` default, `"relevance"`, `"generation"`) and
    `book_generations` (`[[book_id, generation_order], ...]`) and
    `base_books` (`[book_id, ...]`, relevance only) and `relevance_params`
    (relevance only: `tier_boosts`, `fuzzy_exact`, `fuzzy_exact_bm25`, `fuzzy_lexical`,
    `fuzzy_edit`, `fuzzy_phrase`, each optional, default = Otzaria's values), see the
    result order item.
  - JSON: `{"terms":[{"text":"<w1>"},{"text":"<w2>","grammar_prefixes":false,
    "alternatives":["<w3>"]}],"grammar_prefixes":true}`.
  - The low-level `SearchRequest` (slots built by the caller) stays, for
    tests and special hosts; `SearchOptions` lowers to it.
- **Query groups** (the low-level slots): word (with options), wildcard,
  grammar (`%`), fuzzy (distance 1–3, FtsLib's range), and OR of
  alternatives.
- **Fuzzy** is hebrew-fts's own `HebrewFuzzyQuery` (the Levenshtein DFA
  tantivy uses, built here because tantivy's wrapper cannot be built from
  outside): edits are insert, delete, substitute and a swap of two
  adjacent letters as ONE edit (Otzaria's `transposition = true`; FtsLib's
  `Levenshtein.Distance` and FM `FindFuzzy` follow the same rule,
  optimal string alignment), cap `max_expanded_terms` (default 2000) across all segments, closest edit distance first,
  then shortest with the quote zero width, then most frequent. The plain
  query and the span slot are the same weight.
  - **`ignore_quotes`** (on by default in the C# demo, like every other
    group kind): distances are measured on the quote-free forms, so the
    indexed יצי"ק is one edit from יצחק, as FtsLib's quote-free term יציק is.
    With the FM sidecar the candidates are confirmed with the same edit
    distance (swap = one edit) on the quote-free forms (FtsLib's
    `Levenshtein.Distance`); without it the DFA skips the quote byte.
  - **Quote-free terms** (default, without `ignore_quotes`; off with
    `exact_quotes`): Otzaria's `QuoteTransparent` around its fuzzy DFA. The
    word is measured as typed (a quote in it counts as a letter) against each
    term as written AND without its quotes (a term with a letter left), the
    closer distance wins: the walk wraps the DFA in `QuoteFree`, the cap's
    rank and the FM sidecar's check use the same rule
    (`HebrewFuzzyQuery::set_quote_free_terms`). For a quote-free word this is
    the distance on the quote-free terms; Otzaria's fuzzy mode uses it as is.
  - **Distance 3** (FtsLib's maximum) runs through the FM sidecar; the walk
    path builds a distance-3 DFA, which is slower to build.
- **FM-index sidecar** (`<segment-id>.fmi`, a port of FtsLib's `FmIndex`):
  an FM-index over the term dictionary, built after the merge into one
  segment (`LineIndex::build_fm_sidecar`, C# `BuildFmSidecar` /
  `MergeSegments`, Dart `buildFmSidecar`), memory-mapped on first use.
  - Build memory (issue #20): the dictionary is streamed twice (alphabet, then
    text) instead of held as strings; the suffix array is u32 and sorted per
    first-code bucket (one bucket's keys in memory at a time); rowids come from
    the term starts, the BWT is read off the suffix array, the rowid section is
    packed straight into the output. Same `.fmi` bytes as before. Full library
    (1.97M terms, SSD copy, peak private bytes): 768 -> 123 MB, under a plain
    one-segment merge (198 MB); time 0.07-0.09 -> 0.10-0.11 min.
    Measure with `cargo run --release -p seforim-engine --example fm_sidecar_bench -- <index copy>`.
  - It serves the shapes FtsLib served with it: leading-`*` wildcards of
    the form `*core` and `*core*` (no `?`, core of 2+ letters) and fuzzy
    words. It also serves Otzaria's open-letter word options (advanced
    prefixes / suffixes, part of word, with their letter limits and any other
    option but typo: grammatical affixes, ktiv, the Aramaic swap, nikud /
    te'amim): the candidates are the terms holding one of the walk's core
    forms (`HebrewWalkQuery::substring_cores`: ktiv variants, a final
    letter's base form, a final he's stems), at least 2 letters each.
    Everything else stays an FST walk.
  - It finds candidates only: every candidate is verified with the walk's
    own automaton and capped with the walk's ordering, so the result is the
    same term list the walk gives (a test runs both paths and compares).
    Its text is the quote-stripped form of each term, so it works with the
    ignore-gershayim option; the verification restores exactness.
  - When the index has several segments (after incremental updates) or no
    sidecar, those groups fall back to the walk; merge and rebuild to get
    it back. On a `keep_marks` index the sidecar's text is the mark-free
    form too (the vocalized spellings of a word are rows of one text) and
    the candidates are verified on their mark-free bytes. Symbol codes are 16-bit and sort keys
    take the width the alphabet needs (every script being a word char, the
    dictionary holds about 280 distinct chars), as in FtsLib's `FmIndex`.
    The alphabet is the distinct chars present, chars outside the BMP
    included (issue #28): a BMP-only dictionary writes FtsLib's exact
    `FMI3` bytes; one with an astral char sets flag bit 1 and stores the
    chars table as u32 code points.
  - A sidecar that cannot be built is an error (C ABI -1 with the reason,
    C# / Dart exception; the C# and Dart demo builds print the failure as a
    build line, and the C# `build` report has the sidecar's time and
    size), never a silent skip. A sidecar file that exists but is corrupt,
    truncated or built over another dictionary is not used: leading-`*`
    and fuzzy words run as walks (same hits) and the search carries the
    notice `fm_sidecar_unusable` (delivered like `relevance_needs_positions`,
    C# `SearchInfo.FmSidecarUnusable`, Dart `SearchInfo.fmSidecarUnusable`)
    until the sidecar is rebuilt.
    The reason is read with `LineIndex::fm_sidecar_problem` (C ABI
    `se_index_fm_sidecar_problem`, C# `SeforimIndex.FmSidecarProblem`, Dart
    `fmSidecarProblem`). A broken file is remembered by its size and
    modification time and re-checked only when it changes, the index moves to
    another segment, or the sidecar is rebuilt (not re-opened per search).
    The sidecar is opened on a search's first leading-`*` word (or fuzzy word under
    `SEFORIM_FUZZY_PATH=fm`), single
    flight (issue #30): searches arriving together wait for ONE open and share its
    answer (ready or unusable); the wait stops on the search's cancel token, and a
    search with no such word never touches the sidecar.
    The engine mends the sidecar itself: a search that finds it missing or
    unusable on a one-segment index starts ONE background rebuild (a thread
    in the OS background mode; never while a `LineWriter` of the index is
    open, never two at a time, serialized with `build_fm_sidecar`). Searches
    keep the walk until the new file is published (temp file + rename,
    Windows sharing errors retried as in tantivy's atomic write), then the
    next search uses it. Once per problem: a failed rebuild (e.g. a
    read-only index directory) is recorded and not retried until the index
    moves to another segment or the host calls `build_fm_sidecar`.
    `fm_sidecar_problem` reports `rebuilding: <reason>` while it runs and
    `FM sidecar rebuild failed: ...` after a failure; Rust
    `LineIndex::set_fm_auto_repair(false)` turns it off and
    `fm_sidecar_rebuilding()` tells whether it runs (C ABI
    `se_index_set_fm_auto_repair` / `se_index_fm_sidecar_rebuilding`, C#
    `SeforimIndex.SetFmAutoRepair` / `FmSidecarRebuilding`, Dart
    `fmAutoRepair` / `fmSidecarRebuilding`). The rebuild thread is
    never joined: dropping the index sets a cancel flag the build checks
    between stages, so it stops promptly and never delays a drop or the
    process exit. Each build writes a temp file of its own
    (`<segment>.fmi.<pid>-<n>.tmp`) under an exclusive OS lock until it is
    published; a temp file left by a build that never finished (the app
    closed mid-build) is removed when the index is opened and before every
    build, while a locked one (a live build, in any process) or one younger than
    10 s (created, not locked yet) is left alone. A search
    cancelled during an FM expansion stops with `Cancelled`. The sidecar
    is used whenever it is present (no per-search switch).
  - Measured on the full index (1,755,598 terms): built in 2.4 s, 41 MB;
    `*יצח*` 41 ms against 1.1 s as a walk (FtsLib: 0.26 s).
- **Vocalized matching (nikud / te'amim)** (Otzaria's `match_nikud` /
  `match_taamim`; `match_nikud` / `match_teamim` in `SearchOptions`, globally
  or per word; C# `MatchNikud` / `MatchTeamim`, Dart `matchNikud` /
  `matchTeamim`). Needs an index built with `keep_marks` (an option of the
  build: the default index strips the marks and stays exactly as before;
  a vocalized search on it is an error).
  - The `keep_marks` index stores every term with its marks in canonical
    order and flags the lines that carry an attached mark (`marked`, one
    term: Otzaria's `contains_attached_marks` on the raw line).
  - Default search on it: every walk (word walks, wildcard, `%`, fuzzy
    DFA, user regex, FM verification) reads the marks as zero width
    (`hebrew_fts::marks::MarkFree`, a walk state around any term automaton)
    and the cap counts the mark-free forms (tantivy `ZeroWidthChars`: the
    vocalized spellings of a word are one slot, summed doc counts), so the
    lines are those of the mark-stripped index. The plain fast path stays
    a trie walk (inside the wrapper).
  - Matching (Otzaria's rule, its `vocalized_token_pattern`): every typed
    mark of an enabled class is required on its letter, every mark not
    typed is free, a typed mark of a disabled class and a typed combining
    accent are dropped. Classes as Otzaria: nikud U+05B0..U+05BC, U+05BF,
    U+05C1, U+05C2, U+05C7; te'amim every other attached mark (meteg
    U+05BD and the dots U+05C4 / U+05C5 included). The required marks are
    edges of the word walk's core trie, the free marks zero-width
    self-loops in every phase: affix letters and variants whose letters
    differ (ktiv, Aramaic endings, the typo list) take any marks; a typo
    edit drops the requirement (Otzaria's free-mark typo branches), a mark
    is never an edit.
  - Wildcard and fuzzy words take the options too (per word, like plain
    words; on a keep_marks index the query parser keeps their typed
    marks, the engine keeps the required ones). Wildcard (our design,
    Otzaria has none): the typed letters must carry the typed marks of an
    enabled class, every other mark is free, letters a `*` matches (and
    their marks) are free (a `*` has no budget); a
    `?` drops its letter with that letter's marks; spelling variants of
    the core match mark-free. A mode of the wildcard automaton
    (`WildcardPattern::requires_marks`), so the FM sidecar verifies with
    the same automaton (FM == walk). Fuzzy (Otzaria's rule): the exact
    typed form requires its typed marks, the typo variants match mark-free
    (marks are never edits): the slot ORs the exact form's word walk
    (typed marks required) with the fuzzy DFA restricted to one edit or
    more (`LevenshteinDfa::min_distance`), on the walk and the FM path
    alike. With the options off the typed marks are dropped (as before).
  - Vocalized mode (Otzaria's `voc_mode`): when the flags are on globally
    or for any word, the search sees only lines that carry an attached
    mark, as Otzaria then runs the whole query on `textVocalized`, which
    holds only such lines (`hebrew_query.rs` `normalize_line_for_indexing`,
    `contains_attached_marks`; `search_engine.rs` `search_text_field`).
    A word with no typed mark then matches any vocalization, on those
    lines. The negative query is vocalized when the global flags are on
    (Otzaria passes them to both builds): it excludes only lines that
    carry a mark. Low level: `SearchRequest::vocalized`,
    `ExcludeSpec::vocalized`.
  - Deviations, named: marks are compared in canonical order (Otzaria
    requires the typed order; the order of two marks on one letter differs
    between texts); the 128-byte limit measures mark-free bytes (Otzaria's
    vocalized field drops a long vocalized word); the cap tie-break sums
    the doc counts of a word's spellings (FtsLib counted lines of its one
    stripped term: differs only when one line holds two spellings, at the
    cap boundary).
- **Partial matching** (Otzaria's wordMatchMode): `min_groups` in the
  request (C# `MinGroups`, Dart `minGroups`, demo `--match any|most|atleast`).
  A line needs only that many of the groups (anyWord 1, mostWords n/2+1,
  atLeast N, clamped to 1..n); it runs as a BooleanQuery with a minimum
  number of matching clauses, and the snippet is the tightest window
  holding that many groups. As in Otzaria (`scoped_words_query`), a
  partial mode (any / most / at least N) applies no distance, order or
  spacing even when N reaches the word count (it never falls back to the
  ordered query), and each distinct word counts once: the engine merges
  identical slots, and the Dart adapter merges a word typed twice into its
  first place (union of its options and alternatives).
- **Exclusion** (Otzaria's negative query): `exclude` in the request (C#
  `SearchRequest.Exclude`, Dart `exclude`, demo `--exclude "words"
  [--exclude-scope distance|paragraph|section]`): the words to drop, as a query of their own
  with its own distance, order and spacing, every word required (Otzaria's
  `apply_advanced_negative_query`, which builds it with the positive's
  builder). With no rule of its own (no `proximity`, `max_word_distance`
  or `require_ordered`) it takes the positive query's proximity, as
  Otzaria's negativeDistance defaults to its distance (issue #10): an
  any-order distance as is, an ordered rule with one distance for every
  negative pair; per-pair custom spacing is not inherited (Otzaria's
  negative custom spacing defaults to none). A host whose proximity carries
  a custom spacing (or a one-word query, which has no gap) passes
  Otzaria's plain distance and any order as `proximity_base`
  (`{distance, any_order}`; C# `ProximityBaseDistance` /
  `ProximityBaseAnyOrder`, Dart `proximityBase`): the negative default is
  then that distance for every negative pair, or that any-order distance.
  Without a proximity, the
  query's `max_word_distance` / `require_ordered` are inherited; the user's
  rule is inherited even when a whole quoted phrase replaces it for the
  positive query (Otzaria passes its distance then too). Options are PER WORD, as for the positive words: the global
  word options are the default, `exclude.words[i]` (`WordOptions`: any
  option, plus `alternatives` ORed into the word's slot) overrides them for
  negative word i (Otzaria's `negative_search_options` /
  `negative_alternative_words`); there is no separate global option set
  for the negative query (a host with one, like Otzaria's
  negativeGlobalSearchOptions, writes it onto every negative word). The
  words of a several-word negative query are phrase words (Otzaria's
  phrase budgets), as in the positive query. `exclude.phrase_alternatives`
  ORs whole phrases into the negative query (Otzaria ORs the acronym
  expansion of the negative words into it): a line carrying one is
  dropped, in the query (one word, or a span query with positions) or on
  the text without positions (adjacent, in order). One word, several words with no
  distance/order limit, or per-pair spacing are excluded in the query
  itself (MustNot); several words bound by distance/order are checked on
  the line text at locate time, like the positive filters. Section-scoped
  exclusion (Otzaria's sameSection) is the engine's: see the same-section
  scope item.
- **Phrase alternatives** (for Otzaria's ראשי תיבות): `phrase_alternatives`
  in the request (C# `PhraseAlternatives`, Dart `phraseAlternatives`). Each
  is a phrase ORed with the main query: its words adjacent, in order and all
  required (a span query with positions; without positions an AND checked on
  the text with FtsLib's distance rule, which lets a repeated word fill a
  gap). `locate` tries the main query, then each phrase, and marks the words
  of whichever matched. The acronym dictionary itself stays in the host.
  The Dart lexicons (package: Aramaic translation, `lexicon_text.dart`; demo: acronyms)
  fold gershayim / geresh to ASCII `"` / `'` and presentation forms in keys
  and values, and read keys sorted by code point as Otzaria does (serde_json
  BTreeMap), so the caps and reverse lists do not follow the file's order.
- **Morphology (Otzaria's MagicDictionary)** is host code, not engine code
  (issue #10): the Dart `LexicalDictionary` (`dart/otzaria/lib/src/lexicon/lexical_dictionary.dart`, over the host's SQL connection;
  Otzaria's lexical search expansion) ports `rust/src/magic/*` of
  otzaria_search_engine 5babbce step for step: opens
  a `lexical.db` read-only (Otzaria finds it next to seforim.db; demo
  `--lexical path`; Otzaria's downloader is
  app code, the host passes a path), the lookup keys and normalization,
  the selection (32 forms per word: 24 from a family whose base is the
  word, 8 from a family it is a surface of, 4 per family reached only
  through a spelling variant with a shared stem; forms under 2 letters, and
  variant-route surfaces under 3, dropped), the 512-entry cache and the
  hallucination blacklist (bundled as `lexical_blacklist.dart`, generated
  from Otzaria's TSV). As in Otzaria only the fuzzy mode uses it: each
  index token's recall forms (the demo cuts typed words at the scanner's
  separators, maqaf included, so each word it sends is one index token),
  minus the token and its quote-free spelling, join its slot as
  `lexical_forms`, the forms of a blacklisted lemma as
  `unmarked_lexical_forms` (searched, not highlighted), and the request
  sets `lexical_fuzzy`: relevance then scores each fuzzy word as Otzaria's
  lexical fuzzy query (exact word 1000 + BM25, its quote-free spelling
  too, edit-distance terms 1, dictionary forms 30; several words: 2000
  when the typed words stand within one word in order). As Otzaria's fuzzy
  query, the demo's fuzzy mode sends no distance (words anywhere) and,
  without a dictionary, no quoted phrase. A whole query quoted (with a
  dictionary) is Otzaria's lexical fuzzy phrase: every word fuzzy with its
  forms, in order, at most 1 word between neighbours (ordered proximity,
  gaps 1), each word's edit-distance terms capped at 256 minus the word,
  its quote-free spelling and its forms (Otzaria's
  `MAX_LEXICAL_PHRASE_TERMS_PER_TOKEN`), scored as Otzaria's (one per word,
  the typed words' phrase BM25 and the 2000 adjacency boost, both slop 1).
  A quoted part of a longer fuzzy query (with a dictionary) is a required
  phrase in the engine: each word fuzzy with its forms and the same
  256-term budget, in order, at most 1 word between neighbours, the other
  words anywhere in the line; relevance scores per-word clauses for the
  unquoted words only, plus per phrase 1 per word and the typed words'
  phrase BM25 (slop 1), plus the 2000 boost over all typed words, as
  Otzaria's `build_lexical_fuzzy_query`. Otzaria's vocalized fuzzy
  forms do not arise (the demo's fuzzy mode carries no nikud option).
- **Otzaria word proximity** (`proximity` in the request, `ProximitySpec`;
  C# `SearchRequest.Proximity` = `Proximity.Ordered(gaps)` /
  `Proximity.AnyOrder(distance)`, Dart `Proximity.ordered` / `.anyOrder`;
  also on `ExcludeSpec` for the negative query). Otzaria's rule
  (`gap_phrase.rs` `Proximity`, `hebrew_query.rs` `resolve_proximity`):
  - `ordered { gaps }`: words in query order, at most `gaps[i]` words
    between word i and i+1 (Otzaria: `distance` for every pair, or
    customSpacing per pair). Gaps and `distance` are u32: `4294967295`
    is unbounded (same lines as one less); a value outside u32 (negative,
    fractional, larger) fails the search with an error.
  - `any_order { distance }`: every word at its own position, any order,
    all inside a window of `(k-1)(distance+1)` positions for k words.
    A repeated query word needs its own occurrence.
  - With positions: one span query (gaps, or window mode), the rule checked
    on each candidate's positions. Without positions: the AND of the words,
    and the snippet locator validates the same rule on the line's tokens
    (the index positions ARE the locator's tokens: same scanner), in the
    one tokenize + locate pass, reusing its per-token term numbers. Both
    index flavours return the same lines and the same windows
    (`proximity_positions_equal_text_validation`).
  - Snippet: the tightest window (raw chars, ties = earliest) that
    satisfies the rule; marks = every query-term token in the window.
  - Precedence: when set it replaces `max_word_distance`,
    `require_ordered` and `gaps` for the main query (FtsLib's rule, kept
    unchanged when it is None); `min_groups` below the group count wins
    over it (as Otzaria); every word must be searchable, else no hits.
  - In `SearchOptions` (and its `exclude`) the proximity is given per
    TYPED word: `gaps[i]` between typed words i and i+1, one entry per
    pair, dropped words included. A one-letter word or digit run is a
    word: a slot, checked at its own position, exactly as Otzaria
    (`resolve_gaps`). A word the engine drops (no letters or digits, e.g.
    `,`) has no position in the text either, so it is cut out and the gaps
    around it merge: `a x b` with `[g0, g1]` -> `g0 + g1` words between `a`
    and `b`. A word of 128 bytes or more keeps its one position, as in the
    text: it leaves the query (no term) and `a x b` -> `g0 + 1 + g1`.
    Deliberate deviation (user's choice): Otzaria returns no hits for such
    a query (its literal matches no term); we keep the slot and search the rest.
    Without a proximity it stays a skipped slot (`GroupSpec::Unindexed`)
    that counts toward word distance, as FtsLib's skipped wildcard. Any
    order: Otzaria's window `(n-1)(distance+1)` for its n words, minus one
    per dropped or too long word (each took one of its positions), sent as
    `window { max_span }`. Sub-words of one typed word are adjacent (gap 0);
    an OR slot takes the gap before its first word and after its last. A
    dropped word inside an OR slot is still counted as a dropped word
    (Otzaria has no `|`; the Otzaria demo turns `|` into a space).
  - Hosts that number the query's words themselves (per-word options,
    per-pair spacing) first reduce the paired readings with the engine's
    own rule: C ABI `se_reduce_paired_readings`, C#
    `SeforimIndex.ReducePairedReadings`, Dart
    `SeforimIndex.reducePairedReadings` (the Dart demo does).
- **Per-pair spacing** (FtsLib-style request field, positions only): `gaps` in the request (C#
  `SearchRequest.Gaps`, Dart `SearchRequest.gaps`, demo `--spacing 2,5`).
  - `gaps[i]` is the maximum number of words between query word i and i+1.
  - Every group kind works as a slot; word order follows `RequireOrdered`.
  - It runs as a span query, so it needs an index with positions; otherwise
    the engine returns a clear error. The positions count every word
    (one-letter words and digit runs too).
  - Measured on the full index, בית המקדש adjacent: 15,218 lines in 29 ms.
- **Result order** (Otzaria's `ResultsOrder`; `order` in `SearchOptions`,
  Dart `order` / `bookGenerations` / `baseBooks`, not in C#; the C# package supports only what KitveiHakodesh's UI uses, so it has none:
  KitveiHakodesh sorts by each hit's word distance in its frontend), Otzaria demo `--order catalog|relevance`;
  `seforim-engine/src/relevance.rs`). Catalog order stays the default and
  costs nothing: no score, no doc id kept.
  - `generation`: Otzaria's `OrderKind::Generation`: books by the
    generation order the host gives per book (Otzaria's app pushes its
    `generationOrder`; the engine keeps no generation), then catalog order.
    A book without one comes last.
  - `relevance`: Otzaria's `order_by_score()` over the query Otzaria builds
    for the same search, computed after the search for the hits only, from
    the terms the walks matched (sinks). Sort key (issue #6): the tier
    (the score's constant boosts: tier boosts, fuzzy floors, word counts),
    then base books first (`base_books`: the host passes seforim.db's
    `book.isBaseBook` ids per search, nothing in the index; both demos read
    them), then the rest of the score (BM25 / span bonus), then catalog
    order (Otzaria: ascending doc address). A base book never crosses a
    tier. Per shape:
    - one slot: Otzaria's tiers (`match_tier`, ported verbatim: the typed
      form or an alternative 0, inside a longer word 1, a ktiv male/haser
      variant 2, the rest 3), a line scores the sum of 1000 / 100 / 10 / 1
      over the tiers it holds (on a keep-marks index a term tiers by its
      mark-free form). A vocalized search (`match_nikud` /
      `match_teamim`) is Otzaria's vocalized field, which it never tiers:
      1 per line.
    - a fuzzy slot (`word~N`, Otzaria's fuzzy mode, its plain builder):
      1000 + BM25 of the exact word (its spellings: the word and the terms
      that are the word with quotes inserted, frequencies summed, doc counts
      shared), the same for the word without its quotes, + 1 for the fuzzy
      match; several fuzzy words: + 2000 when they stand within one word of
      each other.
    - several slots, ordered proximity or per-pair `gaps`: BM25 of the
      phrase with tantivy's own `PhraseScorer`, slop = the sum of the gaps
      (Otzaria's `RegexPhraseQuery` + `GapVerifiedPhraseQuery`). Tested equal
      to tantivy's `PhraseQuery` scores.
    - several slots in any order: the slot count + 1 / (1 + the tightest
      span), every slot at its own position (`TermListPhraseQuery`).
    - several slots, words anywhere in the line (FtsLib's AND, Otzaria's
      paragraph scope) or partial matching: 1 per slot the line holds
      (Otzaria's per-word `TermSetQuery`s); a fuzzy slot scores as above.
    - per-pair `gaps` in either order (`require_ordered` false; no Otzaria
      counterpart): as any order.
    - each phrase alternative (acronyms): its phrase BM25 (1 for one word);
      when the main query is several words anywhere, 1 per word, all
      required (Otzaria builds the alternative in the main query's
      paragraph scope; no positions needed then). Added to the main
      query's score only for lines the main query matches too (a copy of
      the main query is run for that, its walks again: relevance with
      alternatives only).
  - Index data: none added. Tiers and counts need only the postings (both
    flavours); fuzzy BM25 uses term frequencies and field norms (without
    positions there are no frequencies: every frequency reads as 1, as for
    Otzaria's own frequency-less terms); phrases, spans and the fuzzy
    adjacency need positions (adding only frequencies would not serve them:
    about +170 MB, the `.idx` difference of the two full builds). On an
    index without positions those shapes do not fail: the search comes
    back in catalog order (no scores) with the notice
    `relevance_needs_positions` (Rust `SearchResult::notices` / `info`, C
    ABI `se_search_info` JSON `{"notices":[...]}`, Dart `session.info().notices` /
    `SearchInfo.relevanceNeedsPositions`; the Otzaria demo prints it).
  - Deviations (named): the phrase IDF is taken from the slots' typed words
    (Otzaria's from its regex pattern strings, which equal the word for a
    plain word): a constant factor per query, the order inside a query is
    the same. Otzaria's flat-scored degrade path (phrases whose expansions
    pass its ceiling) is not ported: our walks cap instead of failing, so
    every phrase is scored. Otzaria's magic dictionary forms reach the
    engine from the host as `lexical_forms` and score its lexical tier
    (30); `lexical_fuzzy` gives the fuzzy words its lexical query's score
    (see the morphology item). In a vocalized
    search fuzzy words score 1 (Otzaria's vocalized fuzzy is unranked), and a
    fuzzy word at distance 0 scores 1 (Otzaria adds its quote-free
    spelling's BM25). A repeated word is a slot of its own in the count
    (Otzaria merges duplicate words). A one-word query's multi-word
    alternative scores as a phrase (Otzaria's default word-distance scope).
    FtsLib's `max_word_distance` /
    `require_ordered` without a proximity keep the count score (Otzaria
    would build a phrase from its distance). The book filter adds nothing to the score
    (Otzaria's facet clause adds its own BM25). A generation-ordered book
    without a generation follows the catalog order (Otzaria: its book
    number).
  - Cost (full index, release, median of 3 after a warm-up; engine search
    only): word with prefixes, 493,948 hits: 107 ms catalog / 203 ms
    relevance (no positions 104 / 262 ms); phrase gap 0, 15,228 hits: 32 /
    38 ms; any order: 32 / 47 ms; `word~1`, 599,323 hits: 95 / 243 ms; two
    words anywhere: 22 / 30 ms.
- **Expansion cap per request** (issue #5): `max_expanded_terms` on
  `SearchOptions` / `SearchRequest` / the C ABI JSON, C#
  `SearchOptions.MaxExpandedTerms` (demo `TantivySearchOptions.MaxExpandedTerms`),
  Dart `SearchOptions.maxExpandedTerms`. How many index terms one query word
  (walk, wildcard, fuzzy, `%`, regex word, FM-sidecar expansion) may expand
  to. Default 2000 (FtsLib's, parity); any value is used as is; 0 = uncapped.
  ONE cap across all segments: the segments' walks run together (doc counts
  summed), so the kept terms and hits do not depend on the segment layout
  (free on the merged index). The exact typed word and its quote-free twin
  always keep a slot, then shortest first.
- **Truncation flag** (Otzaria's `truncated`): a search reports when any
  of its walks (a word, an alternative, a negative word, the FM-sidecar
  expansions too) hit its expansion cap, so matching
  terms past the cap were not searched. Rust `SearchResult::truncated`,
  C ABI `se_search_info` (`"truncated"`), C# `SearchInfo.Truncated`, Dart
  `SearchInfo.truncated`; both demos print it. Cost: none when no cap is
  hit (tantivy's `MatchedTermsSink::is_truncated`, set by the capped walk;
  only a cap filled exactly at the end of a length level searches depth
  first for one more match, stopping at the first; with none left it may
  visit the rest of the matching subtree).
- **Snippets from the index positions** (`SnippetSession::try_locate_lines`,
  C ABI `se_search_locate_lines`, C# `SearchSession.LocateLines`, Dart
  `SearchSession.locateLines`): hits are given as their LINES, each hit its
  matched line (optionally further lines, each with its `line_id`, plus the
  hit's index in the hits when known). The engine joins the non-empty texts
  by single spaces and, on an index with positions,
  takes the matched words from the postings instead of hashing every word
  of the text. See "Snippets from positions" below. The text-only calls
  (`locate_batch`, `locate_pairs`) stay: an index without positions and
  cross-line pairs use them.
- **C ABI conventions:** objects are opaque handles; strings cross as UTF-8
  pointer + length; errors are `0/-1` status codes with a per-thread
  `se_last_error` (cleared at the start of every call, never seen by
  another thread); hot paths are binary (no JSON). Text the engine hands
  back that may hold any character (`se_reduce_paired_readings`) is
  pointer + `out_len`, freed with `se_bytes_free`, so an embedded NUL
  survives; JSON results stay null-terminated (JSON escapes a NUL).
  **Wire format:** structured data is JSON by default; a host may opt
  in to MessagePack with `se_set_wire_format(1)` (process-wide, once at startup;
  `se_wire_format()` reads it). Then every result documented as JSON is a blob:
  8-byte little-endian length, then rmp-serde MessagePack with the same map keys
  (free with `se_msgpack_free`), and every JSON request (search options /
  request, index options, documents, keys, notes, helper requests) is read as
  MessagePack. Values go straight between the
  Rust types and MessagePack: no JSON text is built or parsed on that path.
  Plain-text results (`se_version`, `se_last_error`,
  `se_index_fm_sidecar_problem`) stay strings. C#: `NativeAbi.UseMessagePack()`
  (dependency-free MessagePack reader / writer, AOT safe); Dart keeps JSON. The
  stored user-documents registry inside `meta.json` is unchanged. Ids
  (`line_id`, `position`, `book_id`, `scope_key`) are u64 in the ABI with
  the domain 0..=i64::MAX (SQLite rowids, C# `long`, Dart `int`): a larger
  value (a negative C# / Dart id) is rejected at ingest; u64::MAX means
  "none" in outputs. `SeBuffer` is three pointer-sized words on every
  target (compile-time assert, 32-bit included). Located marks carry a
  term id into the search's term table; `se_search_take_new_terms` (C#
  `TakeNewTerms`) returns the terms added since the previous call.

### Threading and writers (issue #31)

- **An index object is shared by threads.** Searches, counts, `se_index_reload`,
  info and sidecar checks on one `LineIndex` (C ABI index pointer, C#
  `SeforimIndex`) may run concurrently from any number of threads (Rust:
  `LineIndex: Send + Sync`, asserted in a test). Dart: an isolate opens its own
  `SeforimIndex` (handles do not cross isolates); the async API does so itself.
- **Every other object is one thread at a time:** a writer, a search session
  (`se_search*` result), a cancel token's owner. Use one per thread, or a host
  lock around its calls. Different sessions are independent: each keeps the
  snapshot it started with, whatever other sessions or the writer do.
- **One writer per index directory.** A second writer, on the same handle, on
  another handle opened on the same directory, or in another process, fails at
  open with tantivy's lockfile error: Rust `Error::Tantivy(LockFailure(LockBusy, ..))`,
  the C ABI returns null from `se_writer_open` / `_open_ex` and `se_last_error()`
  holds `Failed to acquire Lockfile: LockBusy. ...` (the message contains
  `LockBusy`), C# `OpenWriter` throws `SeforimEngineException`, Dart `openWriter`
  throws `SeforimEngineException`, both with that message. The first writer is not
  affected; once it is closed (or its process exits) a new writer opens. Tested in
  all four layers.
- **Reader freshness:** a commit, rollback or merge through this handle's writer
  reloads the shared reader before it returns, so the next search on this handle
  sees it (a running search keeps its snapshot). A write through ANOTHER handle or
  process is seen after `se_index_reload` (C# `Reload()`, Dart `reload()`) or a reopen.
- **Search before the commit (refresh):** `se_writer_refresh` (Rust
  `LineWriter::refresh`, C# `LineWriter.Refresh()`, Dart `IndexWriter.refresh()`)
  makes the lines added so far searchable on this handle without committing them,
  so a build is searchable from its first refresh instead of its first commit
  (Lucene's `IndexWriter.getReader`). The queued lines are written to segments
  (tantivy `IndexWriter::flush`, the first half of a commit) and the shared reader
  shows the last commit plus the writer's uncommitted segments
  (`IndexReader::reload_from_writer`); queued deletes apply to the view as the
  commit will apply them. Nothing becomes durable: payload, `meta.json` and the
  resume point are the last commit's, and a rollback, a crash or closing the writer
  without a commit leaves exactly that commit (searches see it again). The view
  lasts until the writer commits, rolls back, merges or closes; `se_index_reload`
  and `se_index_release_memory` keep it. Another handle or process sees commits
  only. Each call cuts a segment per indexing thread: call it at a pace, not per
  line. Refused on a user index (its documents registry is published by the commit).
- **Rollback** drops everything queued since the last commit; searches saw it only
  after a refresh. A crash or kill before a commit loses only the uncommitted queue;
  the last commit stays intact.
- An index with no segment yet (created, nothing committed) answers every search
  with no hits.
- Load behaviour (concurrent searches while a writer commits) is measured by the
  benchmark's load mode (`search_report.py --load`, below).

### Writer resources (issue #19)

Goal: use as much of the machine as possible while it is idle, without the
user ever noticing the build. The writer's **auto mode** (`LineIndex::writer_auto`,
`SE_WRITER_AUTO`, the SDKs' and both demos' default; fixed heap / threads
stay available):

- **The disjoint full build** (the auto writer on a library index): ONE indexing thread at normal priority over the host's
  catalog-ordered feed, so every segment is a contiguous run of positions and
  the segments are disjoint, as FtsLib's FTS5 segments. The writer runs no
  merge policy; after each commit it merges every run of 4 adjacent segments of
  one size level in the background, which tantivy's sorted merge stacks instead
  of a k-way doc-id merge, so the final merge joins about 8 segments. The hosts
  commit every 1,000,000 lines (C# `BuildLines` default, demo
  `--lines-per-commit`, Dart `fullBuildLinesPerCommit`; progress still every
  20,000 lines in C#, every batch in Dart) and feed at normal priority. Memory:
  while the build writer is open the index mappings' pages are dropped from the
  working set every 500 ms (`seforim-engine/src/build_memory.rs`: unix
  `MADV_DONTNEED`, Windows `VirtualUnlock`; the pages stay in the OS file
  cache), the heap goes back to the OS before the final merge and the FM sidecar
  (`malloc_trim` / `HeapCompact`), the budget per thread is capped at 256 MB, and
  the seforim.db scan runs with a 2 MB SQLite cache and no mmap (C#
  `ReadDocumentsWithBookInResultOrder`, Dart `SeforimSqlDb.leanScan`). Measured
  (positions + keep marks, full DB, GitHub runners, identical hits and index
  size): the disjoint build took Windows from 20.08 min to 5.83 min (buildexp run
  46266702608); the memory measures on top of it cut the peak (working set:
  private + shared) from 1,909 MB to 418 MB on Windows and from 2,793 MB to
  557 MB on Linux at the same build time (memexp run 46315698852). Other library
  auto writers (C# `MergeSegments`, Dart `resort`) get the same writer; they only
  merge. An auto writer on a user index keeps the earlier auto mode (threads per
  core in the OS background mode, tantivy's merge policy, no trimmer).
- **Threads (fixed writers, a user index):** a fixed writer takes
  the threads it is given; `SE_WRITER_LOW_PRIORITY` puts them and its merges in
  the OS background mode (tantivy item 6), so the OS throttles CPU, disk and
  memory for us (per-book updates and the background merge). A host thread can
  opt in with `se_thread_background_begin` / `_end` (C#
  `using (BackgroundPriority.Enter())`, Dart `runInBackgroundPriority`; set
  natively, never .NET `Thread.Priority`). Commits, the final merge
  (`merge_all`, an explicit merge) and the FM sidecar build run at normal
  priority: a reader waits for them, and a throttled single-threaded tail
  drags.
- **Memory, event based** (`seforim-engine/src/resources.rs`): one small
  watcher thread per auto writer blocks on the OS signal (about one wakeup
  per second) and moves the writer's live budget in three tiers: under memory
  pressure the minimum (15 MB per thread); while the user is active (no
  pressure) a moderate 64 MB per thread, capped so all threads take at most an
  eighth of the free RAM (never below 15 MB); idle, a quarter of the free RAM
  shared by the threads (at most 256 MB per thread). A worker above a lowered
  budget flushes its segment at its next batch and frees its buffer. The
  moderate value is the knee measured with `writer_resources_bench` (300k
  synthetic lines, 8 threads): 15 MB/thread 0.7-2.2 min and 67-85 segments,
  32 MB 0.4-0.6 min, 64 MB 0.1-0.5 min and 8 segments, 128 MB 0.1-0.2 min;
  peak process memory 160 MB at 15 MB/thread, 320-380 MB at 64 MB (busy machine,
  wide spread).
  The writer reads one atomic per batch, never per line.
  - Windows: `CreateMemoryResourceNotification(LowMemoryResourceNotification)` +
    `WaitForSingleObject` (1 s), `GetLastInputInfo` (input in the last 10 s =
    active; per session), free RAM `GlobalMemoryStatusEx`
    ([1](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-creatememoryresourcenotification),
    [2](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitforsingleobject),
    [3](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getlastinputinfo),
    [4](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-globalmemorystatusex)).
  - Linux / Android: PSI trigger `some 150000 2000000` on `/proc/pressure/memory`
    polled for `POLLPRI` ([doc](https://docs.kernel.org/accounting/psi.html)),
    free RAM `MemAvailable` ([doc](https://man7.org/linux/man-pages/man5/proc_meminfo.5.html));
    no user-activity signal (none is generic).
  - Apple platforms: no watcher yet (the GCD memory-pressure source needs
    blocks from Rust); the budget stays as opened (64 MB per thread).
- Linux: leaving `SCHED_IDLE` needs `RLIMIT_NICE` headroom (often 0), so
  without it the CPU side is `SCHED_BATCH` (reversible, weaker); the idle I/O
  class applies either way.
- Pools (`seforim-engine/src/pools.rs`): `indexing_pool()`, a lazily built rayon pool,
  one thread per core, each worker in the OS background mode for its life (start /
  exit handlers), for the engine's own parallel indexing-side work; a normal-priority
  search pool joins it with issue #24. No indexing-side code is parallel yet (the FM
  sidecar build is single-threaded and runs at normal priority, above).
- Micro benchmark: `cargo run --release -p seforim-engine --example
  writer_resources_bench -- [lines] [rounds]` (auto vs fixed, watcher
  overhead, simulated pressure).

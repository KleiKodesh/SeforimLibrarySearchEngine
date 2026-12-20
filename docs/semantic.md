# Semantic search

[Back to README](../README.md)

Like Otzaria (user's decision): Otzaria's downloaded vector set is the ONLY
copy of the vectors. No conversion, no graph, nothing built on the user's
machine; a search is an exact scan over the set. Crate `seforim-vectors`, used
by `semantic/otzaria-semantic` (`semantic.rs`, the hybrid session in `hybrid.rs`); pure Rust. The host supplies the query
vector (Otzaria's query model) and, when a check needs them, raw rows by line id:
**the engine never runs a model and never reads seforim.db**.

**The set** (`seforim_vectors::set`, a port of the reading half of Otzaria's
`segment_set/{mod,files}.rs`): opened read-only from the directory the host
points to (`open_vectors` / `se_vectors_open`; Otzaria's own
`%APPDATA%\otzaria\vectors` works as is) or one base `.oxv`. `CURRENT` (falling
back to `PREVIOUS`) names `gen-NNNNNN/set.json` (SHA-256 checked), which lists
the segments oldest first: a base or compacted segment, then deltas; per
segment a `.del` bitmap (`OXVDEL1`, CRC-32: slots a later delta tombstoned or
shipped again) and per delta a `.links` table (`OXVLNK1`: the older slot each
foreign record resolves to). Segments are checked against the document (size,
slots, kind, versions) and must share one codec epoch. The search reads it only;
the install and the compaction below write it (locked, with `recover`).
`seforim_vectors::oxv` reads the segments (formats 2 and 3 of
`otzaria-semantic-search` `src/semantic/oxv/`): header and small-section
CRCs, books (slot, extra and foreign ranges), slot keys / hints / windows,
extras (+ `EXTRAS_BY_SLOT`), foreign records, tombstones, occurrence snapshots
(format 3: windows and aliases), and the codecs f32, i8-sym-vec, i8-sym-dim and
rot192-i8i4.

**The scan** (`seforim_vectors::scan` + `kernel`, ports of Otzaria's
`oxv/scan.rs` and `oxv/kernel.rs` step for step): every live slot scored
against the query in exact integer arithmetic: i8 codecs against the query
quantized to 16-bit integers under a no-overflow bound, rot192-i8i4 against
the query rotated ONCE (head i8 x spreads, tail 4-bit x steps, two integer
sums); scalar, AVX2 and NEON kernels compute the same integers, so the
ranking is bit-identical on every CPU. Threads: Otzaria's default (half the
cores, at most 8), equal shares, the calling thread runs the first. Book
filter = slot ranges: the admitted books' primary ranges plus the slots their
extras and foreign records point to. The representative occurrence of each
vector is its cheapest admitted role (window penalty and alias penalty 0.04,
Otzaria's `config/profiles.rs`), taken off before the top k; total order
(score, key, slot); one vector per key; cancellation checked every 1,024 slots
in every thread. Otzaria's `scan_with` (extra named slots) is not ported (no
caller).

**Lines: the lazy resolver** (`semantic/otzaria-semantic/src/semantic_resolver.rs`, a port
of otzaria_search_engine 7.2.0 `semantic_resolver.rs`; plan with Otzaria file:line in
the session notes). A vector's records are (book name, line ordinal, window, anchor):
the name is Otzaria's index `filePath` (`id:<bookId>` for a library book, parsed by the
engine), the ordinal the 0-based Otzaria line of the book. **Opening a set maps nothing**
(Otzaria's `open_semantic_artifact_impl`); each search resolves its own hits through the
index's **`chunk_key` column** (Otzaria's `chunkKey`): at build and per-book update the
host passes each book's raw rows + `line_note` rows (`otzaria_compat::set_book_chunk_keys` /
`se_writer_book_chunk_keys`, before the book's lines) and the engine stores, per line, the
production recipe's key (`chunker::book_column_values` = semantic_keys.rs `column_values`
over Otzaria's line recipe, 0 = not embedded); `chunk_keys.json` records the recipe and the
column is used only under it. `semantic_search` / `se_semantic_search` scans the top `k`
vectors and resolves them as Otzaria's `resolve` does: every record at its hint by the
column; a book where it is not searched once, nearest the hint first; a book's other lines
of the text (`repeats_of`); a hit found in none of its books looked for in one pass over
the whole column (places kept per generation); an alias by its anchor; a window past the
first by the index's **`window_keys` column** (every window past a line's first, written with
`chunk_key` at build: `chunker::window_column_value` = the window key's top 48 bits, the row's
newline piece, the window), so a window hit reads no text and no row is asked of the host;
an index without that column (built before it) recomputes the window from the line's text
within 16 lines. A line's text (no window column, or the Otzaria-compat checks) is read from
its WHOLE book as Otzaria's indexing read it (`chunker::book_lines` over every row + note of
the book: a note placed by an earlier `\n` row, the first row's BOM dropped only when a
`data:` is in the book). **Daas and Pardes vectors** (the index has no keys of their recipes) check every hit by its
text: there a row is prepared alone (`chunker::book_lines_from`, the same text; `row_texts`), so a
search asks first only for the line at each hint (with its 2 neighbours on each side for a
first window), and for the lines within 16 only where the text is not at its hint; a book with
a row of several lines, or whose first row starts with a BOM, is still read whole. These rows
are let go when the search (a hybrid: its session) is done. Caches per generation of the index: books (4,096 / 2M lines), prepared
book texts (4,096 books / 2M lines), the whole-column places (1,024);
books read in parallel (rayon). Then one result per line at its best occurrence (score +
applied penalty - the record's penalty), best first, at most `k`; records resolving to no
line are counted (`unmapped`). **Rows through the host:** the engine never opens SQLite; a
text check returns `need_rows` (every line id of each book it reads, batched by the prefetch)
and the host gives the raw rows + notes (notes JSON: `row` = index in the call, `line_index` =
the database `lineIndex`; `add_semantic_rows` / `se_vectors_add_rows`, hybrid `se_hybrid_add_rows`),
then asks again (a hybrid session keeps its scan meanwhile). **Named deviation (D-lines,
user's decision):** one index entry per seforim.db line (footnotes stay their own lines): a
line holding a newline is several Otzaria lines, so its entry carries one key per piece (the
values equal Otzaria's). An index built before the column (or by a host that sets no keys)
resolves nothing: rebuild it.
**Otzaria-compat option** (`otzaria_compat` of the semantic / hybrid options, Dart
`otzariaCompat`; OFF by default, the Otzaria host turns it on so Otzaria's behaviour is
unchanged): Otzaria 7.2.0's handling of a library that changed since the index or the vector
set was built, ported from `semantic_resolver.rs` / `semantic_moves.rs`: a column hit is held to
the key recomputed from its current text (`verified`, dropped lines counted as `unverified`,
hybrid notes them in `fallback_reason`); searches are planned (filtered: the admitted books'
arrivals, the `unreached` vectors weighed beside the scan, `SegmentSet::scan_with` = Otzaria's
`scan_with`; unfiltered: every book's arrivals, at most 200,000; plans kept per view and filter,
16 filters; decision a: a filter is the sorted book id list; b: a book's postings are (segment,
deletes) from the `book_id` runs; c: user-index documents (PDFs included) are never planned);
without the column a book's other lines of a text come by `line_hash`, pruned by the key's span
(`KeySpan`); a window whose parent moved to another book is found by one pass
(`moved_places`); a hit whose current text is not the text it was indexed from is marked
`stale` (`line_check` then `line_hash`, Otzaria's `TextStatus::Stale`; counted as `stale`).
Every book it reads comes from the host (`need_rows`). The texts read are kept until the index
generation changes or the host calls `se_vectors_library_changed` / Dart
`semanticLibraryChanged` (after every write to its database; decision d). User's note: these
slow search down and solve staleness that belongs to the update logic, not the search engine.
Open: Otzaria also marks a stale LEXICAL hit (its text status per hydrated row); with the
option the engine marks semantic hits only.
**Line and text hashes** (Otzaria's `lineHash` / `textHash`): the same call stores each
Otzaria line's `line_hash` (search_engine.rs `line_dedup_hash`, `chunker::line_dedup_hash`:
Hebrew letters + alphanumerics, 0 under 12 Hebrew letters), its `line_check` (Otzaria's
`lineCheck`: CRC-32 of the line as the indexing path prepared it, `chunker::line_check`; what the
Otzaria-compat stale check compares the current text with) and the book's `text_hash`
(`libraryBookContentFingerprint` of its rows + notes) on every line; a line added without
book rows (a user document, a host that sets no keys) hashes its own text. Identical-text
grouping keys on it (`otzaria_compat::line_hashes` / `se_index_line_hashes`, Dart
`lineHashes`): no text is read (user's note: this grouping should not exist; kept so the
Otzaria host behaves as Otzaria).
`se_oxv_info` lists one segment's books and line counts; `se_oxv_expand`
unpacks a downloaded `.oxv.zst`. Measured locally (read-only, 4 threads,
warm, 12 queries; first query cold ~2.5 s): Otzaria's installed v36 rot set
(10,043,833 slots) ~400 ms per query; the QA491 v37 i8 base ~240 ms.

**Hybrid** (`SemanticIndex::hybrid` over `otzaria_semantic::hybrid::hybrid_session` / `se_hybrid_open`, `se_hybrid_page`,
`se_hybrid_window`, `se_hybrid_add_texts`, `se_hybrid_close`): Otzaria's hybrid search session
(otzaria_search_engine 5babbce, `api/search_engine.rs`) with Otzaria's fusion
(`otzaria-semantic-search`: `hybrid/fusion.rs`, `ranking.rs`,
`hybrid/coordinator.rs::fuse_candidates`, `config/profiles.rs`). Results come in
pages; to serve a page the session fuses a candidate window of both sides, the
window growing as Otzaria's (`max(2 * (offset + limit) + 1, 2 * window)`, at most
10,000) until it holds one result past the page or nothing more can come (both
sides returned less than asked and the fusion fit the window); each window's new
results are appended in fused order, earlier ones keep their place. The lexical
side is Otzaria's (`semantic_exact_lexical_candidates`): its smart exact query
(`build_smart_exact_query`, `cross_line = false`: no cross-line variant) over the
whole index with the book filter, the best `window` lines by BM25
(`TopDocs::order_by_score`, ties in doc order): each word as its spellings
(`spelling_terms`: the word with quotes inserted, and, for a placeholder spelling
of the divine name, the full spelling too, `smart_query::alternative`; a quoted
word verbatim); one word = one term over its spellings (doc frequencies summed,
term frequency 1); several words = the exact phrase (slop 0), up to 16 spelling
combinations a union of phrases (BM25 summed), more: one phrase over every word's
spellings. On an index without positions (user's decision) a phrase is counted
from the line texts (the scanner's word positions): the page step returns the
lines holding every word (`need_texts`), the host gives their stored content
(`se_hybrid_add_texts`), and their phrase BM25 equals the positions index's. The
semantic side is Otzaria's coordinator (`hybrid/coordinator.rs` `prepare_with`):
the exact scan of `semantic_top_k` = `ceil(window x candidate_window_multiplier)`
vectors (multiplier clamped 1..10, at most 10,000), every line they resolve to;
then, with a foundational share, a second scan of `ceil(top_k x share)` over the
foundational books (the host's base books, Otzaria's `/base` facet; skipped when
the book filter is foundational only: named mapping of Otzaria's skip when the
filter's facets name `/base`) whose lines the main scan lacked are
appended; an exact query (requested alpha 1, e.g. a quoted phrase) skips the
semantic side. The window is exhausted when the lexical side returned less than
`window`, the main scan filled less than `top_k` and the fusion fit the window.
Fusion is Otzaria's `fuse_candidates` with its `RankingProfile` (all fields; the
default = otzaria_search_engine's `SemanticRankingOptions::defaults`: RRF k 60,
semantic threshold 0.55, window multiplier 2, foundational bonus 0.002, share
0.5; presets Fast / Balanced / Best): Weighted = alpha x `bm25 / (k + bm25)` +
(1 - alpha) x thresholded `(cos + 1) / 2` + the agreement bonus when both found
the line; Adaptive = the same with BM25 min-max normalized when its best score
is over `2k`; RRF = `1 / (k + rank)` per list, a semantic line under the
threshold left out in a hybrid search; the foundational bonus in every
strategy; weighted only: phrase-match and rare-term bonuses (read off the line
text the host gives, tags removed: named deviation, Otzaria reads its index's
stored plain text, so entities or marks can make `contains` differ), the section-coverage bonus (lines sharing a
book section) and the duplicate penalty (equal texts, FNV hash of the plain
text where Otzaria reads its index's line hash); alpha = the override or
Otzaria's query-type table over the canonical (placeholder name spelled out),
normalized query; the mode that ran: no semantic side = lexical only, alpha 1.
Order: fused score, foundational first, the semantic list's order, line id. The
metadata ranker adds 0 (its primary-source keywords never match a library
book's `id:<n>` path, and its era / category signals read query facets a
book-id filter has none of).

Options and response (otzaria_search_engine 7.2.0 `search_semantic` /
`expand_semantic_session`, defaults unchanged): `retrieval` = Otzaria's
`SemanticRetrievalMode`: `hybrid` (default), `semantic_only` (the lexical
candidates discarded, the lexical side only counted, once a session) or
`lexical_only` (no vector scan); the mode that ran follows the coordinator's
`fuse` (a hybrid search whose semantic side failed or was skipped runs lexical
only, alpha 1; semantic only, alpha 0). `lexical_mode` `exact` (default) or
`fuzzy` with `fuzzy_max_distance` 0, 1 or 2 (Otzaria's `build_smart_fuzzy_query`;
distance 0 is Otzaria's smart search: each word exact, quotes zero-width, or its
quote-free form (the word option `fuzzy_distance` 0), scored as Otzaria's
distance-0 token clause (constant 1 on the automaton's own terms plus the
quote-free form's BM25 over its spellings) and the
typed words' adjacency boost:
every word of the query, quoted ones included, a fuzzy word, a placeholder
spelling of the divine name also its full spelling, each quoted phrase also
literal and adjacent; run once as the engine's own search in relevance order,
whose score is Otzaria's fuzzy-mode score, ranked by score then catalog order;
an index without positions decides a phrase, and at distance 0 the adjacency
boost of several words (tantivy's phrase scorer run on the line's own word
positions), from the line texts, asked with `need_texts`); a query that is one quotation covering every word runs exact
(`whole_query_quoted`). `match_nikud` / `match_teamim` apply to every lexical
candidate and count (exact: each word's spellings are the terms its vocalized
walk matches, typed marks required, other marks free, only the lines carrying a
mark; fuzzy: the engine's vocalized fuzzy words; a keep_marks index is
required). Each hit carries `matched_window` (the semantic match's window, bit
31 = through a neighbour's vector, for the passage highlights) and
`section_id`. The page reports Otzaria's response fields: `lexical_total`,
`lexical_truncated` (an expansion cap was hit), `total_count` (the last
window's fused candidates), `counts_are_exact`, `requested_mode`,
`executed_mode`, `semantic_available`, `fallback_reason` (the semantic side's
failure, then the notes: stale results dropped, window capped at 10,000),
`fallback_kind` (`not_configured` / `query_failed`),
`candidate_window_truncated` and `stale_dropped` (semantic lines the index no
longer holds: dropped and counted, as Otzaria's stale primaries). An empty
query vector with a set open is a failed semantic side; no vector set open is
Otzaria's `semantic_lexical_fallback_response`: the lexical side's ranked
lines paged directly, fused = 1 / (rank on the page + 1), no lexical or
semantic score, exact counts (semantic only: no result, the lexical count).
`HybridSession::window` / `se_hybrid_window` / Dart `HybridSession.window`
return one fused window (every result up to the window, stale lines left out
and counted per window, `lexical_done`, `semantic_done`, `fused_count`) apart
from the pages; a session serves either windows or pages, not both.

Otzaria 7.6.1's session additions (ABI 60): option `lexical_count` (default true; false lets a
semantic-only session skip its lexical count, meta `lexical_count_skipped`, `lexical_total` 0, also
in the fallback, as `search_semantic_with_lexical_count`); votes: `se_hybrid_set_vector` /
`HybridSession::set_vector` / Dart `HybridSession.setVector` give the session the query moved by
the votes (`se_semantic_moved_query` / `fusion::moved_query` / Dart `movedQuery`: Otzaria's Rocchio,
query + 1.0 x mean relevant - 0.3 x mean irrelevant, each at unit length); results a page served
keep their places, the rest are ranked again at the fused window first (Otzaria's `revote`).
Dart `SemanticArtifact.votedQuery(query, votes)` embeds the voted lines' texts as passages, as
Otzaria's `voted_query_vector`; Dart `SemanticSessions` pages by string session id (one session per
id, `end(id)` = `endSemanticSession`). Otzaria's `semanticNearest`: `se_semantic_nearest` /
`SemanticIndex::semantic_nearest` (`otzaria_semantic::nearest`) / Dart
`SeforimIndex.semanticNearestVectors` and `SemanticArtifact.semanticNearest` (text points embedded
by the artifact's model, as a query or a passage): 1-64 points, `top_k` 1-2000 per point, `books`
(Otzaria's facets / book paths resolved by the host; empty refused), `exclude` spans (host line
ids), `min_score`, pool `best` (each vector once, scored for every point, best `max_candidates`
1-5000 kept, `rescore` = every point's score) or `per_point`; `unresolved`, `truncated`; on a
worker `SearchWorker.semanticNearest`.

ABI 62 (Otzaria 7.6.1, rest of `searchSemanticWithLexicalCount`): hybrid option `grouping`
(`same_section` / `identical_text`: groups of the whole fused list, cut to the window; a hit
carries `merged_count` and up to 10 `merged` lines; identical text from the index `line_hash`
column, else the line texts), `order` (`catalogue` / `generation` with `book_ranks`: the whole set
collected, then ordered by book rank, book, line), `metadata_bonus` per book (Otzaria's metadata
ranker; Dart `otzariaMetadataSignal`), `se_hybrid_set_lexical_count` (a later page turns the
count on). Dart backend: `facets` through the host's `facetBooks`, `bookRanks`, `bookMetadata`;
Otzaria's vote-embedding cache (256 per artifact).

ABI 63 (Otzaria 7.6.1 `SemanticSearchResponse` counts and timings): hybrid page / window meta
`group_count` (under `grouping` the groups of the last fused window, `total_count` then their
lines; null without grouping; the grouped lexical fallback's groups) and `timings` (Otzaria's
`SemanticTimings` of the page: `expansions`, `lexical_ms`, `semantic_ms`, `scan_ms`, `fuse_ms`,
`hydrate_ms`, `page_ms`, `total_ms`; `embed_ms` / `resolve_ms` null, the host embeds; absent in the
fallback without a vector set). Dart `HybridMeta.groupCount` / `.timings` (`HybridTimings`); the
Otzaria backend adds its query embedding and display reading and takes `segment` (the line's
index in its book) from the host's `SemanticResultDisplay.segment`. C# binds none.

Host work, and how the host reproduces it: Otzaria's result grouping (same
section / identical text, merged siblings, the session's admits and take) and
the snippet painting stay in the host. Grouping counts Otzaria's window in
groups, so a grouping host drives `window` itself: it grows the window as
Otzaria does (`max(2 * (offset + limit) + 1, 2 * window)`), groups each window's
hits in fused order by (book, `section_id`) or by its own hash of the line's
plain text (the representative is the first, the rest its siblings), admits a
group only when neither its key nor its line is held yet, and stops when
`(lexical_done && semantic_done && groups <= window)` or the window is 10,000.
Painting uses the index-highlight matchers (`se_matcher_open` kinds
`index_smart` / `index_fuzzy`) on the line text, and the passage highlights
with `matched_window`. The per-line text status (a line whose stored text is
unavailable) needs the line text from SQLite: host knowledge. Named
deviations: the fallback's exact search has no cross-line variant (Otzaria's
fallback search passes `cross_line = true`); vocalized exact BM25 reads the
text field's statistics (Otzaria's `textVocalized` field holds only the
vocalized lines); a fuzzy query mixing a quoted phrase or a placeholder
spelling scores by the engine's relevance shape for those slots; a fuzzy query
of several words above distance 0 on an index without positions is refused (its
exact tier's BM25 reads term frequencies, which that index does not keep);
the fuzzy search runs once when the session opens (not cancellable); no
"unverified" note (column hits are not re-checked from the text by default); no session cache, so no `session_restarted` and no
retry of a failed session at offset 0 (the host reopens the session); the
fallback's `more` counts lines (a grouping host recomputes it over its
groups); no `Disabled` executed mode (meta is only reported after a window);
no `latency_ms`, and Otzaria's `truncated` is `lexical_truncated`.

**Text check (`seforim_vectors::chunker`).** A port of Otzaria's check that a
line's text is still the one its vector was built from: `book_lines` builds
a book's lines from its raw seforim.db rows (`lineIndex, id` order) and
`line_note` rows exactly as Otzaria indexes them (footnote bodies put back,
`data:` URIs removed, rows joined and split on `\n`, so a row holding a
newline is several lines: each line keeps its row and sub-line;
`normalize_text_for_indexing`; a line starting `<h` opens a section), the
`Chunker` computes each line's embedded text and SHA-256 chunk key (Meivin
round 2 recipe: short lines with neighbour context within the section,
windows of long lines; families qa491 / qa491-windows / pardes / daas by
`chunking_identity`, Otzaria's `keyed_chunkings`; pardes = embedding text 3, no
passage prefix, with pardes-clean-1 on every window; daas = complete windows
(chunking version 3), embedding text 3, daas-clean-1), and `verify` / `holds` / `locate` (within 16 lines,
Otzaria's `RECOMPUTE_REACH`) compare a stored key at its width (16 bytes in
format 2, 8 in format 3). On 53 books of the v37 release vs seforim.db v37:
63,730 of 63,730 records match. Not wired to the C ABI / hosts yet.

**Installing a vector set (Dart `vector_set.dart`).** Release lookup and
download (GitHub releases, release naming, the base / delta chain choice, the
model, ONNX Runtime and lexical.db downloads) are host APP work, not this
library's: Otzaria keeps its own downloaders and hands each downloaded,
expanded (`expandOxv`) segment and its manifest to the engine's install.

The install is `seforim-vectors::install` (C ABI `se_vectors_install`, Dart
`installVectorSegment`), a port of the sidecar's
`install_package`: lock (`.lock`), manifest checks (format, segment id, the
published SHA-256 when given), size and SHA-256 of the segment, its header
against the manifest (`check_header`: id, identity digest, codec epoch, codec,
format, kind and versions, counts, release tag) and every 1 MiB block CRC
(`verify_blocks`); a delta must be of the set's identity digest and codec epoch
and start at its library version (an older one reports `already_applied`); its
tombstones and the keys it ships again mark older slots dead, its foreign
records link to the live older slot holding their key (`NewGeneration::push`).
The new generation is written as the sidecar writes it: `segments/<id>.oxv` +
`<id>.package.json`, `gen-NNNNNN/set.json` (the sidecar's `SetDocument`
fields), a `.del` bitmap (`OXVDEL1`, CRC-32) per segment and a `.links` table
(`OXVLNK1`) per delta, `PREVIOUS` (the generation it was built on, when a host
can fall back to it: `falls_back_to`), `CURRENT` (`set_sha256` of set.json),
then the garbage of generations and segments neither pointer names. The set
reader (`SegmentSet::open`) opens the result; the real installed Otzaria
segments pass `se_oxv_verify` against their own `package.json`, including
both digests. Also ported: `recover` before every install (a crash's `staging/`,
temporary pointer files and unnamed generations go), the directory flushes
(`sync_dir`, Unix only, as in the sidecar), a failed commit moving the segment
back to `incoming/`, and the identity digest (`otzaria-vector-identity-v1`, the
15 identity fields) and package digest (`otzaria-artifact-digest-v2`)
recomputed from the manifest and checked, an identity value of the wrong JSON
type refused (a number written as text, as the sidecar's typed identity does),
the expected model identity (`InstallExpectation`: the query model's model.json,
`se_vectors_install` `model_json` / Dart `expectedModelJson`, the host passes its query model's model.json:
each model field it names must be equal, its query packages accepted by the
release), and cancellation (a cancel token, ABI 18: checked between blocks,
hashed 1 MiB chunks and slot ranges; a cancelled install changes nothing the set
names and `recover` clears what it staged). The report's `needs_compaction` (ABI 20)
is the sidecar's default `CompactionPolicy`: more than 4 segments, deltas over 20 % of
the base's bytes, or over 5 % of the slots dead. A refusal is tagged with its kind
(`vector install [<kind>]: ...`; Dart `vectorInstallErrorKind`), classified as
otzaria_search_engine's `semantic_errors.rs` classifies the sidecar's: `corrupt` (block
CRC, header vs manifest, size / SHA-256, digests, a file that is not a segment),
`incompatible` (format version, a delta that does not apply, another identity or query
model, a segment id taken by other bytes), `not_published`, `busy` (the set's lock),
`no_space`, `invalid` (a bad model.json), `internal`. The Dart install
runs on a `SearchWorker` isolate when the writer is given one
(`VectorSetWriter(dir, worker: w)`, `SearchWorker.installVectorSegment` /
`verifyOxv`), else on the calling isolate. `VectorSetWriter(native: false)` (Dart) keeps a
pure-Dart install of a base for hosts without the native library.

**Compaction** (`seforim_vectors::install::compact`, C ABI `se_vectors_compact`, ABI 23;
Dart `compactVectorSet` / `SearchWorker.compactVectorSet`) is the sidecar's
`segment_set::compact` step for step, with the segment writer it needs
(`seforim_vectors::writer`, a port of `oxv/writer.rs` and the header / directory encoding
of `format.rs`): the sidecar's `CompactionPolicy` (JSON, defaults: more than 4 segments,
deltas over 20 % of the base, over 5 % dead, 1.15 x the output free, `force`); every block
of every source verified first; the live slots by key (newest segment first); records
book by book from `book_occurrences` (newest snapshot per key replaces older locations);
slots assigned in book order, later books as extras, windows minimised, alias rows kept
only with their vector; book source hashes carried; vectors copied byte for byte into a
`compacted` segment (format and codec epoch of the set; id = the sidecar's
`compacted_segment_id` over the header and every section's SHA-256, so the same
compaction gives the same file); a sample of 1000 slots compared with its sources; one
generation committed (`PREVIOUS` = the old one, garbage collected); cancellable (a
cancelled or failed compaction leaves the set as it was). Re-anchoring on the live index
is the sidecar's `LiveKeySource`, Otzaria's `live_library_version`: the host feeds its live
library book by book (`se_live_keys_open(dir, library_version)` + `se_live_keys_add_book_rows`
per book, raw rows + notes, ABI 31; Dart `VectorLiveKeys`, `compactVectorSet(live:)`): each
line's window-0 key at the set's recipe (`HostLiveKeys`, what Otzaria's chunk-key column
holds; our index keeps no chunk keys: bare minimum). When it holds the set's library version
every record is re-anchored on the live line holding its text and records whose book no
longer holds it are pruned; without it (null, another version) records are kept as they are.
Named deviation: a source block that fails its CRC refuses the compaction (`corrupt`)
without writing the sidecar's condemnation verdict (this crate's set has no verdicts).

**Passage highlights, coverage, status (issue #18).** Otzaria's
`semanticPassageHighlights` (otzaria_search_engine 7.2.0 `semantic_highlight.rs` +
`passage_highlight`) with the model in the host: `otzaria_semantic::semantic_highlight`
cuts the text into clauses (after `. : ; ? !` sof-pasuq and comma, before `(`, after `)` and
dashes; short parts merged; a part over 20 words cut into windows of 14 every 10; a line of
at most 12 words or one clause has none), spends the call's 48 clauses in order (6 per line,
a line with more chosen by the words it shares with the query: its index tokens, their
alternatives and quote-free forms, plus the host dictionary's `forms`), and after the host's
embeddings marks the nearest clause (f64 cosine, first on a tie) widened to query words
within 3 words of its edge, cut to 800 bytes around it, escaped as htmlescape's
`encode_minimal`, ellipses where cut. The text marked is the hit's embedded window
(`Chunker::display_window_text`: a short line's section context, up to the production
recipe's 2 lines each side in its section, none when a section the walk reads is missing,
as Otzaria's `context_window`; a long line's window past the first). C ABI
`se_passage_plan` / `se_passage_mark` (ABI 28); Dart
`planPassageHighlights` / `markPassageHighlights` and `semanticPassageHighlights(query,
targets, embedder, {passageEmbedder})` (embeds the canonical query once and the chosen
clauses with `passageEmbedder` (the family's FP32 passage model, as Otzaria's
`embed_passages`) or else `embedder`). Named deviations: no highlight cache in the engine (the
host may keep one), no inline-note markup (our notes are their own lines), no per-call
cancellation (the host stops between its calls). Tests: the old engine's own unit tests,
verbatim. `semanticVectorsInfo` = `se_vectors_dir_info` / Dart `readVectorsDirInfo`
(segment_set::info from set.json alone: CURRENT, else PREVIOUS when CURRENT does not read
or a scrub's `.corrupt` verdict condemns it; a version-1 artifact refused; the default
compaction policy's flag). `semanticCoverage` = `se_vectors_coverage_open` (as otzaria_search_engine 7.6.1: the key
of every live slot of the generation the set serves, a slot a later delta deleted covering
nothing, and the own key of every alias row whose vector's key is live) + `_add_book` per live book (the host's lines and one section per
line, required as Otzaria's `sectionId`: the heading count, `BookLine::section`; each line's
key with the set's recipe; a recipe this build lacks is refused `incompatible`)
+ `_result` / Dart `VectorCoverageCounter`
(Otzaria's recompute path, no chunk-key column); `se_vectors_coverage_add_book_rows` / Dart
`addBookRows` takes a book's raw rows + notes instead and rebuilds its lines in the engine
(`chunker::book_lines`, ABI 31). A book's lines as Otzaria indexes them (rows split at
newlines, notes put back, heading-count sections) = `se_vectors_book_lines` / Dart
`vectorBookLines`: the host reads a short hit's context from them. The embedded window text
Otzaria shows in place of a hit's line (`embedded_window_texts`: a short line's section
context, a long line's matched window past its first) = `se_passage_window_texts` / Dart
`passageWindowTexts` (null where the line itself is shown). `semanticCoveredBooks` (ABI 61)
= the same count with each book fed under its name (Otzaria: the index `filePath`; coverage
book JSON `name`, `se_vectors_coverage_add_named_book_rows`; Dart `addBook(filePath:)`,
`addBookRows(rows, notes, filePath)`), read with `se_vectors_covered_books` / Dart
`coveredBooks()` or `semanticCoveredBooks(vectorsDir, (counter) {...})`: `file_paths` (the
covered named books, sorted, distinct; a copy of a covered text under another name is covered
too), `set_key` (Otzaria's cache key: identity digest, then `:<sha256>/<dead slots>` per
segment of the generation read: changes with an install, a compaction or a fallback, not with
retiring `PREVIOUS`; the host recomputes after its library changes too), `generation`,
`vectors_library_version`, `recovered_from_previous`; `se_vectors_dir_info` / Dart
`VectorsDirInfo.setKey` gives the same key from set.json alone (Otzaria's app
`coveredBooksStamp`). `retirePreviousSemanticGeneration` /
`retirePreviousOpenedSemanticGeneration` = `se_vectors_retire_previous(dir, opened_generation,
token)` (`seforim_vectors::install::retire`): under the set's lock, waited for up to a second
as Otzaria's `SET_LOCK_WAIT`, `CURRENT` opened and every block verified, then `PREVIOUS` and
the files only it named removed; report `generation`, `retired`, `retired_generation`,
`bytes_freed`; refusals change nothing: `missing`, `corrupt` (the live generation does not
open: the fallback is kept), `busy`, cancelled; with `opened_generation` >= 0 only when
`CURRENT` is that generation. Dart `retirePreviousVectorGeneration(dir)` and, on an index,
`retirePreviousSemanticGeneration(dir)` (the index, when it served the fallback, opens the
live generation) and `retirePreviousOpenedSemanticGeneration(dir)`
(`SemanticNotConfiguredException` when the index serves no set there). `semanticStatus` =
Dart `SemanticStatus.of(vectorInfo, modelLoaded:)` (Otzaria's status of a session over an
installed set, library version / segments / compaction flag from the open generation;
`notConfigured` without one), on an index `index.semanticStatus()` (`modelLoaded` = an
artifact of `openSemanticArtifact` is open); `disableSemantic()` closes the artifact's model
and the set (files untouched). One artifact per index, as Otzaria's one session per engine:
`openSemanticArtifact` again with the same inputs (vectors, model, identity, ONNX Runtime path)
returns it, other inputs throw `SemanticSessionConflictException` (the backend's `open`:
`sessionConflict`, the open session kept; every result list ends, as Otzaria's open; a refused
open leaves the status `notConfigured`). `compactSemanticVectors(dir, policy:, live:, cancel:)` on
an index = `compactVectorSet`, the index then following the set onto the compacted
generation; a policy out of range (a ratio not a finite number from 0, a free-space factor
under 1) is refused `invalid` naming `policy.<option>`, as Otzaria's.
`verifySemanticVectors` (ABI 65) = `se_vectors_verify(dir, token)`
(`seforim_vectors::install::scrub`, the sidecar's `segment_set::scrub`): every block of every
segment of the generation the set opens checked against its CRC; report `generation`,
`segments`, `bytes_checked`, `elapsed_ms`, `superseded`. A segment that fails is condemned by a
verdict `segments/<id>.corrupt` (Otzaria's format: the SHA-256 of the bytes that failed and the
reason), so every later open, dir info and install passes its generation over (the set serves
`PREVIOUS`, or does not open), until an install (or a compaction) writes or keeps the segment's
bytes and settles the verdict as Otzaria's `settle_verdict`; a compaction condemns a damaged
source the same way. `superseded` (an install replaced the failing bytes meanwhile; nothing
condemned) is Otzaria's `VectorsBusy`. Dart `verifyVectorSet(dir, cancel:)` /
`index.verifySemanticVectors(dir)` (`SemanticVectorsVerification`; `busy` for superseded) and
the backend's `verifyVectors`; the backend's `coveredBooksStamp` is null while the set serves
its fallback, as Otzaria's adapter.

**Query embedding (Dart package).** The Meivin model stays in the host, never in
the engine: `package:seforim_search` exports `MeivinEmbedder` (ONNX Runtime C API
through dart:ffi, synchronous, one per isolate; `unorm_dart` for NFKC) and its
`MeivinTokenizer`; the demo uses it. API: `MeivinEmbedder.open(modelDir, ortLibrary,
{threads, graphFile})` reads Otzaria's model folder (`model.json`: dims,
`query_max_tokens` / `max_tokens`, `embedding_text_version` 1 / 2 / 3;
`normalization_version` 1 = as supplied or 2 = Otzaria's pardes-clean-1, ported step for
step as `meivinPardesClean`: tags to spaces, entities of at most 8 bytes decoded, whitespace
folded, geresh / gershayim to ASCII quotes; applied to queries and passages before the role
prefix, tested on the sidecar's own reference cases), `MeivinEmbedder.load(modelPath:, tokenizerPath:,
ortLibrary:, dims:, maxTokens:, ...)` takes explicit paths; `embedQuery(q)`,
`embedQueries(list)`, `embedPassages(list)` (each text its own `[1, len]` run, never
batched, as Otzaria), `embedTokens(ids)`, `dispose()`. A query empty after trimming
throws (Otzaria's `query_input`). The L2 normalization is Otzaria's `l2_normalize`
in f32 step for step (`meivinL2Normalize`). Otzaria's recipe: `"[QUERY] " + query.trim()`
(Rust `str::trim`: U+FEFF is kept), the model's
`tokenizer.json` (a Unigram tokenizer in each demo: added tokens, normalizer
rules from the JSON, Metaspace, `[CLS] .. [SEP]`, right truncation to
`query_max_tokens`), `input_ids` + `attention_mask` int64 (`token_type_ids`
zeros only when declared), first output, L2-normalized. The tokenizer gives
Otzaria's golden token ids on all 41 golden cases. Tests (`dart/seforim_search/test/meivin_*`): the tokenizer on a tiny
fixture + the golden ids, the f32 normalization, the recipes; with the installed model
and onnxruntime (`OTZARIA_ONNX_RUNTIME`) every golden query's ids and a vector close to
the fp32 reference (the installed graph is int8); every golden vector within 1e-5 only with
`OTZARIA_TEST_ONNX_MODEL` = the reference fp32 graph (else skipped). Demo command (Dart): `semantic-search <index> --vectors <set dir or
.oxv> --db <seforim.db> --model <dir> (--line N | --lines a,b | --query text)
[--k] [--books] [--threads] [--hybrid] [--repeat]`: maps the set's `id:N` books
through seforim.db with the text check (rows + `line_note`; `--no-verify` =
the unchecked mapping, `--chunking-identity N`, default the model's
`model.json`), then prints open time, mapping + verify time and the
verified / moved / unverified counts, per query the embed and search latency and the top hits, the
mean / p95 search latency and the peak working set.
`semantic-verify <scratch index> --vectors <set> [--chunking-identity N] [--report N]` runs
the text check alone and lists the books with the most unverified records. The
host reads note bodies with the DB's codec (zstd frames, like line content):
read as raw bytes they failed the check of about 10% of the full library's
records (every book with footnotes). Rows go as stored (`bookRawRows`: a
TEXT row's own bytes, a leading BOM kept as Otzaria reads it); on the full
library 28 (i8) and 58 (rot) records stayed unverified before that last fix.

**Full-library latency on CI.** `.github/workflows/vectors.yml` (manual)
downloads a vector release per codec (the QA491 i8 release and a rot release),
expands it, opens it as a single base `.oxv` with the Dart demo (`--native` the
workspace build, `--ort` onnxruntime.dll 1.28.0 from its NuGet package), maps the full
seforim.db with the text check (totals printed) and runs `semantic-search --lines a,b,..`
(each line's text as a query, Otzaria's thread default): own-line rank, mean / p95
latency, memory; then a hybrid sample. The per-book report of the old C# `semantic-verify`
is not run (the Dart demo prints the totals only).

**Hosts.** Dart: `SemanticIndex`
extension (`openVectors`, `closeVectors`, `addSemanticRows`,
`vectorInfo`, `semanticSearch`, `hybridSession` -> `HybridSession.page` / `window`,
`addTexts`); the vector calls also on `SearchWorker`.

**Hybrid search and the query model on the worker (Dart).** `SearchWorker` serves the
hybrid session and the embedders on its isolate, where the index and the vector set
live (the synchronous `HybridSession` / `MeivinEmbedder` stay for single-isolate
hosts). `hybridSession(query, {vector, options, texts})` -> `AsyncHybridSession`
(`page(offset, limit, {texts, cancel})`, `window(n, {texts, cancel})`, `addTexts`,
`close`); with no `vector` the worker embeds the query with its loaded embedder (none
loaded, a query with no text, or `lexicalOnly` = the lexical side alone). Texts on an
index without positions: the worker answers a step that needs texts with the line ids;
the calling isolate asks its `HybridTexts` provider (the call's, else the session's),
sends them back and repeats the step, so the texts come from the host's own database and
the worker never waits on the host. Cancellation: the existing `SearchCancelToken`
(flag set from the calling isolate). Embedders: `loadEmbedder(modelDir, ortLibrary,
{threads, graphFile, passageModelDir, passageGraphFile})` (the passage model optional),
`unloadEmbedder`, `hasEmbedder`, `embedQuery`, `embedQueries`, `embedPassages` (the
passage model when loaded), `semanticPassageHighlights` (plan, embed and mark on the
worker). `SeforimLibrary` in its ready-made style: `openVectors`, `loadEmbedder`,
`embedQuery`, `hybridSearch(query, {options})` (one call: the worker's embedder and
vector set, texts read from the data source and the user index) and
`passageHighlights`. Tests: `dart/seforim_search/test/async_hybrid_test.dart`.

**Native build.** Pure Rust (the usearch C++ library, its HNSW sidecar, the
f16 store, the `.oxv` import and the Windows static C runtime it needed are
gone); AVX2 is chosen at run time, NEON is the aarch64 baseline.

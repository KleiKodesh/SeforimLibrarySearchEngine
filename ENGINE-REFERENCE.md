# Seforim search engine: engine reference

The technical reference of the engine: what the index stores, how it works, every part, each
feature, and the measured parity with FtsLib. Introduction and roadmap: [README.md](README.md);
governing design: [CAPABILITIES.md](CAPABILITIES.md); use cases and gaps: [USE-CASES.md](USE-CASES.md); measured numbers:
[BENCHMARK-RESULTS.md](BENCHMARK-RESULTS.md); rules: [CONTRIBUTING.md](CONTRIBUTING.md).

## What the index stores (the bare minimum; the text stays in seforim.db)

The engine always works **together with the seforim.db SQLite database**, so
the index stores only what the engine itself needs:

- the postings (with freqs/positions only when the index is built with
  positions, for span/slop queries)
- `line_id`, the catalog `position`, and `book_id` (kept for **filtered
  search by book**)
- on an index built with `keep_marks` only: a `marked` flag on the lines
  that carry a nikud / ta'am mark (one term; Otzaria's vocalized search
  sees only those lines, so the engine filters by it)
- small per-line fast fields, read only when their option is used
  (user's decision): the line's **content edges** `line_first` /
  `line_last` (position + 1 of its first / last content word, skipping a
  leading or trailing enumerator such as `(x)`, `{x}`, `(49)`: Otzaria's
  `lineFirst` / `lineLast`; 0 = no content word; cross-line matching; the
  engine computes them with the scanner that numbers the positions), its
  **line flags** (bit 0: no phrase continues into or out of the line, the
  host sets it for headings; bits 1 / 2: the line starts / ends with an
  enumerator; bit 3: the line holds a word too long to be a term, so a line
  regex always reads it) and its **section key** (same-section scope:
  a u64 the host supplies per line; the C# and Dart packages compute
  Otzaria's section, a new section at each heading line, keyed by the line id
  of the section's opening line)

Nothing else: no text, and no data the host can read from SQLite by line id.
Grouping, sections, line index, references, neighbour lines and the like are
done by the **host** with SQLite on the returned line ids (one indexed
`IN (...)` query per batch). This applies to the C# and Dart hosts alike, and
any similar future need follows the same rule.

## The host declares the schema

The rule (Rust = capabilities, hosts = usage) and the decisions behind it are in
[CAPABILITIES.md](CAPABILITIES.md) (rules) and CLAUDE.md (the user's rules);
this section only describes how the engine implements it.

### Schema spec and the documents index

`engine/src/index/schema.rs`: `SchemaSpec`, the schema a host declares as JSON
(`{"fields":[{"name","type","indexed","fast","stored","positions","tokenizer"}],
"roles":{"key"|"sort"|"group"|"scope"|"flags"|"text"|"marked"|"first_word"|"last_word": field}}`; types `u64`,
`i64`, `f64`, `text`, `facet`, `bytes`). It is stored beside the index
(`schema_spec.json`) and read back on open; the `sort` role is the index sort key.

`engine/src/index/documents.rs`: `DocIndex` / `DocWriter` over that spec.
- Documents are `{field: value | [values]}`. A text value is a string (the
  field's tokenizer splits it; `raw` keeps it whole) or
  `{"text","tokens":[{"text","position"}]}` when the host tokenizes itself.
- Queries are a tree (`DocQuery`): `all`, `term`, `terms`, `prefix`, `wildcard`
  (`*`, `?`, `\` escape), `regex`, `fuzzy`, `range`, `bool` (`must` / `should` /
  `must_not`), `const`, `boost`. A text value is one dictionary term. `fuzzy`
  takes optional `max_expansions` (ONE cap over all segments, 0 = uncapped; a delete refuses it) and
  `expansion_rank` (`edits`: fewest edits, shortest, bytes; or
  `relative_similarity`: Lucene's `1 - edits / min(chars)` order, ties by bytes,
  terms of similarity <= 0 dropped even uncapped), ABI 52.
- Documents are added straight from the wire into typed values (no JSON value
  tree, no copy per value). Match columns and positions are kept flat (counts +
  values), one allocation per column, not one per match.
- `search` takes an optional cancel token (ABI 52; checked per segment and every
  4096 docs).
- `search` returns every match (no cap) in index order with the requested
  fast-field values (every value of a multi-valued field: numbers, whole strings,
  bytes), the positions of requested terms in each match, and scores when asked.
  Request `presence` (terms, ABI 51) gives each match one bit set of the terms
  it holds (u64 words, term `i` = bit `i % 64` of word `i / 64`): cheaper than
  positions when a ranking needs only whether a match holds each term. Request
  `flags` (sub-queries, ABI 51) gives each match one bit set, laid out the same
  way, of the sub-queries it also matches: one search on one view instead of a
  search per sub-query. Text and
  bytes columns are decoded in one ordered dictionary pass per segment.
  `*` and `?` also match a newline. A fast text field takes plain strings only.
- `document` reads a match's stored fields from the view its search ran on; `terms` lists a field's terms by
  prefix with document counts; `delete` by query, `delete_all`, commit with a
  payload, `merge_all`.
C ABI (version 42, `engine/src/ffi.rs`): `se_docs_create` / `_open` /
`_close` / `_info` / `_reload`; `se_docs_writer_open` / `_add` / `_delete` /
`_commit` / `_rollback` / `_merge` / `_close`; `se_docs_search` and its matches
(`_count`, `_addresses`, `_scores`, `_column_size`, `_numbers`, `_blobs`,
`_positions_size`, `_positions`, `_presence_words`, `_presence`, `_flag_words`, `_flags` (ABI 51), `_document`,
`_free`); `se_docs_terms`. Requests
and structured results follow the process wire format (JSON or MessagePack); match
data is copied into host buffers. C#: `kitveihakodesh/lib/DocumentsIndex.cs`
(`DocumentsIndex`, `DocumentsWriter`, `DocumentMatches`; specs, documents and
queries as JSON text). Dart: `otzaria/lib/documents.dart` (the same
three classes; specs, documents and queries as maps).
Compact batch (ABI 56, `engine/src/index/documents.rs`, module `batch`): `se_docs_writer_add_batch`
takes documents in a binary layout where each distinct string (field names, stored texts,
tokens) is sent once per batch and numbers are varints; it decodes into the same values as
the wire documents and indexes them through the same path (test
`batch_and_wire_documents_index_alike`). C#: `DocumentBatch` + `DocumentsWriter.Add(DocumentBatch)`
(KitveiHakodesh's catalog index: 3.4 GB of wire documents per full build before). Not in Dart.

### The line index on the host's schema

The line index (search, walks, snippets, cross-line, same-scope, sidecar) has no
field names in Rust. `se_index_create` / `se_shared_index_create` take
`{"schema": <schema spec>}` (C ABI 43; the old `positions` / `keep_marks` keys are
gone) and the index reads its fields through roles: `key` (the document's id),
`sort` (its place in the host's order; the index sort key), `group` (what a search
filters and counts by), `text` (tokenizer `hebrew`, or `hebrew_marked` to keep
marks; its `positions` flag decides whether the index holds positions) are
required. Optional roles turn a capability on: `first_word`, `last_word` and
`flags` (cross-line phrases), `scope` (same-scope search), `marked` (vocalized
search); the engine writes the `first_word`, `last_word`, `flags` and `marked`
values from the text. The spec is stored beside the index (`schema_spec.json`);
an index without one (format `tantivy21` and older) does not open: rebuild
(format `tantivy22`, the same fields in the same order).

Lines built of parts (C ABI 83, opt-in): the text field's tokenizer
`hebrew_parts` (or `hebrew_marked_parts`) reads a line whose text is several parts
joined by U+001F (`join_parts`; C# `LineParts.Join`, Dart `joinLineParts`). The
line stays ONE document, so every per-document rule takes the line with its parts
together: all / any / most words, the negative query, the counts (once per line).
At each break the scanner (`scan_parts`) ends the open word, tag (an unterminated
`<` is judged within its part) and paired reading and moves the next word
`LINE_PART_GAP` (1024) positions on, so no phrase, distance or proximity spans two
parts; the index tokenizer, the snippet locator (`SnippetWindowLocator::reading_parts`,
from `LineFields::text_parts`), the relevance phrase counts and the cross-line join
all read it the same way, and the host gives back the same joined text for
snippets and checks (marks are UTF-16 offsets into it). The cross-line edges
(`first_word`, `last_word`, the edge-marker flags) are the first part's; the
long-word flag is any part's. A line regex runs on the joined text (the break a
separator char in its line view, no tag across it): its word-position shape holds
with the bounds a break can widen dropped (`Shape::across_parts`: a gap, or the text
before `^`'s first word, that can hold U+001F, such as `.` or `[^ ]`, has no upper
bound; chains inside one part keep theirs) and a one-sided `$` (`line_last` is the
first part's last word, so a match ending in a later part always passes: a superset);
test `search::_regex::line_fuzz` (lines of parts). Nothing
changes on an index whose schema does not opt in: there U+001F stays a plain
separator, as before (test `index::lines::text_parts`). Known limit: a line whose
first part has no word, located together with other lines in one joined text
(`tokenize_positioned`), takes its first word as its base position.

What a line's parts are is the host's choice. The Dart package (`otzaria/lib`) lays a
line's footnotes out as Otzaria 7.6.2 indexes them (`note_layout.dart`: bodies back at
their `charPos`, markers and bodies cut out of the line, one part per run of adjacent
ones), recorded in the index payload (`"note_layout":"otzaria"`); that is its only
layout (ballot V12): an index of lines of parts built with its earlier appended layout
(each note's body a part after the line) has no such record and needs a rebuild
(`IndexInfo.oldNoteLayout`, `SeforimIndexBuilder.needsBuild`).

The C# and Dart packages hold the line profile (`IndexOptions`: the field names
and roles for a positions / keep-marks / text-parts choice), so their callers are unchanged.
Rust tests and benchmarks use a sample schema (`schema::sample_line_spec`).

### Usage rules outside Rust

History: crate `otzaria-compat` (a workspace member until ABI 68, below) held Otzaria's usage
over the core's PUBLIC API; the core never depended on it. Today Otzaria's code lives in
Dart (`otzaria/lib`) and uses only the engine's generic capabilities. Stage 2 (no ABI change): the core gives two generic
capabilities: **host-valued columns** (`LineDoc.extra`: `(Field,
ExtraValue::{U64s, Text, Facet})` pairs, checked against the host's schema: a field outside
the roles, of the value's type; handles resolved once with `LineWriter::extra_field`) and a
writer hook (`LineHook`; removed with issue #55 item 210: no host used it). Stage 3 (no ABI change): Otzaria's text and query helpers
(`otzaria_compat::text`, formerly `seforim_engine::otzaria`) and their C ABI glue (`se_text_helper`,
`se_matcher_*`, `se_book_content_fingerprint`): built with the `otzaria` feature only, so a
`--no-default-features` library exports none of them. Stage 10 (ABI 68): the text and query
helpers and the book `textHash` leave Rust for Dart (`otzaria/lib/otzaria_text*.dart`,
`otzaria_book_fingerprint.dart`, package `otzaria_search`); crate `otzaria-compat`,
feature `otzaria`, `se_text_helper`, `se_matcher_*` and `se_book_content_fingerprint` are gone.
The engine keeps the generic capabilities they used: the user-regex plan, a word pattern's
whole-term matcher and the line matcher (`se_regex_plan`, `se_term_regex_*`,
`se_line_regex_open` / `_find` / `_free`).
ABI 81: zstd frames decoded with a database's dictionaries (`se_zstd_decoder_open`,
`se_zstd_decoder_add_dict`, `se_zstd_decode`, `se_zstd_decoder_free`; seforim.db `zstd_dict`,
16 MiB content cap): the engine links zstd already (static), so a host reading seforim.db needs
no system libzstd (Dart `EngineZstdDecoder`, the ready-made sqlite side's default).
Stage 4 (no ABI change): index extensions (`IndexExtension`; removed with issue #55 item 210:
no host used them). `index::fast_u64` is public.
Stage 5 (no ABI change): the **BM25 top window over per-word spelling sets**
(`LineIndex::bm25_window(&SpellingPhrase { words, match_nikud, match_teamim }, groups, window,
texts)` -> `(Vec<Candidate>, total)` or `NeedTexts`; the reusable handle
`LineIndex::bm25_source(vocalized)` -> `Bm25Source::window` / `sections_of`, reading the shared
reader plus the attached user indexes); each word is a list of forms whose spellings are
unioned; scoring internals stay private. `relevance::text_holds_phrase` and the fuzzy phrase
constants are public.
(Stages 2, 4 and 5 also moved the old semantic code out of the core; that code later left master.)
Stage 6 (C ABI 49): user documents' lines carry the host's `scope_key`; no heading rule is
left in Rust.
Stage 7 (no ABI change): the user-documents registry left the core for a workspace crate.
Stage 11 (C ABI 69): the user documents are app usage; the crate and its C exports are gone
(`se_user_*`, `se_index_attach_user[s]`, `se_writer_put_document`, `se_writer_doc_*`,
`se_writer_delete_documents`, `se_index_documents`, `se_index_line_sources`,
`se_index_line_texts`, the search option `path_prefixes`, the core's `GroupResolver` /
`group_prefixes`, the info `user_index` and the C ABI's refusal of ids from 2^62). The core and
the C ABI keep generic capabilities only: **shareable indexes** (`se_shared_index_create` /
`_open` / `_handle` / `_close`: an index other indexes can hold), **peer indexes**
(`LineIndex::attach_peers`, `se_index_attach_peers`: one search over the union, options +
field-prefix check; `Sources::{All, Own, Peers}`, JSON `all` / `library` / `user`), **index
rules** (`LineIndex::set_rules(IndexRules { full_build, resort, peer })`,
`se_index_set_rules`, set again after each open), **own columns** (the schema's extra fields:
`se_writer_add_lines_values` writes text / facet / u64 values with the lines, checked whole
first; `LineIndex::stored_text` / `se_index_stored_texts` read stored text back) and the
**commit payload**. A book filter (`books`) covers the peers too, so a path filter is the host's
list of the books under the paths.

The usage (the schema: the library's + a stored `doc_text` + a `path` facet; the id layout
2^62 + (40-bit hash of the path << 22) + line; the documents registry in the commit payload;
path rules; the process-wide number pool; the rebuild of an older layout) is each app's own
code: C# `kitveihakodesh/lib/SeforimDbReading/UserSpaceIndex.cs` (`UserSpaceIndex`,
`UserSpaceWriter`, `UserSpaceIndexSet`, `UserSpaceIndex.AttachTo(library, users)`), Dart
`otzaria/lib/user_index.dart` (`UserIndex` on a
`SearchWorker`; it moves to `otzaria/lib` with the rest of `db/`). Dart writes the registry as
`{"docs":{path:{"stored","no","stamp","lines","loc":[[first line, locator]...]}}}`. C# keeps it in a log
beside the index, a JSON line per document put or deleted, and the payload is
`{"documents":"documents-(id).log","length":N}`: a commit writes the documents it changed (issue #55 item 209).
The lines are flushed past the length the index names before the commit names the new one, so a process
that ends in between leaves the last commit's documents; a log more than half out of use is written anew
under a new name. A C# index with the documents in its payload (before the log) is read, and its first
writer moves them to a log. An index whose payload is none of these (one written before stage 11) or whose stored `schema_spec.json` field
names do not start with the fields declared now is created fresh (`rebuilt` true): a stamp-based
sync re-puts every file. C# also rebuilds an index that holds lines but no registry in its host
payload (the engine's own user documents kept it in a payload section, which hosts do not read:
opened as empty, a re-put would leave every old line in place). C#'s `UserSpaceIndex.OpenWriter`
takes `lowPriority` (background indexing threads) like `SeforimIndex.OpenWriter`.
Stage 8 (C ABI 50): relevance parameters. The relevance order is a named scoring capability
whose constants are host parameters: search option `relevance_params` (Rust
`relevance::RelevanceParams`, Dart `RelevanceParams`; not in C#, which has no relevance order)
with `tier_boosts` (four values, default 1000 / 100 / 10 / 1), `fuzzy_exact` (1000),
`fuzzy_exact_bm25` (1), `fuzzy_lexical` (30), `fuzzy_edit` (1), `fuzzy_phrase` (2000), each
optional: unset = the previous ranking exactly. The per-group rank was already the host's
(`base_books`, `book_generations`).
Stage 9 (no ABI change): cleanup. `schema::sample_line_spec` holds no app columns, two
unused imports gone, core doc comments keep Otzaria only where they cite a ported algorithm.

Built: the scope key is the host's (C ABI 44, see "same section" below): the
section rule and the footnote anchor are in the C# and Dart packages, the
engine keeps the same-scope search and two generic scope lookups. Next: the
Otzaria-specific Rust (text helpers, the user-documents registry) moves out of the core engine. The code that moves
reads the core only through public `LineIndex` calls: `fields`, `field`
(any host-declared field), `searcher`, `column_values` (a u64 fast field by
doc key; an empty list when the key is absent or has no value),
`stored_text` (a stored field by doc key) and `raw_payload` (the last
commit's payload as stored).

The governing design (layers, flags not syntax): `CAPABILITIES.md`; flags and appendices: "Search flags and design appendices" below.

## Purpose

This project has two goals: to build a new and improved search engine for
Otzaria, and to unify the search engine of the KleiKodesh project
(KitveiHakodesh) with the Otzaria project, so one engine serves both apps.
Today KitveiHakodesh searches with FtsLib (SQLite FTS5 + C#) and Otzaria has
its own search. This engine is built to return exactly FtsLib's results, so
KitveiHakodesh can switch to it, while adding Otzaria's search options as fast
walks over the term dictionary, so Otzaria can switch to it too. The outcome
is one engine, one index format and the same results for both apps.

## The main changes (what makes this engine different)

1. **Custom FST walks.** Every search option (Hebrew/Aramaic prefixes and
   suffixes, ktiv male/haser, part-of-word, wildcards, nikud/te'amim, spelling
   errors, …) is an automaton walked directly over tantivy's term dictionary.
   The walk visits only the spellings the options allow, shortest first, and
   stops at the expansion cap. No candidate lists, no per-candidate lookups.
2. **Matched FST terms come back with the search.** The words a walk actually
   matched in the dictionary are returned together with the hits
   (`MatchedTermsSink`), in the same pass. No separate query is needed to
   learn which words matched; the snippet/highlight stage uses them directly.
3. **Snippets.** For each hit, the host passes in the line text and the
   engine runs FtsLib's snippet locator, ported step for step:
   - find the tightest window covering every query word; with the "in
     order" option, the tightest window holding them IN QUERY ORDER (FtsLib
     too), and the order filter is that window's existence
     (so with order AND a word distance, the distance is measured on the
     ordered window: a line whose only close pair is out of order no longer
     passes; FtsLib changed the same way, so parity holds)
   - with a word distance a line passes when ANY occurrence set is within it
     (ordered too); the window is the tightest among those sets, same tie
     rule (FtsLib fixed the same way, 2026-11-15: it used to measure the
     distance only on its tightest window and drop lines with a closer pair
     elsewhere); a negative with a distance excludes on the same rule
   - add ±8 words of context and the ellipsis flags
   - mark the words of every full occurrence inside the window (issue #4):
     with a word distance (FtsLib) or Otzaria's proximity (ordered gaps / any
     order) only the tokens of occurrences that satisfy the rule, every such
     occurrence; across a line break only the occurrence that crosses it;
     without a distance, and with partial word match, every query word in the
     window (as before); in order, only the tokens of ordered occurrences
     (within the distance, if any). FtsLib marks the same way (its distance
     filter)
   - apply the word-distance and word-order filters
   - report the window's word count, so the host can flag a short window
     (FtsLib's `SnippetFlagShort`, fewer words than the context). The window
     is located ONCE, over the matched line alone, and is the hit's final
     descriptor. A short row is shown with its same-book ±2 non-empty
     neighbour lines as plain context, never located again (KitveiHakodesh
     5e1091b8; what counts as a neighbour is seforim.db knowledge, so the
     host reads it: `FetchSnippetTexts`, one SQL statement per batch)

   The output is offsets only, not HTML, so the page renderer is unchanged.

Everything else (tokenizer, catalog order) is a faithful port of FtsLib, so
results match what KitveiHakodesh shows today.

<!-- SPECS:BEGIN (generated by dev/full-library-runs/benchmark_results_report.py) -->
## Specs

_Generated by `dev/full-library-runs/benchmark_results_report.py` from the same data as [BENCHMARK-RESULTS.md](BENCHMARK-RESULTS.md) (full charts, per-query stages, hit-count comparison, first-page profile). Index formats: ours `tantivy23`, FtsLib `fts14`._

**Stale (full-DB rerun pending):** Since 2026-12-07 (appendix G) a capped ktiv walk keeps the fewest-change forms first: capped ktiv hit counts above predate it. The keep-marks build row is from buildprof run 46244427221 (2026-11-29, `tantivy20`, the old full build, a windows-latest runner of its own); every other result is from fullrun run 46353395212 (2026-11-30, `tantivy21` / `fts14`, disjoint full build, one GitHub windows runner per job). Since 2026-12-02 (engine cfcd9b5) an expansion cap's cut ranks a slot of several forms by the lines holding any of them (not the sum), and an index without positions streams its candidates: capped expansion hit counts and no-positions first-page times above predate it. Format `tantivy22` (2026-12-04) holds the same fields in the same order as `tantivy21`, now declared by the host and stored beside the index (`schema_spec.json`); no result above was rerun on it. Format `tantivy23` (2026-12-21) drops the five old semantic columns (`chunk_key`, `line_hash`, `text_hash`, `line_check`, `window_keys`; branch `old-semantic`); index sizes above include them. Since 2026-12-07 (appendix F) wildcards have no FtsLib limit (letters, `?`, `*` budget): wildcard parity and hit counts above predate it (patterns beyond FtsLib's limits now differ on purpose).

| Feature | Status |
|---|---|
| FtsLib query syntax (`* ? % ~N \|`), results identical to FtsLib | done, parity below |
| Every option one FST walk per word, shortest first, cap per request (default 2000, 0 = none) across all segments, exact word kept, matched terms returned | done |
| Otzaria word options (grammar/advanced/Aramaic prefixes+suffixes, ktiv, part of word, typo modes, quotes); typo as Otzaria engine 7.0.1 (single-letter edits in phrases and beside other options, exact option forms first when a typo expansion overflows; issue #36) | done; Otzaria 7.0.1 cases |
| Ketiv rule sets: the vav / yod rules (Otzaria's) or FtsLib's KetivExpander (`ktiv_rules`) | done |
| One search options object, per-word options (negative words too), alternatives, acronyms | done |
| Divine-name placeholder spellings (issue #39): a word in one spelling of the tetragrammaton (full, U+05E7 / U+05D3 placeholders, double yod) or of Elohim (U+05E7 for U+05D4) also finds the other spellings, up to two prefixes, other-word prefix pairs excluded, always on, every literal word and quoted phrase (both engines) | done; unit tests; parity rerun pending |
| Otzaria proximity (per-pair gaps, any order), word match (all/any/most/at least N) | done |
| Otzaria tokenizer rules (one-letter words, digits, joiners, geresh, paired readings, 128-byte limit) in both engines | done |
| Vocalized matching (nikud / te'amim) as a walk on a keep-marks index (plain, wildcard and fuzzy words) | done |
| Wildcards with no FtsLib limit (appendix F): any letter count, `*` unbounded, any number of `?`; the walk cap is the only limit (named FtsLib parity break) | done |
| Exact totals + per-book counts, cancellation, pull streaming | done |
| Substring find (FtsLib `FindSubstringCandidates`, issue G-K1): `substring` query (every term containing each fragment, FM sidecar, no budget), `position_ranges` filter, `decline_over_cap`; C# Core-shaped coordinator (build, progress, reset, DB change, one-shot / streamed / lines search, related forms) | done; unit tests + selftest; parity on fixtures only |
| Per-book updates by seforim.db `contentHash` (delete by book, crash-safe pending record) + background full merge / repack at low priority, restarted on open (issue #29) | built; unit tests; full-DB not measured |
| Hits decided from positions during the search, streamed in batches (issue #21): exact totals with no text, word-tightest window | done |
| Non-blocking search in the packages (Dart worker isolate `SearchWorker`, also serving the index writer (#38), C# `SearchAsync` / `IAsyncEnumerable` batches) | done |
| Release rebuildable caches without closing the index (`releaseMemory`, #40) | done |
| Cold start: an opened index warms its dictionaries, fast fields, norms and FM sidecar into the OS page cache on a background thread (tantivy `PageWarmer`), no search, no API | done |
| Packaging (issue #17): C ABI version check at load (`se_abi_version`), Dart Native Assets hook (SHA-256 pinned prebuilt download / cargo / local file), NuGet RIDs win/linux/osx x64+arm64, release workflow + sync check | done |
| Resume after a catalog position (FtsLib's `afterPosition`; C# demo `PositionOfLine`, Core's `StreamSearch` with `Restarted`) | done |
| User regex `/.../` (word kind, several words AND-ed; the line kind in a book's text and, since ABI 71, over the library: `line_regex`, the host's texts decide the candidates) | done |
| Relevance / generation order (option; catalog default) + notice when positions are needed | done |
| Truncated flag when a cap is hit | done |
| Locate match mode: best window (default) or ALL MATCHES (whole text, every full occurrence marked, session locates; Core passes it through); find in an open text without an index (`se_find_all_matches`: words or phrase, quotes / marks options; both engines); find in texts with no index with the library search's whole request (`se_find_in_texts`, ABI 71: C# `TextFinder.Find`, Dart `findInTexts`) | done; unit tests |
| Footnotes (schema 7 `line_note`) as a virtual notes book after each book; ids in a reserved 64-bit range (2^52+, JS-safe), hit maps to the source line (both engines) | done; unit tests; full-DB rerun pending |
| Cross-line phrases (one break, any search type; line-edge enumerators skipped as Otzaria) and same-section scope | built; unit tests; full-DB verification pending |
| Fuzzy: a swap of two adjacent letters is one edit (Otzaria; FtsLib changed too) | done |
| Quoted phrases (Otzaria's rule, both engines): a whole-query phrase is literal and may cross a line (ours); a phrase among words is required in the line; in lexical fuzzy mode each quoted word keeps its slot (fuzzy, forms), in order, at most 1 word between | done; unit tests; FtsLib per line only |
| Snippets from index positions (`locate_lines`, per-batch cost rule) | done |
| Morphology (Otzaria's MagicDictionary over lexical.db) as host lexicon: Dart `LexicalDb` (`otzaria/lib`, `seforim_db_sqlite.dart`) + expansion step (opt-in per word), dictionary forms as `lexical_forms` (lexical tier in relevance), blacklisted forms searched but not marked (`unmarked_alternatives` / `unmarked_lexical_forms`), per-word cap | done (Dart package host); unit tests + real lexical.db smoke test |
| Negative query with its own distance rule only (none = anywhere in the line; the host sends Otzaria's negativeDistance) | done |

**Index builds (full DB, 7,920,835 lines; CI runner, times not representative):**

| Build | Total | Size |
|---|---|---|
| FtsLib (fts8) | 16.2 min | 746.0 MB |
| Otzaria v5.0.0 | 8.1 min | 1,914 MB |

**Parity with FtsLib** (identical lines, first 20,000 hits): not run in this output dir.

**Search speed:** not run in this output dir (per search type: the typespeed workflow, `dev/full-library-runs/results/typespeed/`).

<!-- SPECS:END -->

## How it works

1. **Index.** One document per line. The line text is tokenized exactly as
   FtsLib's `HtmlWordScanner` does. The document also holds the line's catalog
   position, which is the order results come back in. No text is stored: the
   host app keeps the text in seforim.db.
2. **Search.** Each query word becomes one *walk* over tantivy's term
   dictionary (FST). The walk visits only spellings the word's options allow:
   prefixes, suffixes, wildcards, ktiv variants and so on. The words of a query
   are ANDed. Each walk reports the dictionary words it actually matched
   (`MatchedTermsSink`), so the search returns its hits **plus** the expanded
   words.
3. **Snippets.** For each hit, the host passes in the line text and the
   engine runs FtsLib's snippet locator (see main change 3 above), returning
   offsets only.

## Layout

| Folder | What | Depends on |
|---|---|---|
| `engine/tantivy/` | Our modified copy of tantivy 0.27.0 (the "KleiKodesh version"). Git submodule → github.com/KleiKodesh/tantivy (separate repo, plain commits on `main`). After tantivy commits, `git add tantivy` here to move the pointer. Clone with `--recurse-submodules`. | — |
| `engine/src/` | Hebrew layer: tokenizer, walks, wildcard, snippet locator. | tantivy |
| `engine/src/` | The engine. **No database code**: the host feeds lines and texts. Includes the FM-index sidecar (FtsLib's `FmIndex`) for leading-`*` and the open-letter word options. Fuzzy words go through the FST walk (Levenshtein DFA). | the engine's Hebrew text layer |
| `engine/src/ffi.rs` | C ABI → `seforim_search_native.dll / .so / .dylib` (the engine crate built as a cdylib; Rust users name it `seforim_engine = { package = "seforim-engine" }`). | — |
| `dev/release/`, `.github/workflows/` | Release targets, hash pinning, sync check, third-party notices; release + CI workflows; per-commit Windows DLL (`native-windows-dll-per-commit.yml`). | — |
| `otzaria/lib/` | The Dart package `otzaria_search`: the binding over the native library (`dart:ffi`, finalizers; `lib/native.dart`), the Dart API over it, the Native Assets build hook (`hook/build.dart`), and, in `seforim_db_sqlite.dart`, the ready-made sqlite data source (`SeforimDb`, zstd through the engine's `se_zstd_*` or the host's own, `openSeforimLibrary`), several databases as one source (`CompositeSeforimDataSource`), `LexicalDb` and Otzaria's text / query helpers. The rest of the API has no SQLite dependency: hosts plug in their own `SeforimDataSource`, or only their SQL connection (`SeforimSqlDb` / `LexicalDictionary` over `SeforimSqlConnection` / `SqlReadConnection`, the queries stay in the package). Its tests are in `otzaria/demo/test/`. | native lib, `sqlite3` |
| `otzaria/demo/` | Dart CLI doing Otzaria's search on this engine: reads seforim.db through `otzaria/lib` (`sqlite3`, the engine's zstd), maps Otzaria's options to walks. See `otzaria/README.md` for gaps. | Dart package |
| `kitveihakodesh/lib/` | Kitvei HaKodesh's C# side, project `KitveiHakodesh.Search.csproj` (netstandard2.0 → .NET 10 and .NET Framework 4.8): `NativeBinding.cs` = the thin binding (P/Invoke, handles, ABI check, se_sss_*), the other files = the .NET API over it. No SQLite. | native lib |
| `kitveihakodesh/lib/SeforimDbReading/` | Project `KitveiHakodesh.SeforimDbReading.csproj` (net10.0 and net48; not in the engine package, which holds no SQLite): reads seforim.db (schema probe, zstd content, catalog order, footnotes, fingerprint, pooled corpus `SeforimDbSqliteDataSource`, `SeforimDbSqliteRelatedFormLexicon`; SQLite, zstd), `UserSpaceIndex.cs`; `NetFrameworkShims.cs` = net48 shims. `FullTextSearch/` holds the host logic ported from KitveiHakodesh Core / FtsLib (index build and per-book updates, coordinator, FtsLib's batch plan, snippet texts). | Engine package |
| `kitveihakodesh/demo/` | The demo CLI and selftest (the test project) on the engine package and `SeforimDbReading`. KitveiHakodesh itself runs on the engine through its own drop-in (`FtsLib.Tantivy` in its repo). net10.0 and net48. | Engine package, SeforimDbReading |

## Build and run

```
cargo build --release -p seforim-engine                  # native library
dotnet build kitveihakodesh/demo -c Release    # both net10.0 and net48

SeforimSearch.Demo build  [--db path] [--index dir] [--max-lines N] [--no-positions] [--keep-marks] [--heap-mb N] [--lines-per-commit N]
SeforimSearch.Demo search [--db path] [--index dir] [--prefixes] [--suffixes] [--distance N] <query>
```

Build profiling: `--heap-mb N` builds with a fixed writer (N MB total, normal priority, at most 4
threads) instead of the auto mode, for comparison. With `SEFORIM_ENGINE_TIMING` set, the engine
prints `engine timing:` lines to stderr: the writer's threads and budget, the feeding thread's own
work per line apart from the time `add_document` waits on the indexing threads, the commits, the
segments before and after the final merge, and the merge time. `.github/workflows/index-build-time-profile.yml`
runs these builds on GitHub Actions (Windows timings + CPU sampling, Linux `perf` top functions).
`.github/workflows/index-build-speed-variants.yml` and `.github/workflows/index-build-memory-variants.yml` (TEST ONLY) time the full build
(`base` = the defaults) against other variants on the same runner (`dev/full-library-runs/index_build_variant.sh`):
`lpcN` a commit every N lines (the pre-2026-11-30 full build, once the `legacy` variant, is gone:
the disjoint build replaced it). Each variant's hits on the buildexp + diff10 queries are hashed and compared
with base's; memexp also samples the build under `dev/full-library-runs/memory_sampler.py` (Linux anon /
file-backed RSS, Windows private / shared working set) and the demo prints the peak private bytes.

Build report (issue #20): both demos print each stage's time AND its peak process memory
(`stage memory: <stage>: peak X MB (+Y MB over the stage start)`). The OS keeps only a lifetime
peak (Windows `PeakWorkingSetSize`, Linux `VmHWM` / `ru_maxrss`), so the stage peak is the working
set sampled during the stage (C#: every 50 ms on a timer thread; Dart: after every engine batch),
raised to the lifetime peak when the stage set it. Lines read from seforim.db wait in a queue
bounded by line count AND text bytes, so a book of huge lines cannot balloon memory: C# = a reader
thread + bounded queue (4,096 lines / 64 MB; `ReadQueueMaxLines` / `ReadQueueMaxBytes`; one larger
line passes alone), its peaks and both sides' waits printed (`read queue ...`); Dart = synchronous
feed, DB chunks capped at 2,000 lines / 32 MB and engine batches at 1,000 lines / 16 MB, read and
add time printed. `benchmark_results_report.py` carries the stage peaks into BENCHMARK-RESULTS.md's build table.

Release profile (workspace `Cargo.toml`): fat LTO, `codegen-units = 1`, `strip = "symbols"`.
Measured win-x64: `seforim_search_native.dll` 8.92 MB -> 8.35 MB, snippet_locate / find_all_matches
same or faster (find_all one word best 24.1 -> 21.3 ms); release build ~7.4 -> ~13.5 min from clean.
Rejected: opt-level "s" (7.22 MB, find_all ~23% slower); panic = "abort" (the C ABI catches panics
at the C boundary).

Tests: `cargo test` at the root (dev/engine-tests: the engine's units, scenarios and C ABI round trips), and
`cargo test --lib query::` in `engine/tantivy/`.

Measured on the real Otzaria DB (7.08M lines), first 200k lines:
- Building takes ~12 s through the C# feed, so a full build is roughly 5–7 min.
- Searching תורה with prefixes returns 2,002 hits with snippets, identical on
  .NET 10 and .NET Framework 4.8.

## Packaging and releases (issue #17)

**C ABI version.** `se_abi_version()` returns `SE_ABI_VERSION` (engine/src/ffi.rs)
(`se_version()` stays, for diagnostics). **Bump rule: every change to the C
ABI bumps it**: a function added, removed or renamed, a signature, a struct
layout, a JSON shape or an enum / flag value a host reads. Bump the three
copies together (`SE_ABI_VERSION` (engine/src/ffi.rs), Dart `seforimAbiVersion`, C#
`NativeAbi.Expected`). Both packages check the loaded library at load and
refuse a mismatch with an error naming both versions and the library's path
(`se_native_library_path()`): Dart `NativeAbiMismatchException`, C#
`SeforimEngineException` from the first `SeforimIndex` call.

**Index format for prebuilt indexes.** The engine exports its index format number
(`INDEX_FORMAT`, ABI 83 `se_index_format()`, C# `SeforimIndex.EngineIndexFormat`, Dart
`SeforimIndex.engineIndexFormat`; read-only, not stored in the index): the version of what it
writes (tokenizer terms, columns), bumped whenever an older index would search differently.
Dart also exports `indexFormat` (`otzaria_search`) and `indexSchemaVersion`, the C# host
`IndexFormatVersion`: both `tantivy<INDEX_FORMAT>`, today `tantivy23` (`check_sync.py` keeps the
three equal), so a host that keeps or ships a built index can tell whether this engine opens it
as is or a rebuild is due.

**Errors at the C boundary.** Every call catches a panic and reports it as an error:
`internal panic in seforim engine: <reason> (at <file>:<line>:<column>)` (ABI 83; the location
when the panic happened on the calling thread, else the reason only).

**Cancelling inside the dictionary walks** (ABI 83): the walk, wildcard, grammar, fuzzy and
regex expansions stop at the next dictionary state once the search's cancel token is set (no
further branch is visited), and the search then reports cancelled, never a short result.

**Dart package: Native Assets build hook** (`otzaria/hook/build.dart`,
`hooks` 2.2 / `code_assets` 2.1, Dart >= 3.10; the pattern of `package:sqlite3`
v3). The app picks the source in ITS root `pubspec.yaml`:

```yaml
hooks:
  user_defines:
    otzaria_search:
      source: prebuilt            # default
      # url_pattern: https://mirror.example/{tag}/{file}   # optional mirror
      # source: cargo             # build from a checkout of this repository
      # source: file              # offline: a library on disk
      # path: native/seforim_search_native.dll            # string, or a map per OS name
      # sha256: <hex>             # optional check for source: file
```

- `prebuilt`: downloads `seforim_search_native-<os>-<arch>.<ext>` from this
  repository's GitHub release `v<package version>` and verifies its SHA-256
  against `lib/native_asset_hashes.g.dart` (generated, pinned in the package);
  a mismatch is refused. When no hash is pinned for the target (or the pinned
  release is not this version) the hook builds with cargo if cargo and the Rust
  workspace are present, otherwise it fails naming the target and the release.
- `cargo`: `cargo build --release -p seforim-engine` (with `--target` when cross
  compiling; Android / iOS need the usual cargo linker setup). This package's
  own pubspec selects it, so `dart test` in the repository builds the library.
- `file`: a library on disk, path relative to the pubspec.
- `SEFORIM_SEARCH_NATIVE` (environment) and `SeforimNative.load(path)` still
  override everything (dev).
- Targets: windows / linux / macos x64 + arm64, android arm64 / x64 / arm and iOS
  device arm64 + simulator arm64 / x64 as dynamic libraries (iOS is bundled by
  Flutter as a framework); every one required in a release (issue #50: a mobile
  failure fails the release; a dry run may set `allow_mobile_failure`). FAISS is
  the engine's default feature `faiss`; release.yml's `mobile_faiss: false` builds
  Android / iOS without it (no FAISS, OpenBLAS or OpenMP linked; semantic search
  runs SeforimSemanticSearch's exact scan).

**C# package**: `runtimes/<rid>/native/` for win-x64, win-arm64, linux-x64,
linux-arm64, osx-x64, osx-arm64, packed from `native-artifacts/<rid>/` (filled
by the release workflow). A dev build still copies `target/release`'s library
next to the app (.NET Framework 4.8).

**Windows runtime.** The Windows library needs nothing beyond Windows but the Visual C++
2015-2022 redistributable (x64 / arm64). Before semantic search was compiled in it imported
only `VCRUNTIME140.dll` from it (Rust's C runtime, `/MD`); now also `VCRUNTIME140_1.dll`,
`MSVCP140.dll` and `VCOMP140.DLL` (the per-commit DLL's import table, printed by its
workflow): SeforimSemanticSearch's static FAISS (C++) and OpenBLAS are built `/MD`, FAISS
with `/openmp`.
They cannot be linked statically here: MSVC has no static OpenMP runtime, and a static C++
runtime would need FAISS rebuilt `/MT` (in SeforimSemanticSearch) with a `+crt-static`
engine. Without them Windows refuses to load the library (.NET: `DllNotFoundException`
for `seforim_search_native` "or one of its dependencies"). Hosts must not rely on an installed
redistributable (many PCs have none, or a 2015 / 2017 one without `vcruntime140_1.dll`): they ship
the four DLLs beside the library (Microsoft's app-local deployment). The per-commit release
`native-<sha>` (`native-windows-dll-per-commit.yml`) carries them beside the library: x64,
copied by `dev/release/vc_runtime.py` from the Visual Studio that built it (`VC\Redist\MSVC\<default
version>\x64\Microsoft.VC14x.CRT` and `...OpenMP`), so they are never older than its toolset, with
their SHA-256 sums in `vc-runtime.sha256` (hosts verify before use); dispatch
the workflow with `sha` to add them to an older release. Kitvei HaKodesh fetches them with the library
(its `KitveiHakodesh.Core.csproj`, target `FetchEngineVcRuntime`) into every output beside
`seforim_search_native.dll`; it supports Windows 10 or later only (2026-12-22). Windows 10 and later have
the Universal CRT (`api-ms-win-crt-*`, `ucrtbase.dll`) the four DLLs import; Windows 8.1 without its UCRT
update fails to load them (VM check, 2026-12-22), and on Windows 7 the library itself fails with error 127
(a function it imports is missing). The tagged release (`release.yml`, x64 + arm64) does not carry them yet:
a host of those builds ships them itself, matching the arch. Every Windows build's imports are checked
(`dev/release/windows_imports.py`; `--shipped DIR` also requires every redistributable import in DIR,
same machine type): a DLL outside Windows and the redistributable fails the build by name. A new
native dependency is added to the shipped set (`vc_runtime.py`) and to this check in the same commit.
ONNX Runtime comes with the semantic side: the `onnx` feature (on by default, through
`seforim-semantic`'s ONNX backend) runs the query model in the library; the full-text core has no ONNX
code. Kitvei HaKodesh's own semantic query model ships its own `onnxruntime.dll` (static MSVC
runtime, so it needs no redistributable).

**Always in sync** (`dev/release/check_sync.py`, CI on every push / PR,
`.github/workflows/push-checks.yml`): one version in engine/src `Cargo.toml`, the Dart
pubspec and the csproj; one ABI version in the three copies; the pinned hashes
file names no release newer than the version and, for this version, every
required target. `Cargo.lock` is committed and release builds use `--locked`.
`THIRD-PARTY-NOTICES.md` (every Rust crate in the library, with its license, the C / C++
libraries linked besides them, and the open SeforimSemanticSearch license question) is
generated by `dev/release/third_party.py`; CI fails when it is stale. The same workflow's
`lint` job: rustfmt as a ratchet (`dev/release/fmt_ratchet.py`: a changed Rust file that was
clean, or a new one, must stay clean) and clippy on the engine library (groups correctness and
suspicious denied). Every master commit's run goes to the end (concurrency per commit; pull
requests keep only the newest).

**Build info.** `se_build_info()` (ABI 84; C# `SeforimIndex.NativeBuildInfo`, Dart
`SeforimIndex.nativeBuildInfo`): JSON `version`, `abi`, `git_sha` (engine/src/build.rs:
`SEFORIM_BUILD_SHA`, which the release workflow sets, else `git rev-parse HEAD`, else empty),
`target`, `profile`, `features` (`onnx`, `faiss`, `semantic_test`).
License: MIT (`LICENSE`, as every crate's `Cargo.toml` declares).

**Per-commit Windows library for submodule hosts.** Every push to master runs
`.github/workflows/native-windows-dll-per-commit.yml`: it builds `seforim_search_native.dll`
(windows-x64) and attaches it to the prerelease `native-<full commit sha>`. A host
that holds this repo as a git submodule (KitveiHakodesh) downloads the DLL of its
pinned commit into `target/release/`, where `KitveiHakodesh.Search.csproj` picks
it up, with no Rust toolchain: the csproj's `SeforimFetchPrebuiltNative` target does this
on build when no DLL is there or the one there was fetched for another commit (a
`.sha` stamp beside it; a cargo-built DLL has none and is never replaced, so delete the stamp
when cargo builds over a fetched DLL; needs MSBuild 16.8+; opt out with
`-p:SeforimFetchPrebuiltNative=false`). Release assets, not workflow artifacts: some
networks block artifact downloads. These prereleases are not versioned releases.

**Releasing** (the maintainer decides when; no versioned release publishes without a tag).
A dry run first: `gh workflow run release.yml --ref master` builds every target
and keeps the libraries as workflow artifacts only (no release, no pin).
1. Bump the version in engine/src `Cargo.toml`, `otzaria/pubspec.yaml`
   and `KitveiHakodesh.Search.csproj` (and the ABI version if the C ABI changed);
   run `python -I -X utf8 dev/release/check_sync.py` and
   `python -I -X utf8 dev/release/third_party.py`; commit, push.
2. Run `.github/workflows/release.yml` on master with `publish: true` (it refuses when
   the tag or the release exists), or push a tag `vX.Y.Z`. Before publishing, every
   desktop library is loaded and searched once on a runner of its own OS and CPU
   (`load-check`, `dev/release/load_check.py`) and the full-library workflows
   (`full-library-correctness.yml`, `search-cold-start.yml`) run; a failure stops the release.
   The workflow builds every target, creates the GitHub release with the libraries, the Windows
   PDBs (`seforim_search_native-<target>-pdb.zip`, holding `seforim_search_native.pdb`
   with line tables: release builds on Windows add `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`),
   `SHA256SUMS`, `asset_hashes.g.dart` and the `.nupkg`, and pins the hashes
   (`otzaria/lib/native_asset_hashes.g.dart`):
   - `publish: true`: commits "Pin native library hashes for vX.Y.Z" on top of the run's
     commit, pushes it to master (fast-forward only: a master that moved meanwhile fails
     the run before anything is published) and creates the tag on that commit with the
     release, so the tag holds its own hashes. No pull request.
   - a pushed tag: the tag is fixed already, so the workflow opens a pull request
     "Pin native library hashes for vX.Y.Z" (branch `pin-native-vX.Y.Z`; needs the
     repository setting Actions > "Allow GitHub Actions to create and approve pull
     requests"; a pull request opened by the workflow token does not start CI by itself,
     so run `check_sync.py --pinned` locally or re-run CI on it); merge it. Re-running the
     workflow replaces the release assets and the pin branch.
3. Dart apps depend on a commit that has the pinned hashes (the tag of a `publish: true`
   release, or the pin pull request's merge commit or a later one); the NuGet package from
   the release can be pushed to a feed by hand.

## What's in each part

### tantivy: the changes made to tantivy itself, and why

Our tantivy copy is upstream 0.27.0 (commit `67889269`) plus the changes below,
most in `src/query/` and `src/termdict/`; the indexer (re-ordered merges
`merge_with`, low-priority worker and merge threads, `skip_identity_remap`),
the reader (page warmers) and the directory are changed too (`engine/tantivy/CHANGELOG.md`
lists every change). Opt-in, except three that are on by default: every
`AutomatonWeight` scorer reads its terms' postings as a windowed union (`WindowedTermUnion`,
the same docs, less work), an index writer skips the doc id remap of a segment whose
documents arrived in sort order (`skip_identity_remap`, default true; same segment), and
`wait_merging_threads` returns the error of a merge the merge policy started that failed.

The changes are kept **ready for an upstream pull request**, and what we run
is that same code: nothing Hebrew or FtsLib-specific lives in tantivy (the
quote rule is passed in by the engine's Hebrew text layer), both term dictionaries (FST and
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
     plus ranges of multi-byte characters); the engine's Hebrew text layer passes the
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
   - *Relevance per walk kind (appendix G, tests `dev/engine-tests/units/search/term_expansion/options_automaton/expansion_cap.rs`):*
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
   - *Reads as far as asked* (`query/union/positioned_union.rs`,
     `PositionedTermUnion`, also behind `RegexPhraseQuery`): a slot's docs
     come from the walks' `WindowedTermUnion`, with a window that holds about
     one 128-doc block of each longer posting list (2^10 to 2^20 docs), so a
     seek past the window reads about one block per list and nothing in
     between, and a full pass reads each list once. Terms in fewer than 128
     docs are one block, read when the scorer is built. Which terms hold a doc, and
     their positions, is asked only for docs that hold every slot, through a
     `DocUnion` (min-heap: only the terms behind the doc move).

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
   - *What:* `IndexWriter::merge_with(segment_ids, plan, control, background)` merges segments
     into one segment whose docs are in the order a caller's plan gives (any permutation
     of the alive docs), and can replace the values of `u64` fast fields on the way (the
     sort field renumbered, so an index with `sort_by_field` stays sorted; a plan against
     the sort field is refused). `ReorderControl` cancels it (the merge then fails and
     the index keeps its segments) and reports progress (plan, postings terms, store, fast
     fields). Without a plan it is a plain merge with a cancel and the postings' progress.
     `background`: background priority when the writer has `low_priority_threads`.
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

Also small: `get_match_term_infos` honours the cap and the sink. `DocUnion` is public (the engine's
`search/_doc_union.rs` re-exports it). `PhraseScorer` is public (its constructor already was), so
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

### seforim-engine `hebrew` module (formerly crate the engine's Hebrew text layer)
- **Divine-name placeholder spellings** (`search::term_expansion::divine_name_placeholders`, issue #39; FtsLib
  `DivineNames.cs`, same table): two classes. Tetragrammaton: the full spelling
  U+05D9 U+05D4 U+05D5 U+05D4, the placeholders with U+05E7 or U+05D3 in places 2 and 4,
  and the double yod U+05D9 U+05D9. Elohim: U+05D0 U+05DC [U+05D5] X U+05D9 + suffix
  (none, U+05DD, U+05DA, U+05E0 U+05D5, U+05DB U+05DD, U+05D4 U+05DD, U+05D5, U+05D4,
  U+05D4 U+05DF, U+05DB U+05DF) with X = U+05D4 or U+05E7, the vav as typed. A query word
  in any spelling (whole word, up to two prefixes from U+05D5 U+05D1 U+05DB U+05DC U+05DE
  U+05E9 U+05D4, marks kept on their letters) also searches the others of its class, ORed
  in its slot with the word's options but no ktiv variants (FtsLib adds ketiv of the typed
  word only). Prefix pairs that are other words are excluded both ways (seforim.db
  survey): U+05E9 + the U+05D3 placeholder, U+05D4 or U+05DB + the double yod. Left out
  as ambiguous: U+05E7 U+05DC for El, letter + geresh forms (numerals), dashed forms (two
  words). Always on, no option: plain words, quoted phrases and negative words, so walks,
  snippets and highlights follow; no index change. Otzaria's smart lexical search has only
  the placeholder-to-full tetragrammaton rule (`smart_query.rs`). Wildcard, fuzzy and `%`
  words are patterns and get no name alternatives.
- **Tokenizer.** A port of FtsLib's `HtmlWordScanner`:
  - HTML-aware: inline tags are transparent; block tags, `sup` / `sub`, entities and maqaf
    split words, except a `<sup>` / `<sub>` between Hebrew letters that holds
    ONE letter (marks optional, a presentation form counts) or a vocalized
    letter run (at least one mark) and ends at its matching close tag: it is
    transparent. Bidi / CGJ chars and inline tags around the letter are
    skipped; a tag with a `footnote-marker` attribute always splits (FtsLib
    `fts14`, ours `tantivy17`; issue #2 H58, issue #37 = Otzaria 5babbce). The line
    regex view and the cross-line edge view keep Otzaria's rule (every sup
    vanishes); edges are mapped back onto the scanner's words. An unterminated `<` (no `>` after it in the line) is no
    tag: a plain separator, and the rest of the line is indexed (Otzaria
    keeps it verbatim; FtsLib `fts9`, ours `tantivy10`).
  - **Word rule = Otzaria's tokenizer** (`hebrew_tokenizer.rs`; FtsLib
    follows it since index `fts8`): a word starts at a letter or digit of
    any script (Hebrew, ASCII, and every other Unicode alphanumeric char:
    no Hebrew/Latin split, `abc` + Hebrew is one word) and runs over
    letters, digits and marks, any length, one letter included. Terms are
    lowercased in every script (Rust `to_lowercase`).
  - Transparent chars join a word and vanish from it: `.` `[` `]` `*` `~`
    `^` `$` `\` `+` backtick and the zero-width / bidi controls
    (U+200B..U+200F, U+202A..U+202E, U+2066..U+2069, U+FEFF): pe.bet.yod is
    one word.
  - Quotes: between letters one geresh is kept as `'`, two gereshes or one
    gershayim as `"`; another run of quotes splits. After a word a geresh
    is kept (`'`, inside the word's span), a gershayim is not. Typographic
    quotes (U+2018/2019, U+201C/201D) count as geresh / gershayim; Hebrew
    presentation forms (U+FB1D..U+FB4F) fold to their letters.
  - Paired readings `(X) [Y]` (ketiv / qere): Y takes X's position, in the
    index and in the locator's distances.
  - Every word takes a position; a word whose term (before lowercasing,
    quotes included) has 128 UTF-8 bytes or more is not a term but keeps
    its position (Otzaria's `RemoveLongFilter`, which keeps `len < 128`).
    Index, query parser and snippet locator count the same words, so index
    positions = the locator's positions and FtsLib's distance = Otzaria's.
  - `dev/engine-tests/units/tokenizer/html_tokenizer/reference.rs` runs Otzaria's own functions (`tokenizer::plain_text_tokenizer`,
    verbatim) on the visible text; a property test keeps the single-pass
    scanner equal to it.
  - Two variants: `hebrew` strips nikud and te'amim, `hebrew_marked` keeps
    them (and the combining accents U+0300..U+036F) in canonical order:
    the marks of one letter are sorted by their Unicode combining class
    (stable), so a text or a query typing dagesh before or after the vowel
    gives one term. U+034F COMBINING GRAPHEME JOINER (a text puts it
    between two marks to keep their order) is dropped from the term and the
    typed word before ordering, so it never decides a match; it stays inside
    the word's span, so highlight offsets count it (ours `tantivy12`;
    issue #2 H02; FtsLib's mark-free term drops it too). A kept mark counts in no length: the 128-byte limit
    measures the mark-free bytes, so both variants index the same words.
- **Walks:**
  - **Grammar** (`%word`, `word%`): 34 prefixes and 32 suffixes.
  - **Otzaria options:** grammatical/Aramaic prefixes and suffixes, ktiv
    male/haser, part-of-word, advanced prefixes/suffixes, ignore gershayim,
    typos (שגיאות כתיב), match nikud, match te'amim. Ported from Otzaria's
    code (`hebrew_query.rs`, `quote_expansion.rs`), all inside the walk:
    - **Quote-free terms** (always, unless `exact_quotes`): an index term also
      matches by its quote-free form, so `רמבם` finds `רמב"ם` (Otzaria's
      quote-free twin token, done at query time; the index keeps no twin).
      `רמב"ם` typed still needs the quote unless `ignore_quotes`. A wildcard
      or `%` word reads quotes as zero width then (issue #55: `רמבם*` finds
      `רמב"ם` too; a wildcard never finds fewer lines than the word alone).
    - **כתיב מלא/חסר**: Otzaria's י/ו rules: internal letters only, one
      deletion per run, no adjacent insertions, 3-letter words only take ו
      after the first letter, no י/ו dropped before a final ה (מצות ↔ מצוות,
      also מצת as in Otzaria; אותו ↛ אות; שבת ↛ שבות). Cap 32 (16 with
      grammatical options).
    - **סיומות דקדוקיות**: Otzaria's suffix table (not FtsLib's `%` table),
      past-tense endings for 3–4 letter roots, final letter in its base form
      (מלך → מלכים), final ה → ת/ות (תורה → תורתו).
    - **Root floor**: grammatical prefixes and suffixes need a root of 3
      letters (אב ↛ אבות, ית ↛ בית); abbreviations are exempt (ר' → ר'ים).
    - **קידומות דקדוקיות**: Otzaria's `prefix_group`, three optional slots:
      one of ו מ דא כש כ ב ש ל ה ד, then one of כש כ ב ש ל ה ד, then ה
      (up to 5 letters: דאכשה־); Aramaic prefixes add א to the first slot.
      Composes with the advanced prefix window (union, as Otzaria's lead).
    - **Advanced prefix / suffix window sizes**: by default 5 letters before / 7
      after a word of up to 3 letters, else 3 / 5; `prefix_max_letters` /
      `suffix_max_letters` (global or per word) set them. The engine holds no
      app's windows: Otzaria's profile (`OtzariaSearch`, otzaria/lib) sends
      Otzaria 7.6.2's `user_prefix_window` / `user_suffix_window` per word,
      5 / 4 / 3 before and 7 / 6 / 5 after a root of 1 / 2 / 3+ chars (ABI 90;
      the option `otzaria_affix_windows` is gone).
    - **Part-of-word window**: 3 letters a side, 2 for a word of 4+ letters
      (`part_of_word_max_letters` sets it); also for advanced prefixes and
      suffixes together. Option `window_per_form` (default off; Otzaria's
      profile sets it, as Otzaria applies the window per root): the window is
      decided per core form (ktiv variant, typo root, ending swap) from that
      form's own letters.
      Note (maintainer): a fixed window is no longer what keeps the result
      sane. The capped walk keeps the best-ranked forms, which is the
      integrated, dynamic limit; the window only bounds the letters a form
      may add.
    - **Any-letter windows** (advanced prefixes / suffixes, part of word):
      Otzaria's `AFFIX_LETTER`: each unit is a Hebrew letter U+05D0..U+05EA,
      a Yiddish ligature U+05F0..U+05F2 or a geresh / gershayim (`'` `"`),
      never a Latin letter, a digit or another script. The window before
      the root also takes Otzaria's `NOTE_DIGITS`: any ASCII digits ahead of
      its letters (a glued footnote number), free of the letter budget; the
      window after the root takes none (issue #2 H05). In vocalized
      matching (typed, required marks; every other mark free) a free mark
      follows a letter: never before, between or right after those digits,
      nor before the word's first letter (Otzaria's vocalized
      `[0-9]*(?:letter marks*){min,max}`).
    - **שגיאות כתיב**, three behaviours, chosen by `typo_mode` (letters
      counted without quotes/marks; ≤2 letters never take a typo):
      - `edit_roots` (default, ABI 90): a lone word of 4+ letters whose only
        option is typo gets edit distance 1 as edit states of the walk.
        Otherwise every single-letter edit of the typed form (as below, the
        last letter's edits included, with the ordinary affix rules of the
        edited root) is a core form of its own; no sampled list, no ktiv
        variant of an edited root; 3 letters: the letter confusions as core
        forms. When the expansion overflows the cap the forms without a typo
        come first (rank 0), then the typos (rank 1). Being core forms, the
        typos of part of word / advanced prefixes / suffixes reach the FM
        sidecar.
      - `sampled_list` (old name `otzaria`; exactly Otzaria engine 7.0.1,
        otzaria_search_engine 5babbce, issue #36; Otzaria's profile sets it):
        a lone word of 4+ letters whose only option is
        typo gets edit distance 1 (substitution, deletion, insertion,
        adjacent transposition: Otzaria's Levenshtein-1 scan). Otherwise
        (another option, a phrase word, or 3 letters) Otzaria's sampled list
        `generate_typo_variations`: confusions (א/ע/ה, ח/ה, ו/ב, כ/ק, ט/ת, ס/ש, צ/ז) and adjacent
        transpositions, then deletions, then insertions of its 13 letters;
        3 letters only confusions; at most `typo_list_max` roots (default
        128; Otzaria's profile sends 64 for a word of a phrase), each
        through the other options. From 4 letters also every single-letter
        edit of the typed form (`generate_typo_edits`): a Hebrew letter
        (U+05D0..U+05EA, U+05F0..U+05F2) substituted or inserted, an adjacent
        transposition or a deletion, through the other options but never
        from a ktiv variant (a second edit); plain, the Aramaic ending swap
        is applied to each edited root (Otzaria's order). Each edited root is
        a core form of the same walk's trie, so its affixes are derived from
        the edited root itself, as Otzaria's `word_to_pattern` does (final
        letter base form, root length, verb suffixes). An edit of the last
        character (substituted, or a letter inserted at the end) is
        Otzaria's typo wildcard, no letter: such a root takes no final-letter
        or final-he rule and no Aramaic swap, verb suffixes are allowed, and
        any letter (a final one too) may precede a suffix.
        When such a word's expansion overflows the cap, Otzaria's branch
        priority (`collect_ranked`, 653781c) decides: the forms matched
        without a typo first, then the sampled list, then the edits (the
        walk's overflow rank; tantivy's ranked cap walks the whole dictionary
        once and keeps the best by that rank, so the kept terms are the same
        as when every match fits).
        Vocalized, the edits come from the mark-free base and match under
        any marks (Otzaria's free-mark edit branches), no Aramaic swap.
        FtsLib mode is unchanged (it has no typo option).
      - `full_edit1`: edit distance 1 for every ≥4-letter word in every
        combination; 3 letters only the confusions.
      The edit distance is edit states of the walk automaton's core phase;
      the edit roots, confusions and sampled list are core forms of the same
      walk's trie. Either way one
      walk per word, shortest-first and capped, with the matched-terms sink.
      Not ported: Otzaria's char budgets (`MAX_TYPO_EDIT_CHARS`; its
      `MAX_PATTERN_CHARS` for a user regex is the host's check) and the edit-root count cap, which only trim
      regex text it compiles; so its 7.0.1 fixes for options narrowing
      each other (Aramaic prefixes as one lead, ccefc81 / bf684bc) hold
      here by construction (one walk, no text budget), tested with
      Otzaria's cases.
    - **Plain fast path**: a word whose options only add core forms (none,
      ktiv, Aramaic endings, the typo roots) walks the core trie alone, with
      no per-byte option checks.
  - **Length limits are set by the caller** (Otzaria), as plain ints; unset
    means the default:

    | Option | Default |
    |---|---|
    | `PrefixMaxLetters` | 5 for a word of up to 3 letters, else 3 (Otzaria's profile: 5 / 4 / 3 for a root of 1 / 2 / 3+ chars, marks not counted, its `user_prefix_window`) |
    | `SuffixMaxLetters` | 7 for a word of up to 3 letters, else 5 (Otzaria's profile: 7 / 6 / 5, its `user_suffix_window`) |
    | `PartOfWordMaxLetters` | 3 per side (2 for 4+-letter words; per core form with `window_per_form`) |
    | `GrammarPrefixMaxLetters` | none (Otzaria's full set, ≤5 letters) |
    | `KtivMaxVariants` | 32 ktiv variants per form, every option set (Otzaria's profile: 16 with grammatical prefixes / suffixes or Aramaic prefixes, its `spelling_limit`) |
    | `TypoListMax` | 128 (`sampled_list` only; Otzaria's profile: 64 for a word of a phrase) |
  - **Wildcard** (`*`, `?`) with no FtsLib limit (appendix F): any number
    of letters (one included), a `*` matches any number of characters, any
    number of `?`s; the walk cap (`max_expanded_terms`, shortest first, one
    cap across segments) is the only limit. Rejected (the slot is skipped):
    only a pattern with no required letter (`*`, `?`, every letter
    optional), which would match every term. Named difference from FtsLib
    (see "Differences from FtsLib").
- **Words + flags, no query syntax (appendix H).** The library reads no
  query syntax: each app parses its own (`*`, `?`, `~N`, `%`, `-`, `|`,
  `"..."`, `>N`, `/regex/`) into words with flags. What stays in the
  library is text normalisation (`search::term_expansion::word_terms` `word_terms`): the word
  rule cuts a word into sub-words exactly as the index tokenizer (maqaf,
  punctuation; `*` / `?` count as word chars in a wildcard), quotes and
  marks fold as in the index, and a literal of 128 bytes or more is
  `QueryTerm::Unindexed` (no term, one position, see the proximity item).
  On an index that keeps marks a plain word keeps its typed nikud /
  te'amim (vocalized search). The paired-reading reduction `(X) [Y]` -> Y
  is a host text helper (`se_reduce_paired_readings`). FtsLib's syntax
  parser lives in the test-only crate `dev/ftslib-query-syntax`
  (`tokenize_query`, `quoted_phrases`, `terms(q)`), and in the C# demo's
  `Host/FtsQuerySyntax.cs`.
- **User regex queries `/.../`** (`search/_regex.rs`, Otzaria's
  `search_regex.rs` `parse` / `fold_pattern` / `prepare_term_part` and its
  `term_automaton`; the app decides a regex and its kind (ABI 48: the
  `user_regex` option and `se_user_regex_kind` are gone) and sends one
  `regex` word per word, or `line_regex` for the line kind (Otzaria's
  `parse_user_regex` is available to it as the text helper
  `user_regex_plan`); C# carries only `SearchOptions.LineRegex` (ABI 71), the word kind is not in C#):
  - Detected when the trimmed query is longer than 2 chars, starts and ends
    with `/` and has no slash next to a space between the outer slashes
    (`/a/ /b/` is two words). The whole query is the regex, on its own:
    word options, distance, negative query and phrase alternatives do not
    apply (as Otzaria). An invalid pattern (syntax, over 10,000 chars (a
    safety bound; Otzaria's 300 is its profile's check, `parseUserRegex`), only
    anchors/spaces, too complex) is searched as plain text with every
    option, as Otzaria's app does (the Dart demo asks the kind first).
  - Folded like the index text (marks dropped, maqaf/paseq a space, quotes
    ASCII, presentation forms decomposed), parsed case-insensitively in the
    Rust `regex` dialect, edge word boundaries and spaces dropped, split on
    whitespace separators (a space run, `\s`, `\s+`). An edge `^` / `$`
    anchors the LINE (Otzaria 7.0.0, issue #35): the pattern becomes a
    line pattern (below); an anchor on the wrong edge (`/$a/`, `/a^/`) is
    invalid.
  - Each word compiles like Otzaria's: classes narrowed to its term
    alphabet (quotes, digits, a-z, Hebrew letters), lazy made greedy,
    bounded repeats above 7 unbounded (a second, aggressive pass when the
    cost is too high), an anchored dense DFA (`regex-automata`), and a
    verifier (`\A(?:narrowed)\z`) when relaxing let in more terms.
    The DFA is walked over the term dictionary (`GroupSpec::Regex`,
    `HebrewRegexQuery`), whole-term, quote transparent, verified at each
    match, with the matched-terms sink. One word (Otzaria's `Word`): that
    term set. Several words (`/abc de.*/`): each its own word walk (cap,
    sink, shortest first), AND-ed like plain words, anywhere in the line and
    in any order; distance and order only from the search's distance options
    (`max_word_distance`, `require_ordered`, `proximity`; with positions
    from the postings, without them checked on the text by the locator).
    (ABI 46; was `"sequence"`.)
  - Named difference from Otzaria: its `Sequence` kind (several words = one
    adjacent phrase in typed order) is gone; several regex words are AND-ed
    and only the distance options place them (appendix E, "Search flags and design appendices"). Otzaria's book-view
    matcher (`UserRegexMatcher`) and its `user_regex_plan` helper keep its kinds.
  - Deviations, named: the cap is ours (`max_expanded_terms`, default 2000, shortest first,
    like every walk) where Otzaria takes up to 10000 terms (a sequence
    8192 per word) in dictionary order under postings budgets, and reports
    `truncated`; ours reports the cap through the search's truncation flag. Narrowing to Otzaria's term
    alphabet means a letter outside it, literal or class (an accented
    Latin letter, Cyrillic, Greek), never matches (as Otzaria). A byte
    class (`(?-u:...)`) is invalid, as Otzaria. The low-level request's
    `{"kind":"regex","pattern":...}` takes a pattern as is (no folding, no
    case folding, no 300-char limit; still whole-term and size-bounded). Otzaria's sequence may also continue onto the next line: that
    part is deferred with cross-line matching. An index that keeps marks
    reads the term marks as zero width (`MarkFree`), so the folded pattern
    matches what it matches on the mark-stripped index.
  - Otzaria's `Line` kind (`CrossSpace`: an explicit space class such as
    `[ ,]`, an edge `^` / `$`, inner anchors or `\b`, a wildcard-only word among several).
    In one book's text (the book view): Otzaria's `prepareUserRegexMatcher` / `findMatches`
    (Dart, `otzaria/lib/otzaria_text.dart`, over the C ABI `se_term_regex_*` /
    `se_line_regex_*`; `engine/src/search/_regex.rs`: `LinePlan`, `LineView`).
    Over the whole library (ABI 71, `line_regex` on `search` / `se_search*`; Otzaria's
    `run_line_search`): `LineIndex::line_regex_search` (`_regex.rs` `line::library`).
    Candidates: each clause's fragments give the index terms that can hold them (a fragment
    not anchored at a word start through the FM sidecar's substring rows when every part has
    one, else a dictionary walk over the fragment's automaton; marks read as zero width on a
    keep-marks index); a clause with too many terms (`CLAUSE_MAX_TERMS`) or postings
    (`CLAUSE_POSTINGS_CAP`) is not selective and dropped; the kept clauses are AND-ed rarest
    first, plus the lines flagged as holding a word too long to index (`LINE_FLAG_LONG_WORD`).
    On an index with positions the candidates are also narrowed by WHERE the words sit
    (`engine/src/search/_line_shape.rs`, Russ Cox's regex-to-index-query method taken to
    words and positions): the pattern's syntax tree compiles into an OR of chains of word
    atoms (a fixed word, whole or cut by the pattern: prefix / suffix / infix; or a word
    pattern of letters and letter classes, walked over the dictionary), with the positions
    allowed between consecutive atoms bounded by what the pattern can match between them
    (a separator: at least one word apart; at most one more than the words that can start
    there, unbounded after `.*` / `\S+`); `^` puts the first atom within 2 positions (an edge
    enumerator) plus the words that can start before it of the line's start, `$` the last
    within as many of the line's last content word (`line_last`, already in the index);
    alternation is an OR, a repetition's further copies and optional parts widen gaps, an
    atom naming too much is dropped and the gaps around it add up. `ShapeQuery` checks a
    chain on the atoms' positional postings (an atom's terms as a union: the spellings holding at
    least an eighth of its docs asked directly, the rest a min-heap, so an open atom of hundreds of
    terms moves only the postings behind each step; `$` read first on the last
    atom, then each atom's positions only when the chain gets to it); a stretch that can hold no
    separator or quote (`[א-ת]+`) counts as one word at most; a lone atom with no edge bound
    reads no positions (the word clauses already ask for it); a word clause the chains imply
    (every chain has an atom whose terms are all the clause's) is left out, its postings not read
    twice. A `\S+` between two words bounds no positions: `,` `-` maqaf `:` `(` inside it split words
    and every word takes one position whatever separates it. A pattern that spans the whole line
    (`^...$` on every path) with a bounded number of words (`/^.{3} .{3}$/`: at most 4) also asks
    the `line_last` fast field for at most that many (+ 2 for a leading enumerator `^` may skip): a
    pattern with no fixed word no longer names every line. No index change; the host's texts only confirm
    the candidates. A property test (random patterns over a random library,
    `line_regex_candidates_hold_every_match`) checks the candidates hold every match a brute
    force run finds.
    No selective clause: every line is a candidate (Otzaria's full scan). The candidates
    stream in catalog or generation order (resume, book filter and scope as any search;
    relevance order is not defined for a regex: catalog order with notice
    `line_regex_catalog_order`). The hits are CANDIDATES: `count_needs_text` is true and the
    host's texts decide them, the same feed as distance / order (`se_search_locate_batch`:
    null = not a match; `se_search_count_batch` for the exact counts). The snippet is the whole
    line, each regex match marked with term id 0 (the pattern). Every matching line is kept
    unless the request sets `max_hits` (ABI 90; Otzaria's profile sends its `MAX_LINE_HITS`,
    100,000, for a line regex): the count that meets one more passing line
    (`count_batch`) drops it and the hits after it, ends the stream and sets `truncated`
    (exactly `max_hits` matches: not truncated, as Otzaria) (C#
    `SearchSession.GetInfo().Truncated`, `HitCount` / `IsComplete` refreshed by `CountBatch`;
    Dart `SearchSession.info().truncated`, the Library's last `ResultList.truncated`).
    Unverified candidates are never counted (the ABI 45 reason the line kind was rejected).
    Memory: the candidates stream with back pressure (the producer is at most one batch ahead
    of the hits the host took in), read by the same scan as a word search ("Streamed orders"
    under "Cancellation and streaming"), so a pattern with no selective word never holds
    every line. Otzaria's 5,000-candidate fetch (`CANDIDATE_FETCH_LIMIT`) has no counterpart:
    the stream is windowed.
    - Plan: the regex with a word boundary implied on each edge that can
      be a word char, plus a prefilter without word-boundary assertions;
      run on Otzaria's line view (markup removed, nikud / te'amim dropped,
      maqaf / paseq / sof pasuq / nun hafukha / `|` a space, spaces
      collapsed, quotes ASCII, presentation forms decomposed, lowercase),
      with a map from the view back to UTF-16 offsets. Word breaks follow
      the index's scanner (issue #15): a tag breaks where the scanner breaks
      (block tags, `<sup>` / `<sub>` unless a hanging letter mid-word),
      other tags vanish, and every entity or bare `&` is a space (Otzaria's
      view drops non-space entities and keeps a bare `&`; that would glue
      words the index keeps apart, so a pattern cannot match a literal `&`).
    - Line anchors (issue #35, Otzaria 7.0.0 as is): `^` / `$` (also
      `(?m)`) hold at the line view's edges AND past leading numbering
      (`(x) ` / `[x] `) or before closing numbering (`{x}`), the edges
      `line_edges::content_range` finds; a `[x]` glued to the word is part
      of it and is not skipped. One match per anchor: where the pattern
      holds past the enumerator, the match needing the raw edge is dropped
      (matches that need no anchor stay), so the enumerator is not marked.
  - Measured (full index, C# demo `count --regex` before the C# package
    dropped user regex, positions / no
    positions): a one-word pattern with `?` 102,774 lines in 209 / 284 ms;
    a broad `.*` word (capped) 707,649 lines in 285 / 216 ms; a two-word
    sequence 15,228 lines in 122 ms / 0.05-0.12 min (20k texts fetched from SQLite and validated; run to run); a leading
    class `[...]+` suffix 44,780 lines in 0.04 min; `\w{2,5}` (capped)
    6,265,804 lines in 0.07 / 0.05 min; a verified `\w{1,30}` + suffix
    44,780 lines in 0.08 / 0.04 min.
- **Snippet locator.** A step-for-step port of FtsLib's
  `PreparedQueryGroups`, `SnippetWindowLocator` and `SnippetDescriptor`.
  Offsets are UTF-16 (.NET/JS string indices).

### seforim-engine (with its C ABI, ffi.rs)
- **One word model** (no option): FtsLib's, which is now Otzaria's (see
  the tokenizer). A one-letter word or digit run is a query slot of its own,
  matched at its position (`a x b` checks `x`), and every word counts in
  distances, on both index flavours. The `word_model` option of the
  previous version (ftslib 2..29 letters / otzaria) is gone: nothing
  differs any more once FtsLib counts every word.
- **Book updates are atomic by host policy** (issue #32): one book update = delete
  its lines + add its new lines + ONE commit. Never commit, `merge_all` or
  `se_writer_merge_and_close` (C# `MergeAndClose` / Dart `mergeAndClose`) in between. A crash before
  that commit leaves the old book whole (a tantivy commit is atomic). Use the commit
  payload as the host's pending/done record (e.g. the last finished book) to resume.
  The book's delete is one call, `LineWriter::delete_book` (issue #29, below). Tested in
  `dev/engine-tests/book_update_atomicity.rs`.
- **Cancelling a merge or a sidecar build** (issue #55 item 199). `LineWriter::merge_all_cancellable`
  and `LineIndex::build_fm_sidecar_cancellable` take a `CancelToken` (C ABI: the last argument of
  `se_writer_merge_and_close` and `se_index_build_fm_sidecar`, null = none; C# a `CancellationToken`;
  Dart `cancel:`). The merge fails with `Cancelled`: the commit is kept, the index keeps its
  segments, the partial files are removed, and the next open's background merge or merge call
  does it. The sidecar build writes nothing: searches walk the dictionary until the next build or
  the automatic repair. Checked every 4096 terms of the postings, once per 65,536 docs or stacked segment
  of the doc store and between the segment's parts (one term's postings and the fast fields are
  not interrupted inside); every 65,536 terms and between the stages of the sidecar. A full build's
  merges as it went and the background merge stop the same way. A merge tantivy's own merge
  policy started before (a writer of an update) is not cancelled; it finishes on its thread.
- **Per-book updates and the background merge** (issue #29, Otzaria's rule). Engine:
  `LineWriter::delete_book(book_id)` deletes every line of a book (a delete query on the
  `book_id` fast field, no new index field; C ABI `se_writer_delete_book`, C#
  `SeforimIndexWriter.DeleteBook`, Dart `IndexWriter.deleteBook`; the books deleted together
  before the next add or commit go as ONE delete query that reads the `book_id`
  column once per segment, issue #55 item 92), and
  `LineIndex::start_background_merge(book_order)` runs the FULL merge to one segment on its
  own thread at background priority, then rebuilds the FM sidecar; searches go on and switch
  to the merged segment when it is published (atomic). No book order = a plain merge
  (positions kept; same memory as `merge_all`; it runs on tantivy's merge thread in the
  background mode). A book order = a REPACK: the re-sort's one reordering merge (above, same
  memory as a plain merge) that renumbers every position densely in that order. The
  request is recorded in `background_merge.json` beside the index and removed when done;
  `LineIndex::open` restarts an unfinished one, or merges an index left with several
  segments (resumability = restart: a merge is atomic, partial files go at the next
  writer's garbage collection; best effort, a read-only index still opens). The merge is
  per index directory in the process: a merge left running by a closed handle is still
  stopped and waited for by the next handle's writer, and closing one handle while another of
  the same directory is open leaves the merge running (only the last handle's close cancels
  it; issue #55 item 82). `resume_background_merge` leaves a merge that is already running
  alone and returns false (item 81); a wait on a merge waits for that run only, never for a
  later one (item 83); a cancelled merge stops before and during its sidecar build (item 90).
  `record_background_merge` records without starting (a host records a repack BEFORE its
  update, so a crash mid-update still repacks). Opening a writer stops a running merge first,
  at its next check (below), so the one-writer rule holds. C ABI `se_index_start_background_merge(index, ids|null, count, flags)` (flag 1 =
  record only), `se_index_background_merge_state` (bit 0 running, bit 1 pending),
  `se_index_wait_background_merge`, `se_index_stop_background_merge` (ABI 9); C#
  `SeforimIndex.StartBackgroundMerge` / `RecordBackgroundMerge` / `BackgroundMergeRunning` /
  `BackgroundMergePending` / `WaitBackgroundMerge` / `StopBackgroundMerge`, Dart the same in
  lowerCamelCase. Hosts (C# `LineIndexAdapter.UpdateChangedBooks`, demo `update [--wait]
  [--watch]`; Dart `updateChangedBooks` in `otzaria/demo/lib/update_command.dart`, demo
  `update [--wait] [--watch]`): the payload records each book's seforim.db
  `book.contentHash` and line counts (a complete build of a DB with that column stores them with its last commit:
  C# `LineIndexAdapter.BuildLines`, `OtzariaIndexBuilder`, Dart `index_builder`); on app start and on a DB change (`--watch`: the DB file stamp,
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
  without `book.contentHash`, an index format change or an index without the record
  is refused (`Applicable` / `applicable` false) and the host rebuilds in full (`BuildLines` builds a complete
  index without the record again when the DB has the hashes); an Otzaria-format index of a DB without the
  column stays while the DB is the one it was built from. Tests: `dev/engine-tests/units/index/merge_updates.rs`
  (same-count update keeps every other line, grown and new books repacked, removed book,
  restart on open after a crash, writer stops the merge), C# selftest "per-book update",
  Dart `otzaria_demo/test/book_updates_test.dart` (both: changed / grown / removed books,
  a crash between two books' commits, positions and resume after the merge). Not measured
  on the full DB yet.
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
  200 MB, a plain one-segment merge 198 MB (before this fix the re-sort's merge took
  794 MB: whole fast-field columns and the new positions held at once, 16-24 bytes per
  line in the plan, unbounded per-term buffers); time 1.91 min with the sidecar (was
  1.46-1.77 min). The FM sidecar rebuild after it peaked at 770 MB, the same as a build's
  sidecar step; since issue #20 it peaks at 123 MB (see FM-index sidecar). Tests: `dev/engine-tests/units/index/sort.rs`,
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
  `_rollback` / `_merge_and_close` (the C ABI adds lines through the borrowed
  `LineRef` / `LineWriter::add_ref`, so a line's text is not copied before indexing;
  `LineWriter::add(LineDoc)` is the owned form, issue #55 item 96), `se_index_build_fm_sidecar` /
  `se_index_has_fm_sidecar`, `se_index_num_lines` (a cheap count, no JSON; C#
  `SeforimIndex.NumLines`, Dart `numLines`), `se_index_reload`. One shared
  reader per open index (issue #22): every search, count and sidecar check
  takes its searcher from it; the index's own writers reload it after every
  commit, rollback and merge (no file watcher), and a running search keeps
  the snapshot it started with. A commit is reported by its durability: if
  the reload after it fails, the commit still succeeds, searches keep the
  previous snapshot and the next search or count retries the reload (Rust
  `LineIndex::reload_pending`; `se_index_reload` forces it and reports the
  error). After every commit, rollback and merge, and when a writer opens,
  the writer deletes the files no snapshot uses any more (issue #29: merged-away
  segments and their `.fmi` sidecars stayed on disk for good, doubling the
  index), plus leftover sidecar build temps (same rule as on open). A search still holding an old snapshot keeps reading it; a file
  that could not be deleted then is retried at the next write or writer
  open. When another process or another handle on
  the same directory writes the index, the host calls `se_index_reload`
  (C# `Reload()`, Dart `reload()`) or reopens. Releasing memory (issue #40,
  Otzaria's `releaseMemory`): `se_index_release_memory` (C# `ReleaseMemory()`,
  Dart `releaseMemory()`, also on `SearchWorker`; `LineIndex::release_memory`)
  drops every rebuildable cache without closing the index: the FM sidecar
  mapping, the line-search long-word flags, the cross-line boundary lines and the
  book maps kept per segment and the reader's segment readers (a fresh snapshot). A user regex's words are
  compiled once per request and kept only while it runs (no process-wide cache).
  Each reopens lazily on the next search. Running searches and open sessions
  keep the `Arc`s they hold, so a mapping is freed only when its last holder
  ends; safe to call mid-search (C ABI 12). Cold start: `LineIndex::open` registers a warmer on its reader: after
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
  come back (an empty set = no hits). Checked per doc on the `book_id` fast
  column during collection, so it covers the main query, phrase
  alternatives and exclusion alike.
- **Filtered search by catalog position** (issue G-K1, C ABI 14):
  `position_ranges` (`[[first, last], ...]`, inclusive, any order, overlaps
  allowed; C# `PositionRanges`, Dart `positionRanges`): only lines whose
  position lies in a range come back (an empty list = no hits). Same check
  as the book filter (one `HitScope` per doc on the fast columns, both must
  admit the line), so it covers every way of matching, cross-line pairs (by
  their first line) and the counts. A catalog-ordered scan
  jumps between the scope's doc ranges instead of checking every candidate.
  Each book's first and last doc is read from a segment's book column once
  and kept by segment id (`LineIndex::book_docs`, a `PerSegment` as the
  cross-line boundary docs: at 64 segments those outside the search go; 20
  to 40 bytes per book of the segment), deletes and attached peers included.
- **Filtered search by lines of a book** (an in-book search, C ABI 93):
  `line_ranges` (`[[book_id, first_line, last_line], ...]`, inclusive; C#
  `LineRanges`, Dart `lineRanges`): a line counted from 0 in its book's
  position order (seforim.db's `lineIndex`; a user document's line). The
  index resolves each book's least live position (this index, then its
  attached peers) and adds the line numbers, before the search
  (`LineIndex::request_of`), so the ranges become `position_ranges` (ANDed
  with any given) and `books` (ANDed too): `max_hits`, paging and the counts
  hold only lines in range. A book with no live line, or an empty list, gives
  no hits. A list of lines is a range each (`(book, line, line)`).
- **Skip held positions** (FtsLib's `skipPositions`, C ABI 40):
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
  `dev/ftslib-parity/substring_fixture.py` (a 3,200-line fixture: acronyms, nikud,
  maqaf, inline tags; 71 cases of one to 40 ranges) run through `FtsLibDump
  substring` and `SeforimSearch.Demo substring`, compared by
  `substring_compare.py`: identical on both index flavours (19 declined,
  929 candidates).
- **Decline instead of truncating** (issue G-K1): option `decline_over_cap`
  (C# `DeclineOverCap`, Dart `declineOverCap`): when any word's expansion
  exceeds its cap the search returns no hit and `declined` (C ABI
  `se_search_info` `"declined"`, C# `SearchInfo.Declined`, Dart
  `SearchInfo.declined`, Rust `SearchResult::declined`) instead of the capped
  hits, so the host answers by reading the lines itself. An FM-sidecar
  expansion declines before any doc is read; a walk's cap is known after its
  scorer is built. Walks a scorer skipped run before the caps are read: cross-line, every word's
  and (under a cap) every excluded word's, on every segment; a same-section excluded phrase
  (`same_section_adjacent`), every word's under a cap. Off: capped hits + the truncation flag (unchanged).
- **Exact totals and per-book counts** (Otzaria's `count` /
  `count_by_book`): the number of lines that pass EVERY filter (distance,
  order, proximity, phrase alternatives, negative query), in all and per
  `book_id`. Rust `SearchResult::counts` / `count_batch`, C ABI
  `se_search_count_needs_text` / `se_search_count_batch` /
  `se_search_count_batch_passing` (ABI 80: also which texts passed and were counted, so the
  host locates only those; Dart `countBatchPassing`, used by the library's line regex pages, and
  `countBatchPassingBytes`: the same over UTF-8 bytes, which the library uses straight from seforim.db
  on an index without text parts, so only the lines that pass become Dart strings; a footnote's or a
  user document's line in the batch is read as a string, alone) /
  `se_search_counts` (JSON `{total, books:[[book_id,lines]], validated,
  exact}`), C# `SearchSession.CountNeedsText` / `CountBatch` / `GetCounts`
  (demo: `LineIndexAdapter.CountByBook`, command `count`), Dart
  `countNeedsText` / `countBatch` / `counts()` (demo `--count`).
  - **Without collecting the hits** (ABI 86, issue #50 NE-023): Rust `LineIndex::count` /
    `count_options`, C ABI `se_search_count(index, request, len, token)` (JSON `{total,
    books, exact, truncated, declined, notices}`), C# `SeforimIndex.Count`, Dart
    `SeforimIndex.count` / `SearchWorker.count` / `SeforimLibrary.count` (`counts` uses it when
    exact). When the query alone decides the lines (no cross-line, no rule left to the texts or
    positions) it counts them as the query yields them, per segment in parallel, the `book_id`
    column read per kept line, no hit list; otherwise the search runs to its end in catalog
    order (`exact` false only where the texts decide: count through a search then).
    **A poor feature, kept for Otzaria's API only:** counting the lines is the same work as
    producing them (the same walks, postings and position checks), so a count beside the
    search runs the search twice. Hosts take the totals from the search they run: its
    progressive counts (`se_search_counts`, C# `GetCounts`, Dart `counts()`) grow as the hits
    stream in and are exact once it completes. Use `se_search_count` only where no search
    runs (a count with no result list).
  - **A column's first value per hit** (ABI 86, NE-027): `LineIndex::first_values`, C ABI
    `se_index_first_values`, C# `SeforimIndex.FirstValues`, Dart `SeforimIndex.firstValues` /
    `SearchWorker.firstValues` (0 for an unknown line or no value; the peers read too).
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
  `search/_cross_line.rs`; `cross_line` in `SearchOptions` / `SearchRequest`, C#
  `CrossLine`, Dart `crossLine`, Otzaria demo `--cross-line`; off by
  default, so FtsLib mode is unchanged). A match may start at the end of
  line L and end at the start of line L+1 of the same book (L+1 = the next
  catalog position), at most one break, for every way of matching: the
  main query's rule (Otzaria's ordered or any-order proximity, per-pair
  gaps in order, FtsLib's distance / order, words anywhere, partial
  matching) and each phrase alternative (so several user-regex words under a distance rule too).
  A search with no way of two words or more (one word, or any one of the words) cannot cross a
  line: it runs as the in-line search (streamed in generation order too, no cross-line pass).
  `engine/src/search/_cross_line.rs`:
  - The two lines are one virtual line of their content words (Otzaria's
    `content_range`, `engine/src/search/_cross_line.rs`): L's positions up to
    its last content word, then L+1's from its first content word, right
    after it; a trailing enumerator of L and a leading one of L+1 (`(x)`,
    `[x]`, `{x}`, `(49):`; 1-5 letters, digits, quotes or `*`; a `(X) [Y]`
    paired reading is content) take part neither in the gaps nor in the
    matching. The rule must hold there with a matched word on each line. A line with the no-cross flag (headings; the C# and Dart
    builds set it for a line starting with `<h`, Otzaria's rule) takes part
    in no cross-line match, into or out of it; a line with no content word
    (empty, or only an enumerator) neither.
  - Candidates from each slot's lines, built from the terms the walks
    already matched (the sinks: postings only, no second walk): in order, a
    split s with slots 0..s on L and slots s.. on L+1; in any order, each
    slot on L or L+1 with a slot on each line (a per-line count for partial
    matching). Then L+1 alive in the same book, neither line flagged, the
    book filter, the negative query and the negative section scope on L
    (Otzaria applies its filters to the attributed line).
  - The pass that finds them: a shifted intersection, per segment. Docs
    are written in line order, so line L+1 is doc d+1 of L's segment: a
    pair is a doc d holding the L side's slots while doc d+1 holds the L+1
    side's. Each slot's postings (a `DocUnion` of its matched terms) are a
    tantivy docset on L and, shifted one doc down, on L+1, and tantivy's
    intersection (`intersect_scorers`, leapfrog driven by the rarest list)
    runs over them: in order slot 0 on L, the last slot on L+1, the others
    on either; in any order every slot on either. At least `min` of k
    slots: the union of the k - min + 1 rarest slots (one is in every
    pair; tantivy's min-should-match `Disjunction` walks every doc of every
    clause, `query/disjunction.rs` `advance`), the other slots asked at each
    candidate. So a common word beside a rare one (`או שהושיבה` with
    part-of-word: thousands of terms for `או`) is only sought where the
    rare one is, as in an in-line phrase (the bitmap pass before it read
    every slot over every line through a `SimpleUnion` that visited every
    term per line: 22-62 s for such queries in issue #55). At a candidate
    the slots' postings already sit on d and d+1: d+1 must be alive at the
    next position; when the pairs are decided on positions and the rule
    bounds a crossing match's span (an ordered proximity's gaps plus one
    each, an any-order window, FtsLib's distance plus one per slot but the
    first: `Matcher::cross_span`), a slot counts on L only with a word
    within that span of L's last content word and on L+1 only within it of
    L+1's first (a crossing match holds a word on each line; 7.6.2 reads
    this from its `lineEdge` field, here from the positions). A boundary
    line, whose next line is not its next doc (before a deleted doc; on
    several segments also a segment's last doc, a gap in the positions or a
    position two lines share), has its next line found by position (a
    galloping search in each segment) and its pair decided on the same
    slots, rule and line checks; one outside the search's books or
    positions is not looked up. On one segment with no deletes there are
    none. Which docs are boundary docs depends on no query: a segment's
    position column is read for them once, at the first cross-line search
    over it, and the docs are kept on the index that leads the search
    (`BoundaryDocs`; 4 bytes each: a few per segment in catalog order, at
    worst every line of segments whose lines interleave) until the
    segment's deletes change; `release_memory` drops them. So a search costs by the
    number of boundary lines, not of lines. They are not found by bisection
    (p(b) - p(a) = b - a): live lines of two books may share a position
    until a per-book update's repack, which can hide a gap. Every line index
    is sorted by position (the sort role is required), so no lookup table
    is needed. A streamed search keeps the docsets from chunk to chunk, and
    jumps over the lines outside the books it reads (their doc ranges).
    The pairs' positions are then read again. A test checks the pass
    against a brute-force text reference
    (`cross_line_pass_equals_text_reference`: every line located alone, else
    joined with the next one, on its text; hits, crossed or not, and counts,
    on one segment, on two to six (one updated line in a segment of its own) and a
    build on three indexing threads, both flavours, a rare word and
    wildcards beside common words, at least 2 of 3 slots, filler words away
    from the edges; `cross_line_streamed_chunks_equal_one_pass`: a streamed
    search's chunks equal one pass; `cross_line_common_slots_streamed_equal_one_pass`
    on 102,000 lines; `cross_line_boundary_lines_follow_every_change`: one
    open index through deletes, updates, peers and a merge;
    `cross_line_boundary_reads_do_not_grow_with_the_index`).
  - In-line wins: a line found in-line is not a cross-line hit (removed
    from the candidates when the in-line hits are exact; otherwise the
    text check tries the line alone first).
  - Exact check: words anywhere and partial matching are exact from the
    slots' lines (unless an enumerator sits at the break: then the text check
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
    refused with cross-line. The candidates come from the union of the
    segments' matched terms; every word is walked in every segment for them,
    also where an AND stops before it (its first words share no line).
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
    the hosts (C ABI 44): the engine stores the u64 scope key a host gives
    per line and knows no headings, and the C# wrapper only passes the key
    it is given (`LineDocument.ScopeKey`; unset = the line's own scope). The
    apps compute it while a book's lines are fed in order: C# `SectionScopeKeys`
    (kitveihakodesh/lib, `SeforimDbSectionScopes.cs`; the demo's
    `LineIndexAdapter.AddLine`), Dart `scope_keys.dart` (still in the Dart
    package's writer; moving to otzaria/lib); key = the opening line's id,
    unique across books. A footnote line (a virtual notes book) takes its
    anchor line's section (the anchor passed to the rule, set from the note
    id), as Otzaria indexes a note inside its line. A
    writer that resumes a book an earlier writer left half fed continues the
    committed section, read through the engine's generic lookups
    (`se_writer_scope_of`: a document's stored scope; `se_writer_scope_before`:
    the scope of the group's last document before a sort key; both read the
    last commit, C# `SeforimIndexWriter.ScopeOf` / `ScopeBefore`;
    `se_index_scope_of` / `_before` the current view); a per-book
    update (delete the book, feed it again) recomputes it. User documents
    (C ABI 49): each `put_document` line carries `scope_key` = the index,
    within the document, of the line opening its scope (absent = itself;
    the engine stores that line's id); C# `UserDocumentLine.ScopeKey` is sent
    as given (the app's `DocumentSectionScopes` applies the same rule per
    document, plus a new scope wherever the line's host section, a PDF page,
    changes); Dart `putDocument` still applies `ScopeKeys` itself. The engine
    holds no heading rule at all.
  - One walk per word, the word with the fewest lines first
    (`SectionWalk::find`; parts of the segments in parallel on the search
    pool). With all words asked, only the first word's sections are possible;
    with at least N of them, those of the first `words - N + 1`. Each later
    word is checked against the sections still possible, and with none left the
    rest are not read (their walks still fill the sinks). A word's lines in
    possible sections are kept on the way; those of the sections found, merged
    per segment (`DocSetQuery`), are the hits. At least 1 of the words: no
    section is read, the search is the plain OR of the words, streamed as one.
  - It reads only the docs of the search's books and position ranges
    (`LineIndex::section_ranges`; between ranges the postings are sought),
    plus, in every segment, the lines a position range's edge cuts off a
    section: a section is judged whole, the hits stay in range. A section's
    lines outside the book filter, or away from it outside the position
    ranges, do not count (before: they did): a footnote in its own notes book
    counts when the host gives that book too; an index of lines of parts has no
    such lines. The cost follows the words' lines in the scope. A later common word
    is read over the whole scope, not sought beside the possible sections: a
    section's lines may lie away from it (footnotes) and only their own keys
    say so; seeking needs a kept list of such lines, which does not exist.
    Tests: `same_section_walk_equals_a_brute_force_reference`,
    `same_section_reads_do_not_grow_outside_the_scope`,
    `same_section_in_a_segment_read_in_parts`.
    Distance, order and proximity do not
  apply; phrase alternatives still add their own lines; `cross_line` is
  ignored. Both index flavours; no text check (`count_needs_text` false).
  Relevance: the count score (1 per slot the line holds).
  - The negative query's scope (`exclude.same_section`, C# / Dart
    `ExcludeOptions.SameSection` / `sameSection`, Otzaria demo
    `--exclude-scope section`): a section holding every negative word
    (each anywhere in it; a negative phrase alternative: its words
    anywhere in it) is dropped whole, in the collector, through the same
    walk for the sections alone (same scope; a word is read until every
    possible section has it). This replaces the Dart
    demo's host-side multi-search exclusion.
  - Hosts no longer feed TOC entries (`line_toc`): the section definition
    is Otzaria's heading rule, so hit counts follow Otzaria's. Known
    differences: Otzaria caps the at-least-N section counts
    (`SECTION_COUNT_BUDGET`, a truncation flag); ours counts every section.
    A single changed line added on its own (delete + add, no book update)
    continues the committed section before it; when a line turns into or
    out of a heading, the lines after it keep their old sections until
    the book is updated. An index without the field returns a clear error;
    an index built before format `tantivy21` holds TOC entries: rebuild.
- **Resume after a position** (KitveiHakodesh 277de7a9, FtsLib's
  `afterPosition` = `rowid > position`): `after_position` in
  `SearchOptions` / `SearchRequest` (C ABI JSON `"after_position"`, C#
  `SearchOptions.AfterPosition`, Dart `afterPosition`) keeps only the lines
  at catalog positions strictly after it; None = from the start, no cost.
  - Applied while collecting: a position-sorted segment (every segment of a
    `sort_by_field` index) seeks straight to the first doc past the bound
    (binary search on the `position` column), and the collector also drops
    any position at or before it, so several segments, an update's extra
    segment and old unsorted indexes stay correct (alive bitset checked as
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
    `LineIndexAdapter.Search(..., afterPosition)`. Positions there are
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
  (`otzaria/lib/async_search.dart`): a worker isolate that opens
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
  in the host. C# `SeforimAsyncExtensions` (`kitveihakodesh/lib/AsyncSearch.cs`):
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
  No FM preload: the FM sidecar is memory-mapped (`index::fm_index::file`, as FtsLib's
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
    included. A search without a token runs the old path (no check, no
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
    doubling to 65536) and sent in the search's order as each chunk is done; a scan with no
    decision per chunk (and, cross-line, at most 64 matched terms and no negative query) reads
    those first 1024 in parts, 64, 128, 256 and the rest, so a rare result's first page does not
    wait for a thousand of them;
    a catalog or generation order reads them straight from the query's scorers
    ("Streamed orders" below); a relevance order that must score every hit, and
    a search with scores, collect first, then stream the decision. Rust `LineIndex::search_streaming` /
    `search_options_streaming` return after the first batch,
    `SearchResult::pull(min_hits, timeout)` takes more in,
    `is_complete()`; C ABI `se_search_stream` / `se_search_stream_pull`
    (ABI 4); C# `SeforimIndex.SearchStreaming`, `SearchSession.Pull` /
    `IsComplete`, `SearchStreamingAsync` / `PullAsync` (and
    `SearchBatchesAsync` / `AllHits` wait for each page); Dart
    `searchStreaming`, `SearchSession.pull` / `isComplete`, worker
    `searchStreaming` / `AsyncSearchSession.pull`, `searchStream` pages as
    they arrive (`HitBatch.complete`). Every session call (copies, locates,
    counts) works on the hits taken in so far; the counts are exact once
    complete; the cancel token stops the producer at its next chunk (the
    next pull fails as cancelled). The producer decides nothing more while
    the host holds the hits it asked for (its `min_hits`; one from the search
    call), so a page being shown has the cores. It goes on when the host asks
    for more than it holds (a pull waiting for more hits than are in, or the
    second `pull(0, 0)` in a row that finds nothing new; a host polling `pull(0, 0)` until
    complete gets every hit), and, past the first 1024 candidates and a met
    request of the host's, that ask lets it run to its end; it sleeps
    on a condition variable that the host's ask, a cancel or dropping the
    search wakes (no polling). The blocking `search` drains the stream,
    so its results are complete as before. A cross-line search streams too:
    each chunk's cross-line pairs (lines `L` from the previous chunk's end to
    the chunk's last in-line hit; `L + 1` may be the next chunk's line, read
    from the index) are decided with the chunk and merged into it in catalog
    order. An index without positions streams these two orders too: the
    scan hands out its candidates as it reads them, undecided (the host checks
    each fetched line's text, as FtsLib's FTS5 stream), so the first page does
    not wait for the last candidate; cross-line pairs without positions and
    relevance order are complete at once.
  - Streamed orders (`LineIndex::order_scan`, `Source::Groups`; issue #55 items 44,
    45, 61): one scan for words, cross-line and the line regex, on one segment or
    several, with attached indexes and scopes. The order is a list of groups of books,
    one after the other: a catalog order is one group (the request's scope), a
    generation order one per generation. A group is read by one scorer per segment
    over the group's doc ranges only; every segment sorts its docs by position, so
    the segments are merged by position a chunk at a time. Nothing is collected
    ahead: a first page reads what it shows and up to one part (64 candidates; 1,024
    when each chunk is decided on its positions) more per segment. Cross-line pairs
    are decided per chunk within the group's books and doc ranges. Consecutive
    generations with few docs share a band, read whole and sorted: the first of at
    most 4,096 docs, each next one 4 times larger, at most 1,048,576. So an order of
    one book per generation opens the query's postings a few times, not once per
    book, and its first page reads the first band, not the library. The collected
    path is kept for relevance order, scores and cross-line pairs without positions,
    and as the tests' reference (`SearchPaths::stream` off). Tests:
    `streamed_orders_equal_one_pass_on_every_layout`,
    `a_first_page_reads_a_page_not_the_library`,
    `line_regex_orders_stream_on_every_layout`.
- **Search:** every matching line in catalog order (or by relevance /
  generation, see the result order item), plus a snippet session.
  - The session locates snippets for a whole batch across all cores.
  - Batch parallelism (issue #24): a batch of texts (locate, count) runs on the caller's thread while it is small,
    and on a persistent normal-priority search pool (rayon, one thread per
    core, built once on first use; `pool::search_pool`; a host may cap its threads
    before the first search, e.g. on a phone: ABI 83 `se_set_search_threads`, C#
    `SeforimIndex.SetSearchThreads`, Dart `SeforimIndex.setSearchThreads`) from a measured
    cut-off: 32 KiB of text. Positions reads use the same pool. The old per-call
    thread spawn cost about 1 ms a batch (16 short lines: 0.04 ms, 32: 1.1
    ms); see `dev/micro-benchmarks/search_pool.rs` and `engine/src/search/searcher.rs` (section `pool`) for the numbers.
  - It applies the word-distance and order filters. A short window's
    neighbour context is the host's job, presentation only (no neighbour or
    DB logic in the engine, and no second locate).
  - It keeps the term table.
- **Search API: one `SearchOptions` object** (Rust `LineIndex::search_options`,
  C ABI `se_search` with a JSON that has `"terms"`, C# `SeforimIndex.Search(SearchOptions)`,
  Dart `SeforimIndex.search(SearchOptions)`; same field names in each
  language's casing). Callers never build walks or slot kinds: the engine
  builds one walk per word with all its options; the query syntax is the app's.
  - `terms` (appendix H, ABI 47; the only form since ABI 48): the request = words + flags, no syntax.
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
    Search-level `line_regex` = the line kind of the user regex (library search
    since ABI 71: candidates the host's texts decide). One lowering (`search/options.rs` `lower_words`); test queries
    keep FtsLib syntax through the test-only crate `dev/ftslib-query-syntax`
    (`terms(q)`: edge stars stay FtsLib wildcards, the form for hosts with FtsLib syntax and KitveiHakodesh parity; `terms_with_flags(q)`: Otzaria-style, edge stars as `advanced_prefixes` / `advanced_suffixes` / `part_of_word`);
    `tests/terms_flags.rs` checks the flags' semantics.
    Hosts (appendix H step 3): C# `new SearchOptions(IEnumerable<WordSpec>)` (`WordSpec` = `Text` +
    `Options`; `WordOptions` gained `Wildcard`, `FtsLibGrammarPrefixes` / `Suffixes`, `Exclude`,
    `Phrase`, `GapToNext`, `AlternativeWords`; no `regex`: the C# package has no user regex), Dart
    `SearchOptions(terms: [WordSpec(...)], lineRegex: ...)` (`WordSpec` with every flag,
    `alternatives` as `WordSpec` or `String`; `LexicalDictionary.expand` fills the positive terms).
    Each demo parses its own syntax: the C# demo's `Host/FtsQuerySyntax.cs` (a port of `terms(q)`:
    `-`, `"..."`, `|`, `%`, `~N`, `*`, `?`, `>N`, FtsLib's `^`; used by `LineIndexAdapter`; the
    selftest "query syntax": every parity query searches, `-word` / `>N` equal their flags); the Dart demo's `otzaria_query.dart` builds terms directly (phrase ids, regex words /
    line regex, negative words, alternatives; Otzaria's edge-star mapping `otzariaWord`).
    Removed in ABI 48 (appendix H step 5): `query`, `user_regex`, `words`,
    `exclude.query` / `exclude.words`, `phrase_alternatives[].query` (now
    `terms`), C# `SearchOptions(string)` / `ExcludeOptions(string)` / `Query`,
    Dart `SearchOptions(query)` / `userRegex` / `words` / `SeforimIndex.userRegexKind`.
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
    `match_teamim`, `typo_mode` (`"edit_roots"` default, `"sampled_list"`, old
    name `"otzaria"`, `"full_edit1"`), `ktiv_rules` (`"vav_yod"`, the default, old
    name `"otzaria"`, or `"ftslib"`: which rules `ktiv_male_haser` uses),
    `prefix_max_letters`, `suffix_max_letters`, `part_of_word_max_letters`,
    `grammar_prefix_max_letters`, `ktiv_max_variants`, `typo_list_max` (ABI 90).
    Global only: `window_per_form` (ABI 90, see the part-of-word window). Wildcard, fuzzy and `%` words take only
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
    word's own expansion cap instead of the request's; its alternatives take it
    too, unless a word alternative sets its own (issue #55).
    `phrase` on negative words (issue #55): outside the same-section scope all
    the negative words must form that one quoted phrase, and only lines
    holding it as typed are dropped (an excluded phrase alternative); any
    other mix of a negative phrase with negative words is refused.
    `fuzzy_distance` on a word (C# `FuzzyDistance`, Dart `fuzzyDistance`; 0 to
    2) makes the word and its alternatives fuzzy words at that distance
    (`GroupSpec::Fuzzy`); 0 means no fuzzy expansion and is
    Otzaria's distance-0 fuzzy word (the word itself, quotes zero-width, or its
    quote-free form's spellings: a word with a quote ORs that form's word walk,
    `GroupSpec::Any`). A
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
    negative query; its distance / order rule is only its own: none = the
    negative words anywhere in the line, ABI 90),
    `max_hits` (ABI 90: the most hits kept, in the order they are delivered;
    the one more ends the search there with `truncated`, hits the texts
    decide as the host's count reaches them; never a choice of the best; default none),
    `books`, `phrase_alternatives` (`[{terms, ignore_quotes}]`), `order`
    (`"catalog"` default, `"relevance"`, `"generation"`) and
    `book_generations` (`[[book_id, generation_order], ...]`) and
    `base_books` (`[book_id, ...]`, relevance only) and `relevance_params`
    (relevance only: `tier_boosts`, `fuzzy_exact`, `fuzzy_exact_bm25`, `fuzzy_lexical`,
    `fuzzy_edit`, `fuzzy_phrase`, each optional, default = Otzaria's values; `typed_phrase`,
    ABI 86, default none: a bonus for a line holding the typed plain words adjacent, in order,
    as typed, the hits unchanged, needs positions; an adjacent phrase gets it only when a word
    is expanded, e.g. by prefixes or ktiv, since otherwise every hit holds it), see the result order item.
  - Issue #50 options (ABI 86, all off by default: results without them unchanged; Dart / C#
    names in camel / Pascal case): `bm25_relevance` (old name `otzaria_relevance`, ABI 90; the relevance order as Otzaria 7.6.2
    ranks it: an exact word by its BM25 with its spellings as one term and the frequency not
    counted, so shorter lines first; no tiers for it; an expanded word (a walk option that adds
    forms, an alternative, a wildcard...) in the 1000/100/10/1 tiers, as Otzaria's advanced
    search; `base_books` ignored; words anywhere in the
    line score alike, catalog order), `divine_name_spellings: false` (a divine name's other
    spellings not searched), `alternatives_as_phrases` (a word's alternative of several words is
    an adjacent ordered phrase in the word's place; a one-word query or an in-order proximity,
    any order / partial / same section / FtsLib distance refused), `cap_in_scope` (with `books` /
    `position_ranges`: the expansion cap counts only terms found in that scope, so the cap and
    `truncated` are the filtered search's own), `exclude.same_section_adjacent` (with
    `exclude.same_section`: a negative quoted phrase or phrase alternative drops only a section
    holding it adjacent and in order; needs positions).
  - JSON: `{"terms":[{"text":"<w1>"},{"text":"<w2>","grammar_prefixes":false,
    "alternatives":["<w3>"]}],"grammar_prefixes":true}`.
  - The low-level `SearchRequest` (slots built by the caller) stays, for
    tests and special hosts; `SearchOptions` lowers to it.
  - A request with none of `terms`, `groups`, `line_regex` and `phrase_alternatives` (e.g. the
    `query` string removed in ABI 48) is an error over the C ABI, not a search with no hits;
    `"terms": []` (nothing typed) finds nothing.
- **Query groups** (the low-level slots): word (with options), wildcard,
  grammar (`%`), fuzzy (distance 1–3, FtsLib's range), and OR of
  alternatives.
- **Fuzzy** is the engine's Hebrew text layer's own `HebrewFuzzyQuery` (the Levenshtein DFA
  tantivy uses, built here because tantivy's wrapper cannot be built from
  outside): edits are insert, delete, substitute and a swap of two
  adjacent letters as ONE edit (Otzaria's `transposition = true`; the same
  rule as FtsLib's `Levenshtein.Distance` with the swap, optimal string
  alignment), cap `max_expanded_terms` (default 2000) across all segments, closest edit distance first,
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
    Measure with `cargo run --release -p micro-benchmarks --example fm_index_build -- <index copy>`.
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
    until the sidecar is rebuilt; this and the build error change bumped the C ABI to 5.
    The reason is read with `LineIndex::fm_sidecar_problem` (C ABI
    `se_index_fm_sidecar_problem`, C# `SeforimIndex.FmSidecarProblem`, Dart
    `fmSidecarProblem`; ABI 6). A broken file is remembered by its size and
    modification time and re-checked only when it changes, the index moves to
    another segment, or the sidecar is rebuilt (not re-opened per search); an I/O error while
    opening it is not remembered (the next search tries again; issue #55 item 106). The open
    checks the file's structure in full, never panicking on a bad file (issue #55 item 101):
    the C table ascending and ending at the text length, every wavelet tree node's rank blocks
    inside the bit-vector section, the tree walked once from the root with each node's
    count equal to its parent's zeros or ones and each leaf's to its C table range.
    `FmIndex::verify` also checks every rank block's running count and every row id
    (item 105); an existing sidecar is reused after a merge only when it verifies.
    The sidecar is opened on a search's first leading-`*` word, single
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
    `fmAutoRepair` / `fmSidecarRebuilding`; ABI 7). A drop (plain close,
    finalizer) never joins the rebuild thread: it sets a cancel flag the
    build checks between stages (and before it takes the update lock), so it
    stops promptly and never delays a drop or the process exit. The waiting
    close (`se_index_close_wait`, ABI 89, see "Close and wait") joins it. Each build writes a temp file of its own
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
    (`seforim_engine::search::term_expansion::ignore_nikud::MarkFree`, a walk state around any term automaton)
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
    cap boundary). The old exact-marks mode (`ignore_nikud` /
    `ignore_teamim`) is gone.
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
  builder). Its distance / order rule is only its own (`proximity`,
  `max_word_distance`, `require_ordered`): with none, a line holding every
  negative word anywhere is dropped, whatever the positive query's rule
  (ABI 90; until ABI 89 it took the positive query's proximity, and
  `proximity_base`, now removed, gave it under a custom spacing). A host
  whose negative query shares the positive distance sends it: Otzaria's
  profile sends its `negativeDistance ?? distance` with its any order for
  the word-distance scope, nothing for the paragraph scope.
  Options are PER WORD, as for the positive words: the global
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
  (issue #10): the Dart `LexicalDictionary` (`otzaria/lib/lexical_dictionary.dart`, over the host's SQL connection;
  Otzaria's lexical search expansion) ports `rust/src/magic/*` of
  otzaria_search_engine 5babbce (unchanged since 0d7a33f) step for step: opens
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
  `engine/src/search/order.rs`). Catalog order stays the default and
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
  **Wire format (ABI 39):** structured data is JSON by default; a host may opt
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

#### Threading and writers (issue #31)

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
  process is seen after `se_index_reload` (C# `Reload()`, Dart `reload()`) or a reopen;
  `se_index_reload_if_changed` reloads only when there is something new (below).
- **Rollback** drops everything queued since the last commit (searches never saw
  it: they see commits only). A build is searchable from its first commit; a host
  that wants lines searchable early commits early (Kitvei HaKodesh: at 20,000 lines,
  then every 250,000). A crash or kill before a commit loses only the uncommitted queue;
  the last commit stays intact.
- An index with no segment yet (created, nothing committed) answers every search
  with no hits.
- Load behaviour (concurrent searches while a writer commits) is measured by the
  benchmark's load mode (`search_report.py --load`, below).

#### Several processes on one index folder (C ABI 70, `index/locks.rs`)

Otzaria and Kitvei HaKodesh can open the same index folder at the same time
(each its own process). Searches always run; updates run one at a time.

- **Update lock** `.seforim-update.lock`: an OS file lock (flock / LockFileEx via
  fs4), so the OS frees it when the holding process ends, however it ends (no stale
  lock; Windows may free a dead process's lock a moment later). Writers
  (`se_writer_open`, auto writer, documents writer), the background merge and the FM
  sidecar repair take it themselves; within one process the hold is shared
  (reference counted), so a host's own writers and merges never block each other.
  A host takes it itself to keep a whole multi-step update its own:
  `se_update_lock_take(dir, owner)` (C# `UpdateLock.Take(dir, owner)`, Dart
  `UpdateLock.take(dir, owner: ...)`), released by `se_update_lock_free`
  (`Dispose()` / `release()`).
- **Busy:** another process holding it makes the take, a writer open and a create
  fail with an error starting with `busy: ` (C# `SeforimEngineException.IsBusy`,
  Dart `isEngineBusy(e)`) naming the owner. The host keeps searching the current
  snapshot and retries later. `se_update_owner(dir)` (C# `UpdateLock.Owner`, Dart
  `UpdateLock.ownerOf`) returns null or `{pid, started_ms, phase, host, here}`:
  phase `writing` / `merging` / `sidecar`, `host` = the owner text given at the take.
- **The sidecar repair yields:** a take or writer that finds phase `sidecar` writes
  `.seforim-update.wanted`; the repair polls for it (every 20 ms), stops, releases,
  and the taker retries for up to 2 s before it returns busy. The repair is put off
  5 s and runs again later. The repair also skips a stale snapshot (segments on disk
  differ) and deletes only sidecars of segments that are no longer in `meta.json`.
- **Open lock** `.seforim-open.lock`: every open handle holds it shared. A create
  (`se_index_create`, `se_shared_index_create`, `se_docs_create`) takes it
  exclusive to wipe the folder. When the index is open elsewhere and the schema is
  the SAME, the create replaces the index in place instead: the first writer
  deletes every document and the new build's commit publishes the new index (readers
  keep their snapshot until they reload). A DIFFERENT schema while open elsewhere
  fails busy ("open in another handle or process and its schema differs"): retry when
  the other program has closed it. An open while a wipe runs fails busy ("being
  replaced").
- **Following another process:** `se_index_changed` (cheap: compares `meta.json`'s
  segments and delete stamps with the snapshot, peers included) and
  `se_index_reload_if_changed` (reloads only then; 1 / 0 / -1). C# `Changed` /
  `ReloadIfChanged()`, Dart `changed` / `reloadIfChanged()` (`SeforimLibrary.reloadIfChanged()`
  also reads the book titles again; `SeforimLibrary.info()`); the same for the
  documents index (`se_docs_changed` / `se_docs_reload_if_changed`). Call it before a
  search, throttled.
- **Builders wait for each other:** the Dart builder (`buildIndexFromDb`, `SeforimIndexBuilder.ensure` /
  `SeforimLibrary.buildOrUpdateIndex`) holds the folder's update lock for the whole build or per-book update,
  waiting while another process holds it (`takeUpdateLockWaiting`: a try every 500 ms, one progress report
  `waiting: <owner> is updating the index`, cancellable), and only then decides build / update / keep on what
  that process left (`needsBuild` under the lock): it never builds over the other program's build. It deletes
  no folder (the engine's create empties it, or replaces the index in place while it is open elsewhere).
  Kitvei HaKodesh builds the same format with the same rule when it uses Otzaria's seforim.db
  (`kitveihakodesh/lib/SeforimDbReading/OtzariaIndex`: `OtzariaIndexBuilder.BuildIfNeeded`, the feed of
  `index_builder.dart` + `note_layout.dart` rule for rule, `OtzariaIndexLocation` = `<db folder>/../index/library`
  or one level higher), and runs Otzaria's start-up step the same way (`OtzariaIndexBuilder.Ensure`: under the
  lock, a build when needed, else `OtzariaBookUpdates.UpdateChangedBooks`, the C# port of `book_updates.dart`
  rule for rule: the same payload record, positions, scope keys and repack decision; whichever program takes the
  lock first writes, the other finds every hash as recorded). A row that cannot be read or laid out never stops
  the C# build or update: the line is indexed empty in its place (after the others when its `lineIndex` is no
  number), a bad footnote is left out, and each is reported (`OtzariaEnsureResult.Skipped`, the build's progress
  messages). Checked by `dev/otzaria-shared-index/check.py`
  (workflow `otzaria-shared-index`, Windows: identical feeds, a C#-built index accepted by Otzaria and searching
  as Otzaria's own, both programs on one folder at once, a C# per-book update searching as a fresh Otzaria build
  of the changed database, and both programs updating one folder at once) and Dart `index_build_lock_test.dart`.
- **Read-only open** (`se_index_open_ex` / `se_shared_index_open_ex` /
  `se_docs_open_ex` with `SE_OPEN_READ_ONLY`; C# / Dart `OpenReadOnly` /
  `openReadOnly`): for a folder that belongs to another program. No writer (it
  fails), no background merge (restart included), no sidecar build, no garbage
  collection, no lock file created; searches and reloads work. Not checked on
  read-only media (tantivy may still create `.tantivy-meta.lock`).
- **No-merge open** (ABI 83, `SE_OPEN_NO_MERGE` = 2 on `se_index_open_ex` /
  `se_shared_index_open_ex`, may be combined with `SE_OPEN_READ_ONLY`; Rust
  `LineIndex::open_ex(dir, OpenFlags { no_merge: true, .. })`, C#
  `SeforimIndex.OpenNoMerge` / `SharedSeforimIndex.OpenNoMerge`, Dart
  `SeforimIndex.open(dir, noMerge: true)` / `openShared`): the host decides every merge.
  No unfinished background merge restarts at the open (`background_merge.json` stays
  for `se_index_start_background_merge`), the handle's writers run no merge policy (each
  commit keeps its segment; `se_writer_merge_and_close`, the host's background merge and a full
  build's own merges still run), no page warmer after opens and reloads unless
  `SE_OPEN_WARM` = 4 (ABI 94; Rust `OpenFlags::warm`, C# `OpenNoMerge(dir, warm: true)`, Dart
  `open(dir, noMerge: true, warm: true)`): the reader still warms the pages a first search reads
  (the Dart `SearchWorker.spawn` opens with both). Off by default.
  A documents index refuses both flags (it has no background merge or warmer).
- **Close and wait** (ABI 83, `se_writer_close_wait`; Rust `LineWriter::close_wait`, C#
  `SeforimIndexWriter.CloseAndWait`, Dart `IndexWriter.closeAndWait`): closes the writer
  (uncommitted work discarded, as `se_writer_close`) and waits for its merges still
  running, so their files are released on return (Windows cannot delete or replace a
  file a merge holds). A merge the writer's policy started that failed (e.g. disk full)
  is its error, unless a later merge took the segments; every commit is kept either way
  (tantivy's `wait_merging_threads` reports it). `se_writer_close` keeps returning at once.
- **Close an index and wait** (ABI 89, `se_index_close_wait` / `se_shared_index_close_wait`;
  Rust `LineIndex::close_wait`, C# `SeforimIndex.Dispose` / `SharedSeforimIndex.Dispose`,
  Dart `SeforimIndex.closeAndWait`, used by `SearchWorker.close` / `closeShared`): closes
  the index and waits until nothing of it runs on: the FM sidecar repair, the background
  merge (a repack stops at its next check; a plain merge already running finishes), the
  sidecar page warmer and the producers of its streamed searches are cancelled and
  joined, so no file in its folder changes after it returns. **Use it before deleting or
  replacing the index folder.** A shared index waits only when the handle held it last
  (an index it is attached to keeps it; peers this index held last are closed the same
  way). Close writers (`se_writer_close_wait`) and searches first: a search still open
  ends as cancelled. It blocks: hosts call it off the UI thread. The plain closes and the
  C# / Dart finalizers stay non-waiting (a finalizer must never block).
- **Small files beside an index** (`schema_spec.json`, `background_merge.json`) are
  written to a temp file and renamed over the old one; on Windows a rename or delete
  that meets access denied / a sharing violation (a reader or a virus scan holding the
  file) is retried for about 500 ms, as the FM sidecar's publish.
- **Semantic vector sets** use SeforimSemanticSearch's own locks (`.update.lock` for an
  update, `.lock` for install / compact / retire); its busy error (kind `busy`) has no
  owner info.
- Tests: `dev/engine-tests/multi_process.rs` (real child processes: busy and freed by
  a crash, writers and merges, searches and reload during another update, the sidecar
  repair waiting and yielding, a dead process's merge, in-place replace, read-only),
  the C ABI in both wire formats (`ffi/docs_json.rs`, `ffi/docs_msgpack.rs`), the C#
  selftest "two processes" and Dart `update_lock_test.dart` (each with a second process).

#### Writer resources (issue #19)

Goal: use as much of the machine as possible while it is idle, without the
user ever noticing the build. The writer's **auto mode** (`LineIndex::writer_auto`,
`SE_WRITER_AUTO`, the SDKs' and both demos' default; fixed heap / threads
stay available):

- **The disjoint full build** (the auto writer on a library index; since
  2026-11-30): ONE indexing thread at normal priority over the host's
  catalog-ordered feed, so every segment is a contiguous run of positions and
  the segments are disjoint, as FtsLib's FTS5 segments. The writer runs no
  merge policy; after each commit it merges every run of 4 adjacent segments of
  one size level in the background, which tantivy's sorted merge stacks instead
  of a k-way doc-id merge, so the final merge joins about 8 segments. The hosts
  commit every 1,000,000 lines (C# `BuildLines` default, demo
  `--lines-per-commit`, Dart `fullBuildLinesPerCommit`; progress still every
  20,000 lines in C#, every batch in Dart) and feed at normal priority. Memory:
  while the build writer is open the index mappings' pages are dropped from the
  working set every 500 ms (`engine/src/throttle.rs`: unix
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
- **Memory, event based** (`engine/src/throttle.rs`): one small
  watcher thread per auto writer blocks on the OS signal (about one wakeup
  per second) and moves the writer's live budget in three tiers: under memory
  pressure the minimum (15 MB per thread); while the user is active (no
  pressure) a moderate 64 MB per thread, capped so all threads take at most an
  eighth of the free RAM (never below 15 MB); idle, a quarter of the free RAM
  shared by the threads (at most 256 MB per thread). A worker above a lowered
  budget flushes its segment at its next batch and frees its buffer. The
  moderate value is the knee measured with `throttle` (300k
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
- Search pool (`engine/src/search/searcher.rs`, section `pool`): one normal-priority
  thread per core for a search batch's text work (issue #24). No indexing-side code
  is parallel (the FM sidecar build is single-threaded and runs at normal priority, above).
- Micro benchmark: `cargo run --release -p micro-benchmarks --example
  throttle -- [lines] [rounds]` (auto vs fixed, watcher
  overhead, simulated pressure).

### C# demo (`kitveihakodesh/demo`)
- **Layout:** the demo uses the engine package directly; its host logic (ported from
  KitveiHakodesh Core / FtsLib) is in `kitveihakodesh/lib/SeforimDbReading/FullTextSearch`, and its seforim.db
  reads in `kitveihakodesh/lib/SeforimDbReading` (`SeforimDbSqliteDataSource(dbPath)`: pooled
  `SeforimDbFtsCorpus` leases with line texts in catalog order, per-book reads + content
  hashes for updates, snippet texts with neighbours, placements, catalog order, book
  position ranges, footnotes as virtual ids; unreadable rows are reported to
  `SeforimDbFtsUnreadableRows.Current`; `SeforimDbSqliteRelatedFormLexicon(path)` for the
  related-forms artifact, at the path the host passes). The former FtsLib-shaped facade
  project (`SeforimSearch.FtsFacade`) is gone: KitveiHakodesh runs on the engine through
  its own drop-in (`FtsLib.Tantivy`).
- **Scope: what KitveiHakodesh's UI uses, nothing more** (user's rule, 2026-11-16): the C#
  package and demo carry Core's FTS operations only (search, stream, snippet texts,
  status, progress, reset, lines / in-book search, index build / update, and the user index
  set: user's request for KitveiHakodesh's folder indexes, issue #44; `NativeAbi.Expected`
  equals `SE_ABI_VERSION`). Not on the C# side: user regex `/.../` (the word kind; the line kind is `SearchOptions.LineRegex`, ABI 71), the engine's
  relevance / generation ORDER and the all-matches snippet mode / find in an open text: no
  KitveiHakodesh caller uses them (its 'relevance' sort runs in its frontend on each hit's
  word distance, which the C# hits keep). The opt-in per-hit BM25 score (`WithScores`, user
  index sets) IS on the C# side: KitveiHakodesh's folder search sorts by it.
- **Core's coordinator, drop-in** (`SeforimDbFtsIndexCoordinator`): Core's
  constructor shape `(dataSource, indexPath, indexIsExternal, log,
  relatedFormExpander = null)` (Core's `databasePath` becomes the host's data source) and every member the KitveiHakodesh service
  calls, same names and shapes: `EnsureIndexing` (background build or resume
  through `BuildLines`, ready once a commit lands, merge + FM sidecar as the
  final `IsMerging` phase), `RebuildIfDbChanged` (content fingerprint changed:
  the per-book update, else a wipe and rebuild), `ResetIndex(reason)`,
  `Status()` / `StreamIndexingProgress(emit, ct)` (`FtsIndexStatus`, ends on
  ready+idle, no DB, or failed), `Shutdown`, `ReleaseIdleResources`,
  `IsBusy`, `DescribeResidentState`, `LastBuildReason` (`IndexBuildReason`),
  one-shot `Search(query, cap, maxWordDistance, requireOrdered,
  contextWords, matchMode)` (`FtsSearchResult`), `StreamSearch(...,
  matchMode)`, `SnippetTexts`, and `LinesSearch(query, ranges)`
  (`FtsLineRange` -> `FtsLinesSearchResult`; Core's `SubstringCandidates`
  plan on `LineIndexAdapter.FindSubstringCandidates`, = FtsLib's, over
  the substring query + position ranges + decline, issue G-K1). Words marked
  `+` / `=` go through Core's `SeforimDbFtsRelatedFormExpander` (ported as
  is, with FtsLib's `WordMarkers`) before the search. Core's `matchMode`
  parameter (all-matches snippets) is not mirrored: no KitveiHakodesh caller
  passes it. Not ported (host
  plumbing of Core's service): `SeforimDbReadiness` (waiting while another
  app writes the DB) and the old trial-folder cleanup. The demo CLI keeps a
  second constructor `(engine, log)` over an index its `build` command made.
  Named differences from Core / FtsLib: a cap of 0 is uncapped (the engine's
  rule; FtsLib's `maxTermsPerFragment = 0` declines any fragment with a term;
  Core always passes 4000); FtsLib's `^` marker (spelling variants) becomes
  the engine's per-word ktiv with FtsLib's rules on that typed word
  (`FtsQuerySyntax.WordSpecOf`); a reset waits for one-shot
  searches in flight (and refuses new ones) before it closes the engine,
  where Core closes it under them.
  Selftest: substring find, coordinator lifecycle, related forms, `^`.
- **DB code** (`kitveihakodesh/lib`), copied from KitveiHakodesh Core with namespace renames only:
  - schema probe (3 DB shapes), zstd codec, catalog tree order, content
    fingerprint
  - corpus reads, and `SeforimDbFtsSearcher` (batch plan, every hit keeps the
    descriptor its check located, `SnippetFlagShort`, book id read for passing
    hits only, no TOC entry on hits; the first 100 hits' `FtsSnippetText`s
    seeded, short ones with their ±2 neighbour context from
    `FetchSnippetTexts`: plain ids by primary key and short ids with their
    neighbours in ONE statement)
  - snippet texts on demand (KitveiHakodesh's model): later hits carry only
    their descriptor; `SeforimDbFtsIndexCoordinator.SnippetTexts(lineIds,
    shortLineIds)` (Core's, the service's `ftsSnippetTexts`) reads a page's
    rows, and `FtsSnippetTextCache` is the page side (`ensureSnippets`): at
    most 200 ids per request, short rows' context in the same statement,
    lookahead 60 ahead / 20 behind, in-flight requests shared, LRU of 1500.
    `search --page-size N --pages N` shows the results page by page through it.
  - index with positions: `LineIndexAdapter.Search` asks for word-level
    descriptors and reads no text; such hits arrive pending (`FtsHit.Window`,
    `FtsHit.Finisher`), the first 100 are finished in the batch with their
    seeded texts, the rest when the page shows them
    (`FtsSnippetTextCache.EnsureFinished`: texts, finish, then the short rows'
    context) or all at once (`SeforimDbFtsSearcher.FinishPending`, used by the
    parity dump). A finished row's new matched terms reach the receiver
    through `OnNewTerms` / the returned list. An unreadable row on such an
    index stays a hit (the index decided it) and is counted when its text is
    read. Index without positions: Core's path unchanged.
- **FtsLib's names in the demo's host layer:** `FtsDocumentPlacement`,
  `SearchResult`, `SnippetDescriptor` (the query string is parsed by the
  demo's `Host/FtsQuerySyntax.cs`, FtsLib's `QueryParser` rules, and goes to the engine
  as `SearchOptions.Terms`), and
  `LineIndexAdapter` (`Search`, `LocateSnippetWindow`, resumable
  `BuildLines`, `GetResumeState`). Batches go to the engine as lines
  (`LocateLines`: each result's hit index and line id), so a positions index
  locates them from the postings.
- **Footnotes as virtual notes books** (issue #13, all three hosts: C# demo,
  Dart demo, KitveiHakodesh Core / FtsLib, same order and ids, so parity
  holds). On a schema-7 DB (`line_note` table) each book with notes is
  followed in catalog order by its notes book; each `line_note` row is one
  line of it, in source order (source `lineIndex`, line id, `noteIndex`), no
  section, never joined across lines (no-cross). Ids live in a reserved range
  that real ids can never enter, by construction (helper `SeforimDbNoteIds` /
  Dart `note_ids.dart`):
  `R = 2^52`; virtual line id = `R + (lineId << 16) + noteIndex` (needs
  `lineId < 2^36`, `noteIndex` 0..65535; max `2^53 - 1`, exact as a JavaScript
  number; the engine's u64, C# `long`, Dart `int`); virtual book id = `R + bookId`.
  Every line / book id a virtual id can reach is 64-bit in the hosts (index
  format `tantivy16`). Decoding gives back
  (source line id, note index) and the source book. The index build fails
  loudly, naming the id, if a real `line.id` / `book.id` reaches `R` or a note
  is out of range (local DB: max line id 10,350,062, max noteIndex 54). The
  index stays bare minimum: the host reads the note body from `line_note` by
  the decoded id (same codec), for indexing and for the snippet, which is the
  note alone. Hits expose `IsNote`, `SourceLineId`, `NoteIndex`,
  `SourceBookId` (Dart `noteSource`), so the app opens the source book at that
  line. A DB without `line_note` is unchanged.
- **Rows are tri-state** (issue #13): a line's text is found, missing or
  unreadable. On the search path an undecodable row reads as empty and is
  recorded (line id, first error naming it, issue #8), and the search result
  carries the count (`UnreadableRowCount` / `UnreadableLineIds`; Dart
  `unreadableLineIds`; the demos print "N rows unreadable"), so 0 hits is
  never silently wrong. Indexing stays strict. One leading U+FEFF is stripped
  when a row or a note body is decoded. Rows stored as UTF-16: none on the
  local DB (all 7,660,127 rows decode as UTF-8, no NUL), so none handled.
- **Dart demo** (`otzaria/demo`) does the same: no widening; short rows
  get plain ±2 neighbour context from `SeforimDb.snippetTexts` (one statement
  per request), rendered as the KitveiHakodesh page does (`withContext`).
  Snippet texts follow KitveiHakodesh's model (`lib/snippet_texts.dart`,
  `SnippetTextCache`): index without positions, the batch reads its texts to
  locate (FtsLib) and the first 100 passing hits keep them (seed); index with
  positions, the search keeps each hit's word-level descriptor
  (`wordWindows`), no text is read during the search, and a row reached for
  display is finished with its text (`finishWindows`, no window search).
  Rows are shown page by page (`--limit` rows per page, `--pages N`); a page's
  missing texts are fetched at most 200 ids per request with the 60 / 20
  lookahead, in-flight requests shared, LRU of 1500. On a positions index a
  row's shortness is known only after its locate, so a page with short rows
  makes one more request for their context.

## Build and search reports

Full comparison on any machine (index builds, parity, speed, Otzaria hit counts, report) with one command: [dev/full-library-runs/README.md](dev/full-library-runs/README.md) (`dev/full-library-runs/run-all.sh`). Its small result files are committed in [dev/full-library-runs/results/](dev/full-library-runs/results/); `python -I -X utf8 dev/full-library-runs/benchmark_results_report.py` (no argument) regenerates the specs docs from them.

On GitHub Actions: the manual workflow [fullrun](.github/workflows/full-library-correctness.yml) (`gh workflow run full-library-correctness.yml`) runs the full-DB correctness checks through `run-all.sh`: seforim.db from a pinned Otzaria release (input `db_tag`, cached), our positions / no-positions, FtsLib and Otzaria index builds, the FtsLib parity sets (fail on a regression: no positions any difference, positions hit set and order), the Otzaria hit-count comparison and the full-DB cross-line + sameSection check (`dev/full-library-runs/verify_cross_line_same_section.py`). Speed stays local; times the workflow prints are not representative. Per search type speed, ours (positions + keep marks) vs Otzaria in one job: the manual workflow [typespeed](.github/workflows/search-speed-vs-otzaria.yml) (`dev/full-library-runs/search_speed_by_type.py`, queries `dev/full-library-runs/search-speed-by-type-queries.json`; results in `dev/full-library-runs/results/typespeed/`). One artifact `fullrun-report` holds every log, every parity diff in full, the hit-count table, the verification output, the build reports, the regenerated specs and `summary.json`: `gh run download <run id> -n fullrun-report`.

- `SeforimSearch.Demo build` prints progress, then each stage's time
  (indexing, merge into one segment, FM-index sidecar), the total, and the
  index size in total and per file type.
- `python -I dev/full-library-runs/search_report.py <demo exe> <index> <queries> <out> [--runs N]`
  runs every query with the engine's stage timing on and writes
  `search-report.md`: per query the engine hits and the time of each stage
  (query weight; FST walks / FM lookups + hit collection; host text fetch +
  snippet locate + seeded short-row context), time to the first batch, total, and exit code. Every run's full
  log is kept next to the report. `--runs N` adds one warm-up run, then
  reports each stage as the median of N runs (every run in `search-<n>.log`).
- Load mode (issue #31): `python -I dev/full-library-runs/search_report.py <demo exe> <index> <queries> <out>
  --load N [--db <seforim.db>] [--rounds R] [--commit-every MS] [--update-lines K]` copies the
  index to `<out>/load-index`, runs `SeforimSearch.Demo load` (N concurrent searcher threads, each
  running every query R times through the streaming path, while one writer re-indexes K lines,
  delete + add of the same documents, and commits every MS ms; defaults 3 / 1000 / 100), and writes
  `load-report.md` / `.json` (per query first-batch and total p50 / p95 / max, hit counts stable;
  commit latency p50 / p95 / max) plus the full `load.log`. In the full benchmark it is the `load`
  step (`LOAD_*` in `dev/full-library-runs/full-library.env`); its section in BENCHMARK-RESULTS.md says
  "not run yet" until it is run on the full DB.

## Match mode: all matches, and find in an open text (issues #14 / #23)

The snippet locator (`SnippetWindowLocator`, FtsLib's too) has a match mode
(`MatchMode` / FtsLib `SnippetMatchMode`):

- **Best window** (default, unchanged): the tightest window and its
  occurrences' marks.
- **All matches**: for a text that passes, the window is the whole text
  (`start` 0, `end` its UTF-16 length, no ellipsis) and the marks are the
  tokens of EVERY full occurrence in the text, by the best window's own rule
  (issue #4: FtsLib distance / order, Otzaria proximity, phrases, a
  cross-line occurrence crossing the break; partial matching and no distance:
  every query-term token), with the same word rules (HTML, entities, marks,
  quotes, paired readings). Which hits
  pass, `score`, `word_distance`, the order and the counts do not change.
  Session API: `SnippetSession::set_match_mode`, C ABI
  `se_search_set_match_mode(search, 0|1)` (applies to `se_search_locate_batch`
  / `_lines` / `_pairs`), Dart `SearchSession.matchMode` (not in C#; the C# package supports only what KitveiHakodesh's UI uses, so it has none). All matches locates from the text (the positions
  path stops after the window, so it is skipped); a line-regex search keeps
  its own snippet. FtsLib: `Locate(..., matchMode)`,
  `LocateSnippetWindow(..., matchMode)`; KitveiHakodesh Core:
  `SeforimDbFtsSearcher.SearchInBatches(..., matchMode)`.
- **Find in an open text** (no index, no session; a host's find-in-book on
  an open page): `SnippetWindowLocator::find_all_matches` with
  `PreparedQueryGroups::from_text_words` (each word normalized by the line
  scanner), C ABI `se_find_all_matches(text, words, flags)` (flags
  `SE_FIND_PHRASE` = 1: only runs of the words in order at consecutive
  positions, overlapping runs included; `SE_FIND_IGNORE_QUOTES` = 2;
  `SE_FIND_MATCH_MARKS` = 4: nikud / te'amim as typed, else both sides drop
  them), Dart `findAllMatches` (not in C#), FtsLib
  `FtsSeforimIndex.FindAllMatches` (same options; FtsLib's terms are
  quote- and mark-free, so it checks a candidate's surface form, quotes and
  canonical marks, read off its raw span). Output: (start, length, term ordinal) triples,
  UTF-16, document order; a mark ends at the next visible char (a closing
  inline tag right after the word is inside it), as every locate's marks.
  Literal words only (no wildcard / grammar / fuzzy expansion: those walk an
  index dictionary).
- **Find in texts with no index, the whole request** (ABI 71; a book view, a PDF page, a
  folder's files; `unindexed_search.rs`): `find_in_texts(options, texts, cancel)` /
  `find_in_texts_request`, C ABI `se_find_in_texts(request, len, texts, lens, count,
  token)`, C# `TextFinder.Find(SearchOptions, texts, ct)`, Dart `findInTexts(options, texts,
  cancel:)`. The library search's request (word signs: wildcards, grammar, fuzzy, spelling
  variants, alternatives; phrases, distance, order, proximity, word match, negative words)
  runs on the given texts by the SAME code: each text is its own document (a match never runs
  from one text into the next; cross-line and same-section matching (and its negative
  scope), books, position ranges, skip positions, resume, sources and the order option do not apply: the matches come in the given order).
  The texts go into an index held in memory for the call (positions on; marks kept only when
  the request is vocalized), the real search runs, and the matching texts are located in
  all-matches mode. So the matches equal the indexed search's on the same texts, with or
  without positions in that index (unit tests
  `unindexed_search::every_kind_of_request_equals_the_indexed_search` and
  `equals_an_index_without_positions_on_distance_and_phrases`, C# SelfTest "find in texts",
  Dart `findInTexts` test). Output: `{matches:[{text, marks:[start,length,term,...]}],
  terms, truncated, declined}`. Not for `line_regex` (one text: `se_line_regex_*`). Cost: one in-memory
  index build per call (time grows with the texts; speed not measured).
- Quotes as the walks read them (Otzaria's QuoteTransparent; our terms keep
  quotes): a quote-free word finds the quoted token, a typed quote needs it
  unless ignore-quotes; the same in both engines (tested on both sides).

Speed (`cargo run --release -p micro-benchmarks --example find_all_matches`, a
1,048,579-unit book-like page: vocalized words, tags, entities, quotes;
one call per page, best of 30; this machine was shared with other builds,
so absolute numbers are noisy, ratios hold): one word (20,311 matches): Rust 33.6 ms; from Dart through FFI 47.0 ms, the
same page with Otzaria's Dart literal-regex approach (letters with optional
marks and inline tags, word-boundary lookarounds; ported as a scratch
benchmark) 77.9 ms in that run (74 ms vs 199 ms in a busier run); from C#
54 ms (.NET 10) / 61 ms (.NET Framework 4.8), encode + FFI + copy
included. Two-word phrase: Rust 49 ms. Issue #23's own figures (another
machine): Dart 22.9 ms, the old Rust prepared matcher 62.5 ms. The default
best-window locate is unchanged (`snippet_locate` before/after, alternated:
full locate 38.7 vs 39.0 µs per 2.2 KB line, within noise).

## Autocomplete (Rust and C#; not in Dart yet)

`LineIndex::completion` (`engine/src/inline_suggest.rs`): the words that
follow what the user is typing, offered only when one continuation is left.
A search mode over the same index: no format change, no second index, and no
positions needed.

- **Query:** the last typed words, the last one as a prefix. The phrase may
  start at any of the last 8 words; the longest start is tried first.
- **Ranks:** the host gives the places to look, in order (the open book, its
  commentaries, base books from the most basic down, everything). The first
  rank that holds the phrase decides.
- **Killed early:** past `line_limit` candidate lines the match stops inside
  the intersection (`TooMany`). It goes on from there as the user types;
  deleting a letter returns to the step before. `work_limit` bounds one call
  (`Paused`: call again to go on).
- **Texts:** under the limit the step is `NeedTexts`; the host feeds those
  lines (`add_texts`) and the words are checked there, adjacent and in order.
- **Limits:** a phrase is matched within one line. State is in memory only, as
  long as the session lives. Default `line_limit` 50: on the full library a
  higher one gave no more right suggestions and slower worst letters.
- **C ABI 64:** `se_completion_open` / `_set_text` / `_add_texts` (texts, plus
  ids no longer in the library) / `_next` (JSON step, cancel token) / `_close`.
  C#: `SeforimIndex.Completion(CompletionOptions)` -> `CompletionSession`
  (`SetText`, `AddTexts`, `Next`, `Dispose`); selftest "autocomplete". Dart:
  the ABI number only, no binding yet.

The `completion` workflow times every typed letter on the full library and
counts right and wrong suggestions (`dev/full-library-runs/inline_suggest_quality.py`).

## Snippet-locate speed

The host loop that reads every hit spends most of its engine time locating
snippets. Measured single-thread on 2.2 KB HTML lines
(`cargo run --release -p micro-benchmarks --example snippet_locate`): the scanner
went from ~100 to ~380 MB/s and the full locate from ~70 to ~250 MB/s, with
byte-identical output (the old scanner is kept as a test-only reference and
compared on ~65 edge cases plus 20,000 random strings). `locate_many` splits
work by bytes across reused per-thread locators. An 802,736-hit search read
in full went from 54.8 s to 29.0 s (C# demo, no-positions index).

## Snippets from positions

On an index with positions the engine already knows at which word
positions of a line the matched terms sit, so `locate_lines` takes them
from the postings instead of hashing every word of the text:

1. Each line's doc: a hit's (segment, doc) is kept from the search
   (aligned with the hits, carried through the sort); any other line (a
   neighbour) is found by its `line_id` term. Deleted docs are skipped.
2. Per batch and segment, every matched term of the session (the sinks'
   terms of the main query, the phrase alternatives and the text-level
   negatives, numbered once) is read from the postings ONCE, seeking
   through the batch's sorted docs (split across cores by term and by doc
   range on large batches). Each line gets its sorted `(position, term)`
   list; a term repeated at one position (a paired reading `(X) [X]`) is
   one entry.
3. One light scan of the text (`SnippetWindowLocator::tokenize_positioned`):
   the same scanner (word boundaries, positions, UTF-16 and visible
   offsets), but no normalized text is built for plain letters and no word
   is hashed; a word's text is read only where a matched term sits, to
   check the term is that word (paired readings share a position). The
   scan stops once the words after the last matched position can no longer
   reach a window or its context.
4. The window rules (FtsLib's tightest window, ties to the earliest, marks,
   distance, order, proximity, partial matching, negatives, phrase
   alternatives) are the SAME code as the text path, fed the term ids
   through a per-matcher map, so the snippets are byte-identical.

The window is chosen after the scan, not before: FtsLib scores a window by
its span in characters, which positions alone do not give. A text that
disagrees with its positions at a matched word (a line the index does not
hold, a text that is not the indexed one) is located from the text. The
texts given must be the indexed lines' texts: a text changed only away
from the matched words is not detected (the index is stale then anyway).

**When it is used.** Reading postings costs per matched term and per
posting block; the work it saves grows with the line's length. Measured on
the full library, it pays off on long lines with up to a few hundred terms
and loses on short lines (a common single word) and broad expansions (a
capped walk, a word with all its prefixes). So a batch takes the positions
only when its texts average more than `1500 + 2 x terms` bytes
(`PositionSource::pays_off`); otherwise the text path, same snippets.

Measured (`cargo run --release -p micro-benchmarks --example snippets_from_positions`,
full-index-v8, the first 4000 hits of each query with their seforim.db
texts, 8 cores, median of 15 runs; the same snippets checked on every run):

| query | terms | avg line | text path | from positions | change |
|---|---|---|---|---|---|
| two words | 16 | 2444 B | 23.1 ms | 19.5 ms | -15% |
| two words, distance 0 | 16 | 2444 B | 22.7 ms | 18.7 ms | -18% |
| two words, proximity | 21 | 2713 B | 24.6 ms | 19.9 ms | -19% |
| wildcard `*x*` | 245 | 2013 B | 19.8 ms | 15.1 ms | -24% |
| fuzzy ~1 | 75 | 2100 B | 20.0 ms | 15.3 ms | -23% |
| three words | 22 | 1271 B | 13.0 ms | 13.2 ms | text path |
| one common word | 11 | 627 B | 6.2 ms | 6.6 ms | text path |
| word with prefixes+suffixes | 462 | 1473 B | 13.1 ms | 13.0 ms | text path |
| capped wildcard `xy*` | 3031 | 293 B | 3.7 ms | 3.7 ms | text path |

In batches of 256 (FtsLib's first batches) the winners gain 10-15% (two
words, distance 0: 35.7 -> 31.5 ms for 16 batches) and the wildcard breaks
even. The first run of a process (the positions file first touched) shows
the same gains (two words: 23.1 -> 19.8 ms); a cold OS file cache was not
measured. Forcing the positions everywhere (`force_positions`) makes the
losers slower: one common word +23%, three words +14%, the capped wildcard
+117% at 4000 lines.

## Hits decided from positions (issue #21)

On an index with positions every search decides each hit during the
search, from the postings: the occurrences of the session's matched terms
in a chunk of hits are read as for "Snippets from positions" (step 2), each
hit's `(position, term)` list is loaded into the locator as tokens
(`SnippetWindowLocator::tokenize_occurrences`, no text) and the session's
own matchers and filters run on it (`passes_tokenized`: the FtsLib distance
and order, Otzaria's proximity, partial matching, phrase alternatives,
text-level negatives and required phrases; a vocalized negative reads the
`marked` line flag's postings). A hit that fails is dropped before the host
sees it, so the totals and per-book counts are exact without text and any
page (hit 100 000) is there at once. The hits are streamed (see "Cancellation
and streaming"). Code: `engine/src/search/searcher.rs` (`streamed_hits`).

**Planning: positions only where needed.** Each request is planned by what
its parts need to decide a hit (`decides_in_stream` in `searcher.rs`):
- **Doc-only** (no position read while matching, counting or streaming): one
  word; plain words anywhere in the line (no distance, no order); alternatives
  (`any`); partial matching (`min_groups`); same-section scope; a negative
  with no distance or order (a `MustNot` clause). These walk the dictionary
  and read postings without positions (`IndexRecordOption::Basic`,
  `AutomatonWeight`), and the hits pass as the scorer yields them.
- **Positions for that part only**: Otzaria's proximity, per-pair `gaps`,
  phrase alternatives and required phrases are span queries: their slots are
  intersected by doc first, and only the docs holding every slot read their
  positions (`SpanQuery`). In an OR with doc-only parts (a word plus its
  phrase alternatives) only the span part reads them.
- **Every candidate decided from positions**: the FtsLib distance or order
  (`max_word_distance`, `require_ordered` without gaps), a text-level negative
  (excluded words within a distance / in order) and cross-line pairs.
- Snippets, marks (`se_search_hit_positions`, `se_search_locate*`) and word
  windows read the positions of the hits the host asks for only, windowed.
The results (hits, order, counts, windows) are the same as deciding every
hit from its positions; only the reads differ (test
`positions_read_only_where_a_rule_or_the_host_needs_them`, both index
flavours; `SearchPaths::windows_on_demand` off is the old path for A/B runs).

**Word-level descriptors** (option `word_windows`, ABI 10; C#
`SearchOptions.WordWindows`, Dart `wordWindows`): every hit then keeps the
window the search decided, as a `WordWindow` (which way of matching passed,
and the word positions of the window's first and last matched words), read
with `se_search_copy_windows` (C# `GetWordWindows`, Dart `wordWindows`). The
host reads no text during the search; for the rows it shows,
`se_search_finish_windows` (C# / Dart `FinishWindows` / `finishWindows`) turns
a descriptor plus the line text into the final snippet WITHOUT searching for
the window again: the locator's forced-window mode
(`SnippetWindowLocator::force_window_positions`) runs the window rules only
over the tokens between the two positions (so a paired reading sharing a
position resolves to the same token), then expands the context, marks the
occurrences and computes the UTF-16 offsets as a located window does. The
result equals the located snippet (tests
`word_windows_finished_equal_located_snippets`, Dart `word_windows_test`).
When a rule of the search needs the positions anyway (a distance, an order,
a text-level negative) every window is decided during the search; otherwise
(one word, a plain AND, a span query's own check) the hits stream with no
position read, and `se_search_copy_windows` reads the positions of the hits
it is asked for only, in that call (nothing kept; the same windows). A cross-line
pair has no descriptor (`WordWindow::NONE`, most pairs are decided from the slots'
lines): finishing locates it from its two lines. A text that
disagrees with the positions (the line changed since indexing) finishes as
no snippet. Off (default): nothing kept, nothing costs.

**A window with its own words** (ABI 97; C ABI `se_search_window_words`, C#
`SearchSession.GetWindowWords`, Dart `SearchSession.windowWords`, Rust
`SearchResult::window_words`): each hit's `WordWindow` and the term ids of the matched
words in it, in word order, with no context word whatever the session's context is. Both
come from ONE read of the hit's positions: the one that decided the hit during the search
(the window's words are then kept beside its window), or one made in the call when no rule
read them. Kept memory per hit: 12 bytes of window, 8 of offset, 4 per matched word of the
window. Every located `Snippet` says the same words (`window_terms`). The words of one
position (a paired reading) are listed by term, and at the window's ends every matched reading
is listed. A cross-line pair has none (its snippet has).

**Which of several equally tight windows** (ABI 97, an index with positions, where spans are
counted in words): the one whose typed words stand in the query's order, then the one of typed
words only (no word an expansion added), then the earliest (`snippets.rs` `pick_window`; the
typed words come with the matcher, `PreparedQueryGroups::with_typed`: a slot's word and its
alternatives as typed, `*` at the ends, nikud and quotes aside). It is the window shown, kept
(`WordWindow`) and marked; which lines match and their word distance do not change, and only the
tied windows' own words are read. Kitvei HaKodesh's rule (its `SnippetWindowLocator`). An index
without positions counts spans in characters and keeps the earliest. Test
`from_positions::the_best_of_equally_tight_windows` (against a brute force).

**Saved matcher** (ABI 97; `search/_saved_matcher.rs`; C ABI `se_search_save_matcher` and
`se_highlighter_*`, C# `SearchSession.SaveMatcher` and `Highlighter`, Dart
`SearchSession.saveMatcher` and `Highlighter`): scrolling through finished results without
searching again. A search gives its matcher as bytes (the ways of matching with their matched
terms, the text-level negatives, the line regex, whether marks are kept, lines have parts and
spans count words); the host keeps them beside its hits. A highlighter opened from them, with
the context words and match mode of its choice, takes the texts of the rows to show (and a
cross-line hit's next line) and gives each row's snippet: the session's own text locate
(`SnippetSession::try_locate_pairs`), many rows a call, with its own term table. It reads no
index and no position, so it works after the index was updated, closed or deleted, and the
matched terms stay the search's. The bytes are complete once the search call returned (a
streamed search too). They start with a format version of their own and a checksum: bytes that
are damaged, cut short or of another version fail with error kind 8 (search again); bump
`VERSION` when the bytes or what they mean change (the locator's rules, the tokenizer's terms).
The checksum finds damage, not forgery. Tests: `units/search/_saved_matcher.rs`.

**Matched word positions of chosen hits** (ABI 54; C ABI `se_search_hit_positions`,
C# `SearchSession.HitPositions(lineIds)`, Rust `SnippetSession::try_hit_positions`):
lazy, for the hits a host shows (e.g. a PDF page strip boxing the exact words); the
search itself does nothing new. Per line: the sorted, distinct 0-based token
positions (the index tokenizer's numbering, as the postings and `WordWindow`) of the
matched words inside the line's best (word-tightest) window, read from the postings
of the asked lines only. Phrase / distance / ordered queries give only the
occurrences forming the match; a one-word query the window's one occurrence;
wildcard / prefix / fuzzy / expansion words count through the terms their walks
matched; phrase alternatives: the first way of matching that succeeds. Null for a
line not in the index or a match only across a line break. Throws on an index
without positions. Test `positioned::tests::hit_positions_span_the_word_window`.

**Marked terms of chosen hits** (ABI 91; C ABI `se_search_window_terms`,
C# `SearchSession.WindowTerms(lineIds)`, Dart `SearchSession.windowTerms(lineIds)`, Rust
`SnippetSession::try_window_terms`): lazy, only the lines asked (a host pages them). Per line:
the term ids (the session's term table, `se_search_take_new_terms`) of the marks the line's
snippet would get, in document order, read from the postings with no text: the best
(word-tightest) window, the context words on each side counted in word positions, the
marks' occurrence rule run on the words there. A host derives from it what depends only on
which words matched and in what order (Kitvei HaKodesh's relevance key: out-of-order and
inexact-form penalties) for hits whose text it does not read. Equal to the text's marks
(repeats in a row aside) except where the text reads a word twice at one position (a paired
reading: `(w) [w]`, geresh / gershayim, maqaf) near the window: the text's context then
reaches other positions. Null and errors as `se_search_hit_positions`. Test
`from_positions::window_terms_equal_located_marks` (every request shape; lines without a
paired reading equal).

Cross-line matching on an index with positions decides every candidate pair
on the joined positions (`search/_cross_line.rs`: `L` up to its last content word,
`L + 1` from its first content word, from the `line_last` / `line_first`
fields; `SnippetWindowLocator::tokenize_occurrences_across`), running the
way of matching's own matcher across the break: FtsLib's distance and
order, a cover across an edge enumerator and Otzaria's proximity alike. So
the cross-line hits are exact too, and a hit with `next_line_id` passes the
in-line decision (its pair already passed).

The window is the word-tightest one (`SnippetWindowLocator::set_word_span`,
the user's decision): a session on an index with positions picks, on the
displayed rows' texts too, the window spanning the fewest word positions,
the earliest on a tie, so the snippet shows the same occurrence the search
decided on. Text is read only for the rows displayed (UTF-16 offsets of the
window and marks). By default nothing per hit is kept beyond the hit and its
doc: the window is a pure function of the positions and is found again for a
displayed row. A deviation from FtsLib, named under
"Differences from FtsLib". An index without positions keeps FtsLib's path
step for step (character-tightest window, the text decides).

Measured on the full library (`tantivy16-positions`, this machine, medians
of 5 runs after a warm-up, one process per query; before = `eefabda`):

| query | hits before -> after | first batch | complete (exact) | hit 100 000 | peak private memory |
|---|---|---|---|---|---|
| one common word (2 letters) | 1,123,609 | 219 -> 11 ms | 219 -> 150 ms | 219 -> 28 ms | 139 -> 152 MB |
| one very common word | 2,005,892 | 253 -> 12 ms | 253 -> 188 ms | 253 -> 27 ms | 179 -> 165 MB |
| prefix wildcard | 481,974 | 70 -> 8 ms | 70 -> 50 ms | 70 -> 22 ms | 49 -> 51 MB |
| fuzzy ~1 | 140,677 | 38 -> 9 ms | 38 -> 30 ms | 38 -> 30 ms | 24 -> 25 MB |
| narrow word | 4,053 | 7 -> 7 ms | 7 -> 8 ms | - | 7 -> 9 MB |
| two words, plain AND | 15,569 | 16 -> 7 ms | 16 -> 11 ms | - | 10 -> 10 MB |
| two words, distance 5 | 15,569 -> 7,418 | 11 -> 8 ms | text (11 ms + 409 ms locate + fetch of 15,569 texts) -> 28 ms | - | 9 -> 14 MB |
| two words, in order, distance 2 | 155,198 -> 78,061 | 43 -> 12 ms | text (43 ms + 2360 ms locate + fetch of 155,198 texts) -> 163 ms | text (~100k texts) -> none | 25 -> 33 MB |
| three words, distance 10 | 14,003 -> 835 | 22 -> 11 ms | text (22 ms + 516 ms locate + fetch) -> 35 ms | - | 11 -> 16 MB |
| two words, proximity any order (span query) | 7,417 | 29 -> 12 ms | 29 -> 24 ms | - | 15 -> 16 MB |
| two words, proximity in order (span query) | 78,061 | 101 -> 13 ms | 101 -> 86 ms | - | 22 -> 22 MB |
| three words, proximity | 2,008 | 59 -> 28 ms | 59 -> 39 ms | - | 18 -> 18 MB |
| quoted phrase (cross-line) | 67,664 | 390 -> 32 ms | 390 -> 294 ms | - | 56 -> 41 MB |
| two words, distance 5, cross-line | text -> 7,583 | text -> 21 ms | text (locate + fetch of every candidate pair) -> 84 ms | - | -> 21 MB |

Before, "first batch" = "complete" = the whole search (every hit
collected). A cross-line search's chunk runs the cross-line pass on its
own lines only (`CrossInput::range`: the slots' postings read from the
chunk's first doc; the per-line columns opened once per search), so its
first batch no longer waits for the whole search (cross-line rows: best
of 3 runs). "text": the exact total needed every candidate's text located
(locate time measured on a 2000-text sample and extrapolated, issue #21
probe) plus fetching all those texts from seforim.db. The in-order query's
78,061 hits now equal the in-order proximity's, as they should. Memory: no
per-hit arena; the peak moves by a few MB (a chunk's positions) and drops
for the 2M-hit word.

## Otzaria's text and query helpers (otzaria_search_engine 7.2.0 / 7.6.2)

The search helpers an Otzaria host took from its old engine, `otzaria_search_engine` 7.2.0
(the version the app's `pubspec.lock` pins), built into this engine so the app can drop
the old package. Results are byte-identical to the old engine's (golden tests below).

- **Query helpers**: `sanitizeQuery`, `splitQueryWords`, `queryWordSpans` (the words
  per-word options are keyed by, with their UTF-16 source ranges; a paired reading gives
  its second reading only).
- **Display highlight**: `generateHighlightPattern` (advanced search: distance, per-pair
  spacing, alternative words, per-word options, any order) and
  `generateSmartHighlightPattern` (smart search, `lexicalMode` exact / fuzzy), each with its prepared
  matcher (`findMatches`, `findWordMatches`, `allowsCrossLine`; displayed HTML in, UTF-16
  ranges out), and `generateLiteralHighlightPattern` (the literal in-book search regex).
- **Bold-only and PDF-page matching** (7.6.2's calls): `findMatchesInBold` /
  `findWordMatchesInBold` match only tokens inside the line's source-bold text (`<b>`,
  `<strong>`, `<h1>`-`<h6>`, inline `font-weight` 600+; never inside `<script>` /
  `<style>` / `<template>`; `otzaria_text_bold.dart`), or inside the caller's own
  `sourceRanges` (malformed ranges match nothing); `findPdfWordMatches(wordMatchMode,
  wordMatchCount)` paints, on a plain-text PDF page, the words of every layout line holding
  enough distinct query words, else every word match when only the page as a whole does.
  Checked against 7.6.2's own output (`dev/otzaria-text/golden-762.json`; the existing
  helpers give the same output in 7.2.0 and 7.6.2 on the golden inputs).
- **Index highlight**: `generateIndexHighlightPattern`, `generateIndexFuzzyHighlightPattern`
  and `generateIndexSmartHighlightPattern` (an opened book painted with exactly the index
  terms the search matched). The old engine scanned its own dictionary for each word's
  terms; here the terms come from this engine's search, which hands its walks' matched
  terms back per query word (Dart `ResultList.wordTerms`, `SearchSession.groupTerms`, C# `SearchSession.GetGroupTerms`, C ABI `se_search_group_terms`:
  the `MatchedTermsSink` sets, aligned with the request's groups), and the pattern is
  built from them by Otzaria's own code (`build_display_highlight_from_terms`,
  `smart_query::display_pattern`). The host gives: advanced = each word's group terms;
  fuzzy = each token's (`fuzzyIndexHighlightTokens`) terms from a fuzzy search of the
  token at the request's distance plus its dictionary forms (none at distance 0); smart =
  the same per word of `smartIndexHighlightWords`. The engine adds the token and its
  quote-free form, and reads every term as Otzaria's plain `text` field holds it (a
  keep-marks index's marks dropped).
- **User regex in a book**: `parseUserRegex` (kind, folded pattern, words) and
  `prepareUserRegexMatcher` (its matches in displayed text). Built on this engine's own
  port of Otzaria's user regex (`user_regex::parse` / `parse_line`, `line_regex`), with
  `user_regex::plan` added for the classification. The app's in-book regex search
  (`searchUserRegexInContent`) and its PDF regex pattern are app code over this matcher.
- **Book stamps**: `textHash` of a text (`contentFingerprint` / `contentFingerprintBytes`,
  already in the Dart package), `contentHash` (`bookFingerprint`) and `metadataHash`
  (`bookMetadataFingerprint`) as pure Dart FNV-1a 64; the `textHash` of a library book
  (`libraryBookContentFingerprint`) as `bookContentFingerprint(bookId, dbTitle:,
  withNotes:)` on a `SeforimSqlDb` (extension `OtzariaBookFingerprint`): `SeforimSqlDb.bookContentRows`
  reads the rows and `line_note` rows exactly as the old engine did (title check,
  `lineIndex, id` order, TEXT bytes as stored, frames decoded, NULL empty) and Dart
  assembles and hashes the text (`libraryBookTextFingerprint`: `line_note` bodies put back,
  `data:` URIs of 64+ chars dropped, a leading BOM skipped only with a data URI), so
  existing index stamps stay valid.

Layers (ABI 68): Dart `otzaria/lib/otzaria_text.dart` (package
`otzaria_search`) with the old package's names (`sanitizeQuery`, `splitQueryWords`,
`queryWordSpans`, `generateLiteralHighlightPattern`, `generateHighlightPattern`,
`generateSmartHighlightPattern`, `generateIndexHighlightPattern`,
`generateIndexFuzzyHighlightPattern`, `generateIndexSmartHighlightPattern`,
`parseUserRegex`, `prepareUserRegexMatcher`, `libraryBookTextFingerprint`); the engine
gives only generic capabilities: the user-regex plan (`se_regex_plan`, Dart `regexPlan`),
the whole-term matcher of a word pattern (`se_term_regex_open` / `_is_match` / `_free`,
Dart `TermRegex`), the line matcher (`se_line_regex_open` / `_find` / `_free`, Dart
`LineRegex`) and `se_search_group_terms`. Not in C# (KitveiHakodesh uses none of them).

Not ported, with the existing engine path that serves it:
- `searchUserRegexStream` (the old index's `/.../` search): this engine's own search runs
  `/.../` queries (term kinds as walks), streamed; the line kind runs in a book's
  text (`UserRegexMatcher`) and over the library (`line_regex`, ABI 71).
- User-books / attached-database sources of `libraryBookContentFingerprint`: Otzaria app
  sources; a host opens such a DB with `SeforimSqlDb` and calls the same method
  (`withNotes: false`, as the old engine read them).

Deviations (named):
- The code is ported line for line into Dart (`otzaria/lib/otzaria_text*.dart`; first
  into Rust, the former `otzaria-compat` crate) (Otzaria's tokenizer core,
  query normalisation, display classes and matcher; MIT, see THIRD-PARTY-NOTICES), not
  rebuilt on this engine's FtsLib scanner: option keys, regex strings and match offsets
  must be the old engine's byte for byte, and the two word models differ in details
  (entities, tags, quotes at edges). `quoted_phrases` (Otzaria's sidecar code) is ported
  too (`otzaria_text_display.dart`).
- `char::is_alphanumeric` is a pinned table (`otzaria_text_alnum.dart`): the 7.2.0
  release binary has a newer Unicode than this toolchain (12,833 more letters / digits),
  found by probing its `splitQueryWords` on every code point; the table makes the
  helpers independent of the toolchain. Lowercasing follows Dart's `toLowerCase` with
  Rust's final-sigma rule (no difference seen on the goldens; special casings such as
  U+0130 not checked).
- Dart's `RegExp` has no `\A` / `\z` and no capture positions: the patterns use `^` / `$`
  and each alternative's lead / root / trail are capture groups (root start = match start
  + lead length). A user regex's word patterns (Rust syntax) are not compiled in Dart:
  each token is tested whole by the engine's linear-time regex (`se_term_regex_*`, Dart
  `TermRegex`), so a nested quantifier cannot backtrack exponentially.
- Index highlight: the terms are this engine's (its walks, its cap of 2000 shortest
  first, where the old scan kept the first 2048 in dictionary order), so they differ where
  the searches differ: the divine-name placeholder spellings (issue #39) are painted too,
  and the fuzzy terms are Otzaria's own (the engine's default fuzzy rule is Otzaria's
  `QuoteTransparent`: the word as typed, quote included, against a term as written or
  without its quotes). Given the same terms the pattern is the old engine's byte for byte.
- `computeContentFingerprintBytes` and the stamps return a Dart `int` (unsigned 64-bit in
  two's complement, `fingerprintHex` for text) where the old package returned `BigInt`.

Tests: `otzaria/lib/test/otzaria_text_test.dart` (CI job `otzaria-text`) compares every
helper with goldens written by the old engine itself (`dev/otzaria-text/`: 33 queries incl.
paired readings, quotes, gershayim, marks, entities, digits, placeholder spellings; 18
highlight cases over all option kinds, distance, spacing, any order, alternatives; 15 user
regexes of every kind; matches on 9 texts with markup and marks; the former Rust port
reproduced them all, and the Divine Names in the inputs were replaced by placeholder
spellings with goldens regenerated by that port), the pure stamps, and the library book
`textHash` on a small DB (BOM, data URIs, rows with line breaks, notes with and without
`charPos`, a note inside a row's second line, invalid UTF-8, NULL rows, title check)
against the old engine's output. It prints the highlighting speed (`TIMING`).
`otzaria/demo/test/index_highlight_golden_test.dart` checks the index highlight
patterns end to end: the same 9 texts indexed by this engine (plain and keep-marks), each
case's terms from this engine's search, against `tool/seforim_index_goldens.dart`'s output
of the old engine over its own index of the texts (18 advanced cases, 33 queries x fuzzy
distances 0-2, smart exact and fuzzy 0-2), the two named term differences above set
aside.

## User index: documents outside the library (issue #44)

Since C ABI 68 everything in this section above the engine's generic peers, rules, own
columns and commit payload is the APPS' code (C# `kitveihakodesh/lib/SeforimDbReading/UserSpaceIndex.cs`,
Dart `db/user_index.dart`), on the generic API (Step 3, stage 10); the C exports and Rust names
below are those of the app layer's earlier home and are kept as its design record.

A host can index documents that are not in seforim.db (a user's folders of
Word files and PDFs, attached libraries) in SEPARATE user indexes, each with
its own directory (one per picked folder). The library index stays prebuilt
and keeps its own updates; user documents never write it. Nothing about PDFs
or file formats is in the engine: the host extracts the text and feeds lines.

- **A document is its PATH.** `put_document(path, stamp, lines, store_text)`
  adds or replaces the document at a file path (normalized: `\` becomes `/`,
  empty segments dropped, case kept), with a host stamp (size + mtime, a USN)
  and per-line locators (a PDF page, a FastDocView paragraph number).
  `delete_documents(paths)`, `LineIndex::documents()` (path, stamp, lines,
  stored). The registry (path -> number, stamp, locators, stored flag) is in
  the user index's commit payload (Dart) or in a log whose committed length is the payload (C#), so it lands
  atomically with the lines. All of it is the apps' code (stage 11).
- **Streamed put** (ABI 55): `begin_document(path, stamp, store_text)` ->
  book id, `add_document_lines(batch)` (indexes and `scope_key` continue over
  the whole document), `end_document()`; the same result as one
  `put_document`, which now runs as begin + lines + end. One open document per
  writer: a begin, put, delete or commit while one is open is an error, lines
  or end without one too; a rollback drops it. In the apps' code since ABI 69
  (the C ABI `se_writer_doc_begin` / `_lines` / `_end` of ABI 55 is gone); C# `UserSpaceIndex.BeginDocument` /
  `AddDocumentLines` / `EndDocument` (no Dart counterpart today) (line indexes, and so `scope_key`, carry over between batches).
- **Path field:** every line carries its path as an indexed `path` FACET
  (each ancestor folder is a term of the line, so a folder is one term query;
  schema = the library's + `doc_text` + `path`, in that order). The folder
  filter `path_prefixes` (search option / request) matches WHOLE path segments
  (`D:/Torah` is not `D:/Tor`; a file path matches the file), CASE-SENSITIVELY against the stored path (the host passes paths as stored; the engine folds nothing), works inside ONE
  index as well as across indexes, takes `\` or `/`, and several prefixes are
  OR-ed. It is resolved from the set's registries to book ids, then runs as the
  existing book filter on every path (search, counts, stream, cross-line,
  regex), intersected with `books`; library lines never match it. (The facet
  is verified equal to the registry in a test; the filter does not scan it:
  a prefix costs one pass over the documents, not over the lines.)
- **Internal ids (automatic, not in the API).** The engine still needs one
  unique `u64` per line across every user index (the `position` order of the
  union, cross-line `position + 1`, per-line bitmaps, per-book counts, dedup
  of a hit). It is derived from the path and stamp, so no host or central authority
  chooses it: book `2^62 + n`, line id and position
  `2^62 + (n << 22) + line` (4M lines per document), `n` = 40 bits of a fixed
  hash of the normalized path and the host's stamp of the file. A put picks a number free in its own index AND
  in every user index open in the process (a process-wide pool of document
  numbers; it re-hashes with a salt until free). A document put again with a
  new stamp gets a NEW number (issue #55 item 208), also when it was deleted
  and committed in between, and a replaced one never keeps its number, so a hit of a search opened before the replace
  resolves to nothing: `LineSources` / `lineSources` give null and
  `UserSpaceIndex.IsStale` / `UserIndex.isStale` say it is stale (the file
  changed: search again), never the new version's line. The stamp must
  change with the content. The registry stores each document's number, so documents
  put before keep theirs. Indexes searched together never collide as long as they are open when
  written (the host opens its set before writing). The same path in two
  attached indexes (overlapping folders) is refused at attach. The one
  remaining case, two indexes written while the other was closed, is found at
  attach (the error names both paths) and healed by a re-put of either
  document (the engine picks a free number; it cannot renumber on its own, a
  not-stored document has no text to re-index). Collision odds without the
  pool would be ~n^2/2^41. `line_sources(ids)` maps a
  hit's id back to path, locator, line number and whether its text is stored;
  library ids must stay below `2^62` (`USER_ID_BASE`).
- **Text per document:** `store_text` true keeps the line texts in the index
  (`doc_text`, read by `line_texts`: PDF pages); false indexes them without
  keeping them (Word-type files: the locator is the FastDocView paragraph
  number and the host reads the text from the file). The engine never reads
  `doc_text` itself: every check that needs a line's text (snippet locator,
  regex / cross-line checks without positions) takes
  it from the HOST per line id, as for a library line. `line_texts` gives
  `None` for a not-stored line, and `line_sources(...).stored` says which
  lines the host must supply, so a check is never skipped for a missing text.
- **Sets:** `LineIndex::attach_user_indexes(vec)` attaches any number of user
  indexes (`attach_user_index` = a set of one; C ABI `se_index_attach_users`;
  C# `UserSpaceIndexSet`). The search option `sources` picks them: `all`
  (default) = the index plus every attached one, `library` = the index alone,
  `user` = the user indexes of the set. "all" is ONE search over the union of
  every index's segments (tantivy `Searcher::union`): every option, cap,
  filter, count and BM25 statistic is global, exactly as on one combined index
  (a test compares hits, order, scores and counts with one combined index).
  **No library is needed:** a user index leads the set (it is a
  `LineIndex`) and the others are attached to it. Leading-`*`, fuzzy and
  substring expand through each index's own FM sidecar over its own
  dictionary, and ONE cap ranks the candidates of all as the walk does (FM
  rank, zero-width length, doc count summed over all, pinned typed word);
  A user index is never re-sorted (its
  positions are its ids). Cross-line matching covers user documents (a line
  continues only onto the next line of its own document); its per-line bits
  switch to sparse words for a range reaching the user ids, dense for the
  library. Every index of a set needs the library's options and a schema that
  extends its fields. Everything the engine writes stays in the index
  directories the host gives it.
- **Per-hit score (opt-in):** the search option `with_scores` (default off, free when off) gives
  every hit its BM25 score over the statistics of the WHOLE union searched (`Searcher`'s summed
  document counts, document frequencies and token counts, so a set of user indexes scores as one
  combined index: tested hit by hit), `SearchResult::scores()` / `se_search_copy_scores` /
  C# `PlacedHit.Score`. The order stays the requested one (catalog / generation); the hits are all
  collected first (no scan fast path), so the first hit arrives after the collection. Per query
  word: tantivy's BM25 (idf from the union, the line's field norm, the term frequency from the
  postings; 1 on an index without positions), summed over the words. A word that expands
  (wildcard, fuzzy, grammar, forms) scores as ONE synonym term (`SharedStatistics`: the matched
  terms' document frequencies summed, at most every document, and their frequencies in the line
  added), because tantivy gives expansions no BM25 of their own and per-term scores would let a
  word with many expansions outweigh one with few. A cross-line hit is scored on its first line;
  phrase alternatives (acronyms) are not scored. Not combined with `order: relevance` (Otzaria's
  own scores, which sort). `relevance::bm25_scores`.
- **C ABI** (version 38; 37 was): `se_user_index_create` / `_open` / `_handle` /
  `_close`, `se_index_attach_users`, `se_writer_put_document` (JSON `path`,
  `stamp`, `store_text`, `lines`; `key` is still read as `path`; a line is
  `text`, `locator`, `scope_key`, `no_cross`, unknown fields refused, ABI 49),
  `se_writer_delete_documents`, `se_index_documents`, `se_index_line_sources`,
  `se_index_line_texts`; search options `sources`, `path_prefixes`. Dart:
  `createUser` / `openUser` / `attachUserIndex` as before (JSON keys follow).
- **C#** (`KitveiHakodesh.Search`, netstandard2.0; plain P/Invoke, own JSON,
  no reflection): `UserSpaceIndex.Create/Open` (+ `.Index` for writers, FM
  sidecar, search alone), `SeforimIndexWriter.PutDocument(path, stamp, lines,
  storeText)` / `DeleteDocuments(paths)`, `UserSpaceIndexSet(indexes)` with
  `Index` (search with `SearchOptions.PathPrefixes` / `Sources`),
  `Documents()`, `LineSources(ids)`, `LineTexts(ids)`; self-test
  `user index set` in the demo.

## Semantic search

The old semantic code lives on branch `old-semantic`. On master only SeforimSemanticSearch remains (see CLAUDE.md, "SeforimSemanticSearch").

### Where files go (CONTRIBUTING, "The host chooses every folder")

Everything the semantic engine writes or reads lies in a folder the host passes: `vectors_dir` (the
set and its generation folders, each with its key directory `gen-N/keys.okd`; the key files in `keys/`;
the models in `models/<checksum>/` with their `.staging-` folders; downloads in `incoming/`) and, for
`mirror_dir`, the mirror. Nothing goes to a temporary, AppData, home or other default folder. One read
is not through a folder the host passes: the ONNX Runtime library is the host's `onnx_runtime` path,
else the one `OTZARIA_ONNX_RUNTIME` names, else the one beside the graph. Two work files, inside the
host's folder:

- The int8 copy of the query graph that highlights run (`<graph>.int8-<pid>-<n>.onnx`) is written beside
  the graph while the backend loads and removed right after; a copy left by a process that ended while
  loading is removed at the next load once it is an hour old. It needs write access and room for one
  graph in the model's folder, also when the host only searches; a folder that refuses it (read-only)
  leaves highlights on the query session, as any failed highlight load does.
- A vectors folder that refuses `keys.okd` gets the key directory built in memory (no scratch file).

### Updates, installs and checks (ABI 73, `mod sss` in `engine/src/ffi.rs`)

`se_sss_update_start(request)` runs SeforimSemanticSearch's `Engine::check_for_updates` on its own thread
(progress / cancel / wait / free). The request (`UpdateRequest`) also takes:

- `host_http`: every request goes through the host's own HTTP stack (proxy, certificates, a mirror's
  handler). The engine queues them; the host takes one with `se_sss_http_next(update, wait_ms)` (`{"id",
  "method", "url", "headers", "follow_redirects", "timeout_ms"}` or null) and answers with
  `se_sss_http_head` (status + headers), `se_sss_http_body` (bytes in order into an 8 MiB buffer: 0 taken,
  1 gone, 2 full = send again) and `se_sss_http_end` (null error = complete). A pull model, so a Dart host
  needs no native callback on a foreign thread. A request with no answer for 30 s fails as a network error.
  C# `SemanticUpdate.ServeHttp(HttpClient)`, Dart `SemanticUpdate.serveHttp(HttpClient, mapUrl:)` serve them.
- `local_source` (with `host_http`): the host answers from a local source: no page probe, timeouts or retries.
- `check_only`: the check stops before its first download; the outcome's `plan` (`UpdatePlan`: `releases`
  [{`release_tag`, `from`, `to`, `bytes`, `retrain`}], `bytes`, `model_bytes`, `model_label`) says what the
  update would install, for a consent step; null when up to date or nothing is published for the host's
  version. Nothing is downloaded or installed. (In the submodule: `UpdateRequest::check_only`.)
- `mirror_dir`: install from a folder the user has (gap 6: Otzaria's update mirror, a Drive copy):
  `otzaria-mirror-api.json` (formatVersion 1: `repositories {"owner/name": {releases, latest?}}`, `files
  {url: {path, size, sha256?}}`) at its root. The engine answers the GitHub releases API (pages, `latest`,
  `tags/`) and the files (with Range) from it, never the network; a URL it does not list is 404. Paths stay
  inside the folder (no symlinks). Not with `host_http`. A folder without the index: `not_found`.

Without a set or an engine:
- `se_sss_vectors_format(dir)`: `keyed` (the set this engine opens), `oxv` (Otzaria's earlier format: an
  update replaces it), `unknown` (damaged or newer), null (nothing installed). No error for a foreign format.
- `se_sss_vectors_info(dir)` carries `format`; an `oxv` set reads as such (its library version, segments),
  not as damage.
- `se_sss_model_check({"model_dir", "graph"?, "onnx_runtime"?, "text"?}, cancel)`: loads the query model with
  the given ONNX Runtime and embeds one query, as a search would: `{family_id, checksum, quantization,
  tokenizer_checksum, embedding_dim, graph, backend, norm, load_ms, embed_ms}`; `model_missing` /
  `onnx_runtime_unavailable` when it does not load.

C# and Dart return typed results for every semantic call (`SemanticInfo`, `SemanticModelInfo`,
`SemanticVectorsInfo`, `SemanticCoverage`, `SemanticCoveredBooks`, `SemanticUpdateOutcome` with
`SemanticUpdatePlan`, `SemanticModelCheck`); the wire format is unchanged. Tests:
`dev/engine-tests/ffi/sss.rs` (both wire formats, a local stand-in GitHub), the C# `semantic-selftest`,
Dart `otzaria/demo/test/sss_test.dart`; CI job `sss-bindings` (push-checks.yml).

### Combined (hybrid) search (ABI 72, `search/_hybrid.rs`)

One call, `LineIndex::hybrid_search` / `se_hybrid_search(index, sss engine or null, request, token)`;
C# `SeforimIndex.HybridSearch(HybridSearchRequest, SemanticEngine?, CancellationToken)`, Dart
`SeforimIndex.hybridSearch(HybridSearchRequest, vectors:, cancel:)`. Behaves as Otzaria's hybrid mode
(otzaria_search_engine 7.6.x `SemanticEngineBackend`).

1. Full-text side: the host's `SearchOptions` (or `full_text_request`), run as the regular search (exact /
   fuzzy words, books), the same streamed `SearchResult`, scored by BM25 (`with_scores`) and ordered best
   score first, ties in catalog (or generation) order, sorted only as far as read (`by_score`: the
   `LazyOrder` a relevance search streams with; ABI 79). The first `lexical_pool` lines of it (default twice
   the window fused, at most 10,000) are the lexical candidates. The search is held open: a wider window
   (a session's later page, or a filtered search widening) reads on in it, it is never run again.
   It holds at most 10,001 lines (the largest pool and one more): the rest are dropped when scored, or,
   when the positions still decide the hits (a phrase, a distance), the producer stops once that many
   passed; only lines the semantic key can name (book ids within 32 bits) are kept. It runs on its own
   cancel token (a page's cancel stops only that page; freeing the session ends it) and does not pause
   for the host after its first batch. `fulltext_total` is every full-text line when
   `fulltext_total_exact` (plain words: always, counted when scored), else the lines read so far.
   With Otzaria's relevance `order` the whole list is read and its best 10,001 by score kept.
2. Line key: the semantic side names a line `(book.id, lineIndex)`. Its lineIndex = the hit's catalog position
   less its book's least live position in the index holding the line (`LineIndex::hit_book_starts`: the index
   of the set with a live line of that id, book and position; then per segment of that index alone, the book's
   doc range from the cached book map and its first live doc of that book, the minimum over segments; peers'
   positions are never mixed in). This
   holds because both apps write a book's lines densely in lineIndex order: the build, a per-book update (the
   book's new start in the current numbering; it may overlap other books' old positions until the repack, which
   does not matter since the start is read per book and deleted docs are skipped) and the repack (keeps each
   book's spacing). No extra column and no rebuild. A host with other positions names a u64 column
   (`columns.line_index`). Optional `columns.section` / `line_hash` (u64) and `text` (stored) feed the section
   bonus, duplicate penalty / identical-text grouping and the phrase / rare-word bonuses.
   The library index stores no text, so the host gives it (`host_texts`, ABI 82; sessions only): a page
   answers `need_texts`, the line ids of its window's full-text pool it holds no text of (never more than the
   pool: windowed), the host gives them (`se_hybrid_session_add_texts`; C# a text source on `HybridSession`,
   Dart `HybridSession.page(texts:)`, `AsyncHybridSession`, `SeforimLibrary.hybridSession` reads its data
   source itself) and asks again; the page goes on from the open search (nothing runs twice). Markup tags are
   read as spaces. The texts feed the phrase / rare-word bonuses. A session asks for no texts when the
   ranking it resolves (`semantic.ranking`, else Otzaria's with `otzaria_ranking`, else the preset
   `semantic.profile`, Balanced by default) has no phrase or rare-word bonus, unless identical-text grouping
   keys lines by their text (no vector set, no `columns.line_hash`). The identical-text key (duplicate penalty,
   identical-text grouping) of a full-text line is, with a vector set, the semantic side's own key of that line
   (its first window's key in the key file, `Engine::line_hashes`), so a line both sides find groups with the
   same copies; without a set, its text's letters (FNV-1a over letters only, 0 under 12 letters, as Otzaria's
   line hash). Where this differs from Otzaria 7.6.2: Otzaria keys every line (both sides) by its letters; here
   with a set both sides use the first window's key, which for a short line embedded with its neighbours'
   context is not its letters: identical lines of 12 letters or more and under 20 characters, which 7.6.2 groups,
   stay apart here unless the host names `columns.line_hash`, read for both sides' lines. A line's section is
   the index's scope role (`LineDoc::scope_key`, the section of a same-section search) unless the host names
   `columns.section`, for both sides' lines: the key file holds no section, so the set's resolver is wrapped
   (`semantic_lines::Described`) and each line it gives is looked up in the library index by its book and line
   (`LibraryLines::describe`: its position by binary search in the segments holding its book; with
   `columns.line_index`, over the book's docs). Read only when the ranking has a section bonus / duplicate
   penalty (the Best preset) or the grouping needs it. A section or a hash of 0 is unknown and never groups;
   the attached indexes' lines have none. A full-text line of a book in `foundational_books` (ABI 92; the host's
   foundational books, Otzaria's `/base` facet) carries `/base`, so the ranking's foundational bonus (0.002 in
   `plain_fusion`) is added to it, as Otzaria 7.6.2 adds it to a line of a `/base` book; other lines carry no
   facet. The semantic side's lines of those books carry `/base` too (ABI 95: the books go to
   SeforimSemanticSearch's optional `HybridRequest.foundational_books`), and its foundational-books query (the
   ranking's `foundational_candidate_share`) searches those books; with no `foundational_books` that query does
   not run and no line carries the facet (an Otzaria feature, off unless the host names the books).
   `relocate_lines` (ABI 95, an option, off by default; sessions only): the vector set's lines are moved to where
   they are in the host's library now, before fusion, for a library at another version than its set, through
   SeforimSemanticSearch's resolver hook (`hybrid_search_pooled`). Rarely needed: a library update always
   comes together with its set's update (one atomic update), and a library updated without its set is a wrong
   update; it exists because Otzaria asked for it. The engine never turns semantic search off when the versions
   differ (`se_sss_library_version` reports the set's); the host decides, and sets the option while they differ.
   A page then returns only `need_books` (books its hits name whose rows the session does not hold); the host
   gives each book's rows and notes (`se_hybrid_session_add_book_rows`; C# `HybridSession` /
   Dart `HybridSession` take a `bookRows` callback and answer it themselves) and asks again; the semantic side runs
   again, the full-text search stays open. A set line lands on the line whose first window has its key
   (`semantic_lines`: the published sets' recipe, `seforim_text::book_windows`, over the rows), its own index
   first, else the nearest; a line whose text changed is left out (never shown at a wrong line). With the option
   on, a full-text line's identical-text key is its text's letters (the set's keys name the set's lines). Outside
   fusion (`se_sss_search`, nearest) the host maps a page's lines itself with `se_sss_relocate`.
3. Semantic side, fusion, ranking, grouping, page: SeforimSemanticSearch's own `HybridCoordinator` through
   `seforim_semantic::Engine::hybrid_search_pooled` (not re-implemented here). Without a vector set the same
   coordinator ranks the lexical lines alone, with `fallback_reason`. `semantic_available` false with
   `semantic_skipped` true: the semantic side was not asked (lexical mode, no library line to search, or a
   query, a quoted phrase by default, that gives it no weight), so nothing is wrong with it.
   The semantic side's half is kept across a search's windows (`SemanticHalf`, one `SemanticPool`): the first
   scan of the set reaches the first window, the next one 8 windows (`SCAN_AHEAD`), so a session's pages up to
   line 1,600 take two scans (query embedding, scan, line resolution) and all 10,000 lines three; each window
   only fuses again. The first scan is not deeper because `total` counts every candidate scanned: the first
   page keeps the `total`, order and time of a one-window search; after it `total` grows, as it always did with
   the windows, in fewer and larger steps. Votes start over; `relocate_lines` scans window by window (a deeper
   scan would ask the host for the rows of more books).
   `plain_fusion` (ABI 90; ABI 87 to 89's `otzaria_ranking`, still read) ranks as Otzaria 7.6.2 does when passed no ranking options: its default
   ranking (`SemanticRankingOptions::defaults()`: rank fusion `1 / (60 + rank)` from each side, no phrase /
   rare-word / section bonus or duplicate penalty, foundational bonus 0.002) and the full-text lines in its
   lexical order: exact words by BM25 with each word counted once per line, words adjacent in order as its
   exact phrase query (the phrase's occurrences in the line, the words' IDFs summed; scored in ranges on the
   search pool like the default scores; a whole-query quoted phrase, or `proximity` ordered with every gap 0,
   scores as that phrase too, issue #55 item 117); fuzzy words in the relevance order (its ranked fuzzy
   query; an excluded fuzzy word does not switch to it, item 118). Its foundational-books query takes 7.6.2's
   half share (`foundational_candidate_share` 0.5, `SemanticRankingOptions::defaults()`), and runs only when
   the request names `foundational_books` (until ABI 95 it was 0: the set's resolver refused the facet, item 121). A line regex (`line_regex`) cannot be the full-text side of a combined search: it is refused
   (item 116). An explicit `semantic.ranking` still wins. Checked against Otzaria 7.6.2 itself on a fixture, exact and fuzzy,
   ungrouped and identical-text grouped (every place the same line, group and score):
   `otzaria-hybrid-reference.yml`.
4. `votes` (`{text, relevant}`): the query vector moved toward the relevant lines' passage vectors and away
   from the others (Otzaria's Rocchio, weights 1.0 / 0.3); ignored in lexical mode.
5. `order: books` + `book_order` (the host's catalogue or generation order): the whole fused list (up to 10,000
   lines, `seforim_semantic::MAX_K`) is ordered by book, then line, before the page is cut, as Otzaria orders the
   bounded session before its first page. Any list cut at 10,000 lines says `truncated`, and `has_more` is false
   at the cap (no page past it). A full-text-only search (`mode: lexical`) in books order with no grouping fuses
   nothing (`HybridSearchRequest::plain_route`): it is the regular search with no scores, in the books order
   (the books `book_order` lists, in its order, then the rest by book id; each book's lines in order), held
   open and read as far as the page and one line more: no lexical pool, no 10,000-line cap (offsets and
   `has_more` go past it; `has_more` exact), `total` / `fulltext_total` the lines read until the list is
   complete (`fulltext_total_exact`), hits with `score` 0 and no `lexical_score`, no texts asked for, votes
   ignored. When that order is the catalog order (one index, one segment sorted by position, each book's
   lines after the previous book's) the search runs in catalog order; otherwise it runs as a generation
   order of one book per generation. Both stream. Lines out of the
   semantic key are left out as in a fused list.
6. Filters: the semantic side's lines pass the full-text side's `position_ranges` and `skip_positions` too (a
   semantic line's position = its book's first position in the library index + its line index), grouped lines
   included; a lead out of them gives its place to its first grouped line in them (that line's own line id,
   full-text score, its own vector score and window, and its source, `both` when both sides found it; the
   group's fused score keeps its rank; every grouped line carries `semantic_score` / `window` when fusion took
   its vector: the score fusion took (none when it left the vector out, as RRF does under the threshold) and
   the window of that same occurrence). `position_ranges` narrow the semantic side to the books they cover (the ranges' docs found by
   binary search on the position column, only their book ids read: no whole-library scan for a search inside a
   book).
   With a filter the window widens (doubling) until the page is full or no wider window can add a line (the
   window is the cap, 10,000, or held the whole fused list); `order: books` fuses once (its window is the cap).
   When the semantic side can serve no line (`sources: user`, the attached indexes alone: the vector set holds
   library lines; ranges that cover no library book; or none of the books asked for in the ranges; each its
   own `fallback_reason`) a hybrid search runs on the full-text side alone and a
   semantic-only search returns no hits, with `fallback_reason` saying why. Lines out of the semantic key are
   left out before the lexical pool is cut. The full-text search, its scores and the line indexes read one view
   of the index set: its searchers are pinned on the calling thread when the search opens, and the open
   search, the filters and the line indexes keep that view; a reload landing meanwhile (a build
   commits while searches run) is not seen. A session needing a wider window after the index changed fails as
   stale.
7. Result: the page (`book_id`, `line_index`, `line_id` when the full-text side found it, `source`, scores,
   `window`, `merged`), `total`, `group_count`, `fulltext_total`, `fulltext_candidates`, mode, fallback.

Lines whose book id or line index does not fit 32 bits (footnotes' virtual notes books, user documents) cannot
be named on the semantic side and are left out of the combined list (`fulltext_total` still counts them).
Checked on the full seforim.db (hybrid-full-library.yml, run 50947374523, the C#-built library index of
7,920,835 lines): every book's lineIndex runs 0..n-1 (0 offending books of 8154), and all 300 first-page hits of
6 queries match seforim.db's (book, lineIndex) by their line ids. First page (50) with no vector set, warm
median: 7-20 ms, 78 ms for שבת (250,061 full-text hits). The semantic side's own time (query embedding and the
vector scan) is not in that number: CI has no full vector set.

The two sides run at once: the full-text search on the calling thread while the semantic side (votes, query
embedding, vector scan, resolution) runs on another (`seforim_semantic::Engine::hybrid_search_with`, the
coordinator's `prepare_semantic` / `fuse_prepared`); then the fusion.

Paging (ABI 74, 75, 76): `HybridSession` (`se_hybrid_session_new / _page / _set_votes / _free`; C# `HybridSession`, Dart
`HybridSession`), as Otzaria's pagination session: the pages continue the lines shown, so no line repeats or is
skipped although a wider window fuses into another order (a stateless `se_hybrid_search` with a larger offset
fuses a larger window and can). The first page fuses a window of max(100, 2k, offset + k) lines; a page past what
the session holds fuses a doubled window (up to 10,000 lines), keeping the lines shown in their places and adding
the rest in the new order without the lines held; a page already held is served from the session (no search).
Under grouping every line of a hit's group is held: a later group leaves out the lines held; its new lines join the
hit holding its lead when that hit is not shown yet, else come as a hit led by the first of them. New votes rank
the lines not yet shown again (the lines of shown hits stay held). The session is done when the window held every
fused line and neither side was cut (the lexical pool, or a semantic side that may have filled its window), or at
the cap (10,000 lines: `has_more` false there, an offset past it refused). Every result carries `has_more`. A page
served from the lines held always comes; one that needs a wider window after the index (its segments or deletes,
peers included) or the vector set's generation changed since the session's first window fails with a stale-session
error: start a new session.

`truncated` is true whenever the fused list passed the 10,000-line cap; with `order: books` and a vector set it
almost always is (the semantic side fills its candidate window), and only means the lines past the cap are not
ordered or paged.

## Parity with FtsLib (measured)

`dev/ftslib-parity/` runs KitveiHakodesh Core's own searcher on the installed FtsLib
index (`FtsLibDump`) and our demo (`SeforimSearch.Demo dump`) on the same DB
and query list, then diffs every hit with `compare.py`. The diff covers hit
order, word distance, snippet window, flags (short bit included), and each mark's
offsets and term.

On the full Otzaria DB (7,080,797 lines), first 2,000 hits per query: 16 of
17 queries were identical. That covers plain words, multi-word, `%`, `*`, `?`,
`|`, and distance 0/2/5. The one difference, `word~N`, was analysed: it was
OUR bug, not FtsLib's. The fuzzy DFA counted the intra-word quote of יצי"ק
as an edit, while every other query kind treats the quote as transparent
under ignore-gershayim. Fixed (fuzzy `ignore_quotes`); see the comparison
report for the current numbers.

Two of our named differences below (a `*` of any length, a word ending at a breaking
tag's `<`) are applied to the FtsLib baseline itself
(`dev/ftslib-parity/ftslib-named-differences.patch`, put on by `run-all.sh` in its own
worktree), so everything else is still compared exactly, with no rule that lets a difference through.

The larger set (`dev/ftslib-parity/queries-large.txt`, 58 queries: every query
kind, quoted words, distances, OR groups, long phrases), first 20,000 hits
per query, gave 48/58 identical on both index flavours. Every difference was
analysed before fixing (whose bug is it?):
- **FtsLib bug, fixed in FtsLib:** `HtmlWordScanner` computed a word's
  visible start without its quotes, which shifted long snippets' context trim
  (5 queries, 1-3 hits each). Fixed in KitveiHakodesh `e2a454ed`.
- **Our bug, fixed:** under the 2,000-term cap a word and its quoted
  variants (שב"ת, מל"ך) took separate slots, crowding rarer words out
  (`*דוש*`). They now share one slot (tantivy `e1ca3da4`, FM path too).
- **Our bug, fixed:** our `%` prefix table had `ום` (vav + final mem) where
  FtsLib's bytes are `ומ`: the port copied FtsLib's comment, not its escape
  (4 `%` queries). FtsLib's misleading comment fixed too (`2289253d`). Both
  tables are now checked byte-for-byte against FtsLib's escapes.

After the fixes those 10 queries are identical on both flavours; the full
58-query rerun is in the comparison report.

Full build (C# demo, .NET 10, 7,080,797 lines, measured 2026-10-21, index
format `tantivy7`: Otzaria's tokenizer rules):

| Stage | With positions | Without |
|---|---|---|
| indexing (read DB, tokenize, write segments, commits) | 10.7 min | 7.0 min |
| merge into one segment | 3.3 min | 2.1 min |
| FM-index sidecar | 0.1 min | 0.1 min |
| total | 14.2 min | 9.3 min |

The previous build (`tantivy6`) took 8.1 / 5.2 min on a quieter machine; the
merge, which does no tokenizing, also took 1.3x / 2x longer this time, so
most of the difference is the machine. The scanner itself, benchmarked
side by side on the same synthetic text, runs at the old speed (114-141
MB/s against 127-168 MB/s).

Index size 1,624.0 MB with positions (was 1,619.9): postings `.idx` 749.9
MB, positions `.pos` 720.2 MB, FM sidecar 43.9 MB, term dictionary 41.4 MB,
empty doc store 28.5 MB, fast fields (line id, position, book id) 25.8 MB,
field norms 14.2 MB. Without positions: 731.6 MB (was 723.7; `.idx` 581.1
MB, `.term` 37.7 MB, `.fmi` 43.9 MB). The dictionary now holds about 280
distinct chars (every script is a word char), so the FM sidecar uses 16-bit
codes. FtsLib's own index (`fts8`, same words): 746.0 MB (was 745.2 MB),
built in 16.2 min (lines 13.8 min, compact 1.0 min, term dictionary 1.4
min). Parity against the new FtsLib, both flavours: queries-diff10 10/10,
queries-large 61/61, queries-words 14/14, queries-rules 21/21 (period,
brackets and bidi chars inside words, Latin and Greek words, trailing
geresh, typographic quotes, presentation forms, paired readings, a word too
long to be indexed).

Search (same index, `search_report.py`, 17 parity queries): the engine's
part (walks + collecting every hit) takes 29–330 ms per query, and the first
batch of located results reaches the host in 0.4–0.9 s. The C# demo's
`search` command then fetches and locates EVERY hit, so its totals (0.7 s for
315 hits up to 50 s for 270k hits) measure the host's full-result loop, not
what a page needs.

## Differences from FtsLib (known, deliberate)
Deviations from Otzaria are named inline with each feature ("Deviations,
named"); the hit-count comparison in BENCHMARK-RESULTS.md classifies
every differing query.
- **Wildcards have no FtsLib limit** (appendix F, "Search flags and design appendices"; the
  user's decision): FtsLib rejected a pattern with fewer than 2 letters or
  more than 4 `?`s and let a `*` match at most 3 characters (leading), 4
  (trailing / internal) or 7 (both ends). Here only the walk cap limits a
  wildcard (default 2000, shortest first), so a one-letter pattern (`a*`)
  or a long star searches where FtsLib skipped the slot or found fewer
  terms: FtsLib parity breaks on purpose for such patterns (identical for
  patterns within FtsLib's limits, unless the cap cuts differently because
  longer forms now compete). Only a pattern with no required letter is
  rejected. For a word with one `*`, or one at each end, the cap never drops a
  term FtsLib finds: it keeps the shortest, and FtsLib's are the shorter ones.
- **Word-tightest window on an index with positions** (issue #21, the
  user's decision): the snippet window (and the occurrence a distance
  filter reads) is the one spanning the fewest word positions, the earliest
  on a tie, decided from the postings during the search; FtsLib picks the
  fewest UTF-16 units. 0.1-3% of the hits show another occurrence than
  FtsLib (measured on full-library samples; a single word: the first
  occurrence instead of the shortest), and in rare lines a distance filter
  passed under the word rule only (full-DB parity 2026-11-13: large 4,
  words 3, rules 3, ketiv 1 of the queries added 1-30 lines, explained by
  `dev/ftslib-parity/explain_pos_diffs.py`: FtsLib measured the distance only on
  its fewest-UTF-16 window). Fixed 2026-11-15 in FtsLib and our
  no-positions path (any occurrence set within the distance passes), so the
  distance hits of both flavours are equal again
  (`distance_hits_equal_in_both_flavours`; full-DB parity 2026-11-16:
  identical hit sets on every set in both flavours).
  In order, the slots follow in strictly increasing positions in BOTH
  flavours (a paired reading's two readings share one position, one word
  slot, and never chain, as Otzaria's positions; FtsLib and the
  no-positions path fixed the same way 2026-11-15, test
  `distance_hits_equal_in_both_flavours` now covers in-order requests), and
  in any-order proximity one position fills one group (both readings of a
  paired reading never fill two groups, as the span query on positions).
  Otherwise an index without positions is FtsLib's rule exactly.
- **A quoted phrase across lines:** one phrase holding the whole query may
  cross into the next line here (Otzaria's literal phrase search); FtsLib
  has no cross-line matching, so it finds the in-line phrases only.
- **Quotes:** the index keeps intra-word quotes (רש"י) where FtsLib dropped
  them. Matching ignores them through the "ignore gershayim" option, which the
  C# demo turns on by default, so results match FtsLib. After the
  last letter a geresh is kept (`'`, Otzaria), a gershayim never. Walks also
  match a term by its quote-free form unless `exact_quotes` is set (Otzaria's
  `QuoteTransparent`); in FtsLib mode that is FtsLib's own behaviour, since
  its index stored only quote-free terms (parity queries רמבם, רשי, זל).
- **A word ends at a breaking tag's `<`** (ABI 93; `tokenizer.rs scan_until`): a
  word a breaking tag ends (heading, `<br>`, `<sup class="footnote-marker">`, ...)
  has its mark run up to the tag's `<`. FtsLib's scanner flushes the word at the
  `>`, so its mark takes in the tag without its `>` (`</h1`; 28 characters more
  before a footnote marker), a highlight that cuts the tag in two. The snippet's end moves with
  its last word, and because FtsLib's window is the one of fewest UTF-16 units,
  the longer word can make it pick another window. Terms, positions, hits and
  order are the same. Inline tags inside or right after a word stay inside its
  mark in both; renderers strip them, as the KitveiHakodesh page does.
- **`%word`** uses FtsLib's GrammarExpander tables (34 prefixes / 32
  suffixes). The Otzaria prefix/suffix options are separate walk options.
- **Ketiv/qere expansion** (`expandKetiv`) is replaced by the Otzaria walk
  options (`ktiv_male_haser`). As FtsLib since KitveiHakodesh `71162c83`,
  ketiv also varies a wildcard's literal core (only leading / trailing
  `*`, no `?`) and a `%` word: each variant is expanded like the typed
  pattern and ORed in its slot. The rules are a per-word option,
  `ktiv_rules`: `vav_yod` (default, Otzaria's vav / yod rules; old name `otzaria`) or `ftslib`,
  a step-for-step port of FtsLib's `KetivExpander` (`engine/src/search/term_expansion.rs`:
  preserved suffixes, edge vav / yod consonantal, single deletions, bare
  skeleton, base-3 insertion masks over the first 4 gaps, original-stem
  insertions, cap 40 distinct forms in FtsLib's order), whose forms are the
  walk's core forms. The C# demo sets `ftslib`, so with ketiv
  on its plain, wildcard and `%` words take exactly FtsLib's variants; a test
  checks the port against output generated by running FtsLib's own code.
  Parity set: `dev/ftslib-parity/queries-ketiv.txt` with `--ketiv` on both dumpers.
- **Order and distance:** results are in catalog order, as FtsLib (the
  default; Otzaria's relevance and generation orders are options). Word
  distance is checked from the line text, so an index without positions works.
- **Doc order = catalog order** (index format `tantivy11`): the index is
  created sorted by the `position` fast field (tantivy's `sort_by_field`,
  recorded in `meta.json`), so every segment is written in position order
  and the merge keeps it; the merged single segment's doc ids ARE the
  catalog order. An update (delete + add) adds a segment, sorted too: the
  search merges the segments by position as it reads them (no sort of all
  hits). `LineIndex::catalog_ordered` is true with one segment. Build cost on a
  300k-line fixture (4 threads): indexing +50-60 %, merge +40-55 %; the
  search over 300k hits 53 ms -> 23-31 ms.
- **Hosts keep seforim.db open:** the C# demo rents corpora from a
  `SeforimDbFtsCorpusPool` (one connection each, with its schema probe, zstd
  dictionary and prepared statements; one user at a time, a second one
  opened for a concurrent search; up to 4 kept
  idle). Each rent is a fresh lease: Dispose returns the connection exactly
  once (a second Dispose does nothing, a disposed lease refuses calls), and a
  lease that ends with a result sequence still open (an abandoned
  enumerator) closes its connection instead of pooling it. Tested by the
  demo's `selftest` command (double Dispose, abandoned enumerator,
  concurrent rent, reopen on file change, and an end-to-end tantivy11 build
  + search on a small seforim.db-shaped fixture; net10 and net48); the Dart demo's `SeforimDb` keeps its one connection and prepared
  statements. Both reopen when the database file changes size
  or write time, or when `PRAGMA data_version` moved (a commit through the
  WAL, e.g. a new zstd dictionary; issue #8). The Dart demo opens the new
  connection before closing the old one, closes idempotently, and reads a
  book in chunks so no cursor outlives a call. Content decoding (C#, Core,
  Dart): a frame naming a dictionary the codec lacks re-reads `zstd_dict`
  once and retries; a `KLUv` string is decoded only when it is valid base64
  with a zstd frame header, and a frame that cannot be decoded (or, in Dart,
  malformed UTF-8) raises an error naming the line id instead of returning
  raw text.

## Search flags and design appendices

Moved here from the former `USAGE-CAPABILITIES-API.md`; its rules are in [CAPABILITIES.md](CAPABILITIES.md).

### Usage

#### Search flags

The engine takes words + flags, never a syntax string. The app's UI parses whatever syntax
it shows the user (e.g. FtsLib's) into these flags (appendix H, done: ABI 48).

Per word:
- **Prefix / suffix / infix walk**: `advanced_prefixes`, `advanced_suffixes`,
  `part_of_word`: up to N Hebrew letters (and quotes) added (prefix 5, suffix 7 for a word of
  up to 3 letters, else 3 / 5; part of word 3 or 2; with `window_per_form` per core form, as Otzaria
  per root: a typo edit or ktiv form of at most 3 letters takes 3; `*_max_letters` override, per word:
  Otzaria's profile sends its 5 / 4 / 3 and 7 / 6 / 5 by the root's length), not any letters. Word start uses the FST; word end / inside uses the FM index (the FST
  cannot start from the middle of a word).
- **Optional / any single letter**: `wildcard` (a `*` / `?` pattern; flag since ABI 47).
- **Fuzzy**: `fuzzy_distance` = number of typos (searched at 3 at most; a host clamps to
  its own limit, Otzaria's profile to 2); two swapped letters = one typo. Goes
  through the FST walk (Levenshtein DFA; done, appendix A).
- **Grammatical prefixes / suffixes**: see the prefix / suffix / infix flags below.
- **Or-words**: `alternatives` (other words for the same slot, each with this word's flags).
- **Own cap**: `max_expanded_terms` per word.
- **Exclude**: a flag on the word; lines with it are dropped. The word keeps all its own
  flags. `exclude: true` on a word of `terms`.
- **Match nikud / te'amim**: off (default) = marks don't count; on = typed marks must match
  (needs a keep-marks index).
- **Ignore quotes** (geresh / gershayim).
- **Ktiv rules**: Otzaria or FtsLib table.
- Each word can have its own options; whole-search options apply to words that set none.

Word distance, one of:
- **Slop** (one distance for all pairs): `max_word_distance`; 0 = adjacent. Exact phrase =
  slop 0 + `require_ordered`.
- **Distance per pair**: `proximity` (a gap per pair, in order or any order). Appendix B.

Per search:
- **In order**: `require_ordered`, with or without a distance.

#### UI syntax (parsed by the app into flags)

The engine never sees these. Example: FtsLib-style syntax.

| Typed | Sets |
|---|---|
| `word*` (Otzaria-style) | advanced_suffixes |
| `*word` (Otzaria-style) | advanced_prefixes |
| `*word*` | part_of_word |
| `wo?rd` | `wildcard` pattern |
| `word~1` / `word~2` | fuzzy_distance 1 / 2 |
| `%word` / `word%` | grammatical prefixes / suffixes |
| `a \| b` | alternatives |
| `-word` | exclude flag on the word |
| `"a b c"` | slop 0 + require_ordered |
| `a >1 b >2 c` | proximity gaps per pair |
| `/.../` | user regex on the word |

#### Regex

User regex = a flag on the word (`regex`, the pattern) or the search's `line_regex`; the app decides which. Two uses:
- **By word** (`/abc.*/`): FST walk with the regex automaton, plus our walk-time cap and
  matched-words sink. Several words = each its own walk; distance between them = the
  distance flag: several words are AND-ed in any order, and distance and order come only from
  `max_word_distance` / `require_ordered` / `proximity` (appendix E, done in ABI 46).
- **On the line** (crosses spaces, `^` / `$`, `\b`): the index finds likely lines from the
  pattern's fixed words, the regex checks each line's text (the host feeds the texts). In
  the book view and, since ABI 71, over the library (appendix D).
- **Known deficiency (kept by choice): no lookup of words by length.** The term dictionary is
  sorted by text, so a pattern that only asks for a length (`/[א-ת]{15,}/`: every Hebrew word of 15
  letters or more) keeps every shorter prefix alive and walks the whole dictionary once (issue #55
  item 6; ~2.5 s on the full library before the change below). A capped walk whose matches stay
  under the cap now reads them in one depth-first pass (tantivy `AutomatonWeight::all_under_cap`)
  instead of the shortest-first walk, which held every level's frontier. Nothing more was built
  (no in-memory length list, no index change) because we know of no real-life use for searching by
  word length. If it is ever needed it must be fixed with a by-length term list, which is an index
  format change.
- **The clause caps never leave every line a candidate.** On the line, a fixed word or position
  atom naming more than 50,000 terms / 3,000,000 postings is skipped only while another condition
  narrows; when none is left, the dropped condition with the fewest postings (else one atom per
  chain) is read after all, walked up to the library's line count in postings (issue #55 item 6,
  `LineIndex::capped_fallback`).

#### Wildcard limits (FtsLib)

Done (appendix F): no FtsLib limit; any letter count, `*` unbounded, any number of `?`. The walk
cap is the only limit; only a pattern with no required letter is rejected.

#### Walk cap

- FST and FM walks stop at 2000 words; the app can change it (0 = no cap).
- Capped inside the walk, by relevance: the words closest to the typed word are kept, per
  walk kind (appendix G, done).
- The typed word itself is always kept.
- One cap for the whole index: results don't depend on how the index is split.

#### Prefix / suffix / infix flags

Per word, each on its own, any mix:
- Grammatical prefix: Hebrew `grammar_prefixes`, Aramaic `aramaic_prefixes`.
- Grammatical suffix: Hebrew `grammar_suffixes`, Aramaic `aramaic_suffixes`.
- Prefix letters: `advanced_prefixes`; suffix letters: `advanced_suffixes` (up to N Hebrew
  letters and quotes, see above; not any letters). This Otzaria-style edge-star mapping is a
  different capability from an FtsLib `*` `wildcard` (any characters, unlimited since
  appendix F, only the walk cap): two capabilities, each app picks which its `*` means.
- Infix / part of word: `part_of_word`.

#### Expanders

- **Divine names**: always on; one spelling also finds the others. Audit vs KitveiHakodesh
  (appendix C).
- **Ktiv expander**: male / haser spellings, built into the FST / FM walk, no extra pass.
- **Dictionary expander**: the app's dictionary gives other words, searched as or-words with
  all the typed word's flags (inflections, synonyms, Aramaic translation, acronyms).
  Dictionaries live in the app; the engine only gets the words.
- Open decision: expand before the walk (today; cost stays small) or after (looks up every
  found word, blows up). Recommendation: before; if wanted, expand only the top few (e.g. 20).

#### Search scopes and filters

Only in chosen books; word distance; in order; Otzaria proximity; cross-line; same section
(and "not in the same section").

#### Results

- Hits = line ids, in library order, in batches; resume from the last batch.
- The words each search word matched come back with the hits, no extra query.
- Exact total + count per book; a flag when the cap cut results.
- Cancellable.
- Order: library (default), Otzaria relevance, generation; optional score per hit.
- Snippet length: `context_words` (default 8).
- Snippets: the app gives line texts; the engine returns where to cut and what to highlight
  (offsets, no HTML). A short line: the app adds 2 lines before and after.
- Find all matches / find in an open book.
- Hit positions (index with positions, ABI 54, `se_search_hit_positions`, C# `SearchSession.HitPositions`): for chosen
  hits of a session, the 0-based word positions of the matched words in each hit's best window, from the postings, no
  text. The host marks those words in its own copy of the line (e.g. boxes them on a PDF page). Not in Dart yet.
- Marked terms (index with positions, ABI 91, `se_search_window_terms`, C# `SearchSession.WindowTerms`, Dart
  `SearchSession.windowTerms`): for chosen hits, the term ids of each hit's snippet marks in document order, from the
  postings, no text (a relevance key from which words matched and their order).

#### Index

- Built on the user's machine; the app feeds it the lines.
- With or without positions; keep-marks flavour optional.
- Only what search needs, no text (text stays in seforim.db).
- Update one book without a rebuild.
- User index: the user's own documents outside the library.
- Streamed document put (the apps' code since ABI 69; C# `UserSpaceIndex.BeginDocument` /
  `AddDocumentLines` / `EndDocument`; no Dart counterpart today): a
  document's lines fed in batches, same result as one put; one open document per writer.

#### Semantic

SeforimSemanticSearch (submodule `engine/SeforimSemanticSearch`), compiled into the engine's native library
(`se_sss_*` in `engine/src/ffi.rs`, C# `Semantic/`, Dart `semantic_search.dart`).

### API

- **C ABI**: `seforim_search_native` dll / so / dylib, JSON (or MessagePack). Every binding
  checks the ABI version.
- **Dart package**: everything in the C ABI.
- **C# package** (net10 + net48): only what KitveiHakodesh uses; FtsLib's shape; reads
  seforim.db through the app's own SQLite.
- **Web**: through a server.

### Host usage (not engine)

Reading seforim.db (texts, TOC, neighbour lines, line index); dictionaries and their UI;
grouping, sorting by word distance for display, highlighting; downloads, settings, UI trees.

### Notes

- One walk, two outputs: a bitset of lines with any matched word (the hits) + the list of
  matched words (`MatchedTermsSink`). The word list says which postings to read for positions
  and what to highlight. Two paths today:
  1. Stream (`search::searcher::streamed_hits` -> `search::snippets::from_positions` occurrences): reads positions only for candidate
     lines, per listed word, per chunk.
  2. SpanQuery: each slot opens every listed word's postings and merges them line by line
     (cost grows with the word count). Used for per-pair distance (proximity, gaps;
     positions index only), phrase alternatives and negatives with a distance.
  To check: whether SpanQuery should use the stream's way (measure first).

### Appendix A: fuzzy through the FST (done 2026-12-07)

- Fuzzy `~` uses the FST walk (tantivy Levenshtein DFA) only; the FM sidecar serves
  `*suffix` / `*infix*`, open letters and substrings.
- Cost: typespeed run 46339044079 (distance 2, medium word): FM 43 ms, walk 77 ms. Measured
  again side by side in typespeed run 51282670253 (same runner, engine first page warm, walk vs
  FM; expansion apart): distance 1 the same within 1-3 ms (common 8 vs 11 ms); distance 2
  common 48 vs 147 ms (expansion 29 vs 108 ms, 12,861 terms), medium 25 vs 35, rare 17 vs 23,
  long common 22 vs 25, long rare 20 vs 18 ms. The walk was as fast or faster, so the FM fuzzy
  expansion (`expand_fuzzy`, `SearchPaths::fuzzy_through_fm`, `SEFORIM_FUZZY_PATH`) was removed.

### Appendix B: word distance syntax

- Change: the user types the distance per pair: `a >N b` (b within N words of a; 0 =
  adjacent). `a >1 b >5 c`; no `>N` = no limit; each word keeps its own syntax.
- Today: the engine has it (`search/options.rs` `ProximitySpec`, gaps per pair, `any_order`); the
  parser has no `>` operator (it is a separator).
- How (with appendix H: in the app's parser): `>N` between two words -> gap N; pairs without
  it no limit; syntax wins over flags; errors for `>N` at start / end, `>` without a number,
  `>N >M`; a negative word takes no gap. Tests: `a >1 b`, `a >1 b >5 c`, `a b >2 c`, `>3 a`,
  `a >x b`, mixed with `*` / `~`.
- Decided (2026-12-07, appendix H step 1): flag `gap_to_next` = up to N words BETWEEN this
  word and the next, in typed order (0 = adjacent). When any word sets it, all words keep
  their typed order; a pair without it has no word limit (`ProximitySpec::NO_LIMIT` =
  u32::MAX in the ordered gaps). Any order (`a <>2 b`) stays open.

### Appendix C: divine names audit (done 2026-12-07)

- Result: `engine/src/search/term_expansion.rs` equals KitveiHakodesh's FtsLib `Search/DivineNames.cs`
  byte for byte (compared by escapes): prefixes (7, up to 2), the tetragrammaton forms (4),
  the Elohim rule and its 10 suffixes, the 3 excluded (prefix, form) pairs. Nothing missing,
  extra or in another class; issue #39's approved / excluded / not-built classes hold in both.
- One behaviour difference (ours broader): a vocalized word also gets its alternatives with
  its marks carried over; FtsLib compares the plain string. KitveiHakodesh has no other
  search-side mapping (the Vue read-aloud names and Core's patch tables are not search).

### Appendix D: line regex, book view and library

**Library search again (ABI 71, gap 3).** `line_regex` searches the library: candidates
from the pattern's fixed words, decided by the host's texts (`count_needs_text`), streamed,
cancellable, no unverified candidate counted (see "User regex queries"). History:
**Done (2026-12-07, ABI 45).** Library search rejects the line kind (`Error::Unsupported`,
`engine/src/search/searcher.rs`); the candidate / full-scan feed is gone (`line_search.rs`,
`se_search_line_status` / `_match_batch` / `_scan_batch`, `se_search_copy_line_hits`, Dart
`lineRegex` / `lineMatchBatch` / `lineScanBatch` / `lineHits`). Book view keeps it
(Dart `prepareUserRegexMatcher` in `otzaria/lib`, over the generic `se_line_regex_*`, ABI 67); `se_user_regex_kind` said `"line"` (removed
in ABI 48: the app decides the kind). Otzaria's library path was wrong (totals counted unverified candidates, the full
scan returned 0); KitveiHakodesh and C# never used it. README "User regex" says where.


### Appendix E: multi-word regex

**Done (2026-12-07, ABI 46).** A user regex of several words (`/abc de.*/`) is no longer
Otzaria's Sequence: each word is its own regex word walk (walk-time cap, matched-words sink,
shortest first), AND-ed like plain words, in any order; distance and order come only from
`max_word_distance` / `require_ordered` / `proximity` (`engine/src/search/options.rs`).
`se_user_regex_kind` returned `"words"` (was `"sequence"`; removed in ABI 48). README names the difference from
Otzaria; the book-view `UserRegexMatcher` and `user_regex_plan` keep Otzaria's kinds. Tests:
`user_regex_queries_walk_the_dictionary` (both flavours), Dart user regex test.

### Appendix F: drop the wildcard limits

**Done (2026-12-07).** `search/_wildcard.rs` has no anchor / `?` / `*` limit (`?` is an optional token
in the automaton, no variant expansion); `WildcardRejected::NoLetters` only for a pattern with
no required letter; FM serves a one-letter core and equals the walk (`fm_sidecar_equals_the_walk`
covers one-letter cores at the cap's cut); README "Differences from FtsLib" names the break.

- Drop: at least 2 letters; `*` limits 3 / 4 / 7; at most 4 `?`. The walk cap is the only
  limit.
- Today: `engine/src/search/_wildcard.rs` (`MIN_ANCHOR_LENGTH`, the `*` budget,
  `WildcardRejected`); check `engine/src/index/fm_index.rs` (`expansion`) for the same limits.
- How: remove them; verify FM == walk without the budget; update the tests that assert the
  limits; FtsLib parity breaks on purpose (README "differences", compare allows it); measure
  one-letter `a*` / `*a*` with the cap (must stay under a second).

### Appendix G: the cap keeps the most relevant (DONE 2026-12-07)

- Done: tantivy's existing rank hook (`set_expansion_rank`, full walk only on overflow) carries
  a ktiv rank (the engine's Hebrew text layer `search::term_expansion::options_automaton` `ktiv_rank`: tier = fewest ktiv changes); fuzzy already
  ranked by distance; wildcard / affix / regex = shortest then doc count; FM `expand_cores` takes
  the walk's rank. Tests: `dev/engine-tests/units/search/term_expansion/options_automaton/expansion_cap.rs`. No tantivy change.

- Change: per walk kind, the most relevant words survive the cap, proven by tests. Today one
  order for all (shortest first, then doc count).
- Relevance per kind:
  - wildcard (`*`, `?`): fewest extra letters, then doc count;
  - fuzzy: fewest edits, then fewest extra letters, then doc count;
  - ktiv: the typed spelling, then fewest ktiv changes, then doc count;
  - grammatical prefixes / suffixes: the bare word, then fewest added letters, then doc count;
  - nikud / quotes ignored: the typed form, then the kind's own order;
  - regex by word: shortest first, then doc count;
  - dictionary expander: each alternative its own walk and cap, the typed word's first.
- Code: tantivy shortest-first capped walk, `engine/src/search/term_expansion.rs` (`options_automaton`),
  `engine/src/index/fm_index.rs` (`expansion`) (same cut order); candidates from all segments merged
  before the cut.
- How: a rank key per kind; fuzzy walks distance 0, then 1, then 2; FM uses the same key;
  tests per kind on a tiny index with a small cap (e.g. 5), asserting kept and cut words;
  FM vs walk at the cut; walk time stays under a second.

### Appendix H: flags, not syntax

- Change: the engine takes flags per word; it does not parse query syntax. The app's UI
  parses `*`, `?`, `~1`, `%`, `>N`, `-`, `|`, `/regex/` into flags. One thing, one way (today
  `*word` and `advanced_prefixes` are two ways with different limits).
- Was: the engine parsed syntax (`engine/src/query_parser.rs`, `search/_regex.rs`);
  flags in `engine/src/search/options.rs`. KitveiHakodesh sent an FtsLib-syntax string.
- How: list every syntax item and its flag; add missing flags to `WordOptions` (wildcard
  pattern, optional letter, fuzzy distance, gap to next word, exclude); the query = a list
  of words + flags; remove the syntax parser from the engine API, no parser helper in the
  library; each app's UI parses its own syntax; C ABI / Dart / C# JSON shape changes -> ABI
  bump; README: API = flags only.
- Decided (user, 2026-12-05): the library exposes flags only; parsing is fully the app's.
- Progress: step 1 of 5 done (2026-12-07, ABI 47, additive): `SearchOptions.terms`
  (`WordSpec` = text + flags: `wildcard`, `ftslib_grammar`, `regex`, `exclude`, `phrase`,
  `gap_to_next`, alternatives / forms as words) and `line_regex`, beside the transitional
  `query`; one lowering for both; test-only crate `dev/ftslib-query-syntax` (`terms(q)`,
  still on the engine's tokenizer); a test then checked every parity query lowers alike (gone with the
  transitional `query`; the flags' own semantics: `dev/engine-tests/terms_flags.rs`). Decided (2026-12-07): a host with FtsLib syntax keeps `*word` / `word*` / `*word*`
  as FtsLib wildcards (`terms(q)`, KitveiHakodesh parity); `terms_with_flags` is the
  Otzaria-style mapping to `advanced_prefixes` / `advanced_suffixes` / `part_of_word`. Step 3 done (2026-12-07, no ABI change): the C# / Dart packages take typed `terms` (`WordSpec`); the C# demo parses FtsLib syntax (`Host/FtsQuerySyntax.cs`, selftest: every parity query gives the same hits and matched terms as the query string), the Dart demo builds Otzaria-style terms (`otzaria_query.dart`). The string constructors stay until step 5. Step 2 done (2026-12-07, tests only, no behaviour change): the Rust tests (seforim-engine unit + integration, engine-ffi) search on `terms` from `ftslib-query-syntax` (`opts(q)` / `opts_plain(q)` = the `query` path without `user_regex`, `negative(q)`, `opts_neg(q, neg)`, `set_word` = a per-word override kept on top of the syntax flags; the engine's unit tests reach it through `src/test_syntax.rs`, words crossing as JSON); per-word `words` / `exclude.query` overrides became flags on the `WordSpec`; FFI test JSON sends `terms`. Step 5 done (2026-12-07, breaking, ABI 48): the library exposes words + flags only. Removed: `SearchOptions.query`, `user_regex`, the `words` index map, `ExcludeOptions.query` / `words`, `PhraseOptions.query` (now `terms`, words), string alternatives / forms in syntax (a string = a plain word), the query-path lowering, `se_user_regex_kind` (the app decides a regex's kind), C# `SearchOptions(string)` / `ExcludeOptions(string)` / `Query`, Dart `SearchOptions(query)` / `userRegex` / `words` / `userRegexKind`. FtsLib's operator parsing (`tokenize_query`, `quoted_phrases`, the fuzzy clamp) moved into `dev/ftslib-query-syntax`; the library keeps text normalisation (`engine/src/search/term_expansion.rs` `word_terms`), the paired-reading reduction and regex pattern compilation. The hybrid session's lexical side builds words (`semantic.rs`). `tests/terms_equivalence.rs` became `tests/terms_flags.rs` (flag semantics only). Appendix H is done.

## Open
- Quoted phrases: a whole-query phrase may cross a line in our engine but
  not in FtsLib (no cross-line there), and the C# demo locates the
  line alone, so it keeps FtsLib's per-line hits. The negative query reads
  quotes as plain words. Parity sets hold no quoted query yet.
- Otzaria gaps found by the Dart demo (see `otzaria/README.md`):
  - ראשי תיבות and תרגום ארמי are done host-side in the Dart demo
    (Otzaria's dictionary assets → phrase / word alternatives).
  - Grouping (sameSection cards) is done host-side in the Dart demo, with
    sections read from SQLite (`line_toc`) by the hits' line ids
    (identicalText merging keyed on the old semantic code's `line_hash`
    and left with it). The sameSection scope and its exclusion are the
    engine's (Otzaria's heading sections: keys from the host rule, stored in the index).
  - Category (facet) counts, Otzaria's search navigation tree, a one-snapshot
    result page (counts + category counts + one page grouped by book then
    section) and the count status label (exact / partial / truncated) are
    host-side in the Dart package (`otzaria/lib/facets.dart`, issue #11): the engine's
    per-book counts summed up seforim.db's category tree; no engine change.
- Full-DB numbers on this page predate index format `tantivy23` (today's; the changes since
  `tantivy16` include unterminated `<`, cross-line content edges, fuzzy swap = one edit, doc
  order = catalog order, transparent vocalized `<sup>`, base text = `isBaseBook` flag only
  (issue #6), footnotes as notes books with 64-bit ids (issue #13)): the unit tests pass; the
  rebuilds, parity sets, Otzaria hit-count comparison and first-page profile run in
  `full-library-correctness.yml` (before every release, see "Releasing"); their results are
  not copied here yet.
- First-page latency (profiled, see BENCHMARK-RESULTS.md "First-page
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

## C ABI version history

`SE_ABI_VERSION` (`engine/src/ffi.rs`): what each version changed, newest first (moved here from the
constant's comment). Add the new version's line here with every bump.

- 98: combined search result field `semantic_skipped` (with `semantic_available` false: the semantic side was not asked, so nothing is wrong with it; C# `SemanticSkipped`, Dart `semanticSkipped`); the semantic lines carry the library index's section and `columns.line_hash`, as the full-text ones; SeforimSemanticSearch b4a4aea
- 97: a saved matcher: se_search_save_matcher (a finished search's matcher as bytes, with a format version of their own) and se_highlighter_open / _highlight / _take_new_terms / _close (the texts located with no index; C# `SearchSession.SaveMatcher` + `Highlighter`, Dart `SearchSession.saveMatcher` + `Highlighter`); error kind 8 (saved matcher unreadable); se_search_window_words (each hit's window and its words from one read of its positions; C# `GetWindowWords`, Dart `windowWords`); a packed snippet's header has an eighth value, window_term_count, and those term ids after the marks (C# `Snippet.WindowTerms`, Dart `Snippet.windowTerms`); among equally tight windows (in words) the one with the typed words in query order, then of typed words only, then the earliest; se_writer_merge_and_close and se_index_build_fm_sidecar take a cancel token as their last argument (null = none); se_sss_window_passages (the passage of a semantic hit's window: the notes placed and the line cut by the set's own recipe, points kept; C# `WindowPassages`, Dart `windowPassages`)
- 96: se_writer_refresh removed (search before the commit; a host commits early instead) and the rules' `refresh` key with it (an unknown key now); C# `SeforimIndexWriter.Refresh` / `IndexRules.Refresh` and Dart `IndexWriter.refresh` / `IndexRules.refresh` / the async writer's `refresh` removed
- 95: combined search `relocate_lines` + `need_books` + se_hybrid_session_add_book_rows (an option, off by default: the set's lines moved to the host library's current lines before fusion, for a library at another version than its set; C# `HybridSearchRequest.RelocateLines` + `HybridSession` `bookRows`, Dart `relocateLines` + `bookRows`); se_sss_relocate (a set's lines of one book in the current library, for results outside fusion; C# `SemanticEngine.Relocate`, Dart `SemanticEngine.relocate`); `foundational_books` also reach the semantic side (its lines of those books get the bonus) and `plain_fusion`'s foundational-books query takes 7.6.2's share 0.5 (runs only with `foundational_books`); SeforimSemanticSearch nprobe 256
- 94: open flag SE_OPEN_WARM (with SE_OPEN_NO_MERGE the reader still runs its page warmer); se_last_error_kind (the kind of the thread's last error, read from the engine's error itself: 0 none, 1 other, 2 cancelled, 3 busy, 4 needs rebuild, 5 stale resume, 6 passing I/O failure, 7 damaged files; C# `SeforimEngineException.Kind` / `EngineErrorKind`, Dart `SeforimEngineException.errorKind` / `EngineErrorKind`; the hosts' `isEngineBusy`, `isIndexNeedsRebuild`, `NeedsRebuild`, `IsBusy`, `IsStaleResume` read it instead of the message's prefix, which stays)
- 93: search option `line_ranges` (`[[book_id, first_line, last_line], ...]`: an in-book search, resolved by the index and its peers into position ranges before the search, so `max_hits` and paging count only lines in range; C# `LineRanges`, Dart `lineRanges`); an index with positions whose segment lacks its positions file fails to open with `index needs rebuild: ` (`NEEDS_REBUILD_PREFIX`); a word a breaking tag ends (`</h1>`, `<br>`, `<sup>`...) ends at the tag's `<`, not its `>` (highlights take no part of the tag; terms and positions unchanged)
- 92: combined search `foundational_books` (the host's foundational books: their full-text lines get the ranking's foundational bonus; C# `HybridSearchRequest.FoundationalBooks`, Dart `HybridSearchRequest.foundationalBooks`)
- 91: se_search_window_terms (per chosen hit, the term ids of its snippet marks in document order, from the index positions with no text: a host's relevance key from which words matched and their order; C# `SearchSession.WindowTerms`, Dart `SearchSession.windowTerms`)
- 90: search options: the negative words no longer take the positive query's distance / order (no rule of their own = anywhere in the line; `proximity_base` removed); `otzaria_affix_windows` removed; `window_per_form` (the part-of-word window per core form, default off), `ktiv_max_variants` (default 32, no halving under grammatical options), `typo_list_max` (the sampled typo list's length, default 128, no halving in a phrase) and `max_hits` (the most hits kept in delivery order, then `truncated`; default none) added, per word for the first two limits; a line regex no longer stops at 100,000 matching lines by itself (a host sends `max_hits`); `typo_mode` default `edit_roots` (the single edits as core forms, no sampled list), `sampled_list` (old name `otzaria`) keeps Otzaria 7.0.1's; `ktiv_rules` `vav_yod` (old name `otzaria`); `otzaria_relevance` -> `bm25_relevance`, combined search `otzaria_ranking` -> `plain_fusion` (the old names still read); a word's `fuzzy_distance` above 2 accepted (searched at 3 at most); a user regex's pattern limit 10,000 chars instead of 300 (se_regex_plan too: a host's own limit is its check)
- 89: se_index_close_wait / se_shared_index_close_wait (close and join the index's FM sidecar repair, background merge, page warmer and search stream producers; the shared one waits only as the last holder)
- 88: combined search: a full-text-only search (`mode: lexical`) in books order with no grouping is the regular search in that order (no fusion, no 10,000-line cap: offsets and `has_more` past it, hits with no scores); a `host_texts` session asks for texts only when the resolved ranking has a phrase / rare-word bonus or identical-text grouping keys by text; `otzaria_relevance` scores only an unexpanded word by BM25 alone (an expanded one in the tiers), `typed_phrase` applies in an adjacent phrase with an expanded word
- 87: combined search request `otzaria_ranking` (Otzaria 7.6.2's default ranking: rank fusion k 60, no text bonuses, and its lexical order: each word once per line, adjacent words as its exact phrase)
- 86: se_search_count (a search's totals without its hits, Otzaria's count / countByBook), se_index_first_values (a u64 column's first value per line id); search options `divine_name_spellings` (false: a divine name's other spellings not searched), `alternatives_as_phrases` (a word's alternative of several words is an adjacent ordered phrase in its place), `cap_in_scope` (the expansion cap counts only terms in the book / range filter), exclude `same_section_adjacent` (a negative phrase drops only a section holding it adjacent), relevance_params `typed_phrase` (bonus for the typed words adjacent)
- 85: lines built of parts, opt-in per schema: the text field's tokenizer `hebrew_parts` / `hebrew_marked_parts` reads a text whose parts are joined by U+001F (each part's words 1024 positions after the previous part's, the cross-line edges the first part's, a line regex's candidates from its fixed words), index info `text_parts`
- 84: se_build_info (version, ABI, git commit, target, profile and features of the library, JSON)
- 83: open flag SE_OPEN_NO_MERGE (se_index_open_ex / se_shared_index_open_ex: no background merge restart, writers without automatic merges, no page warmer), se_writer_close_wait (close and wait for running merges), se_index_format (the engine's index format number), se_set_search_threads (search thread limit), a caught panic's error names its reason and location
- 82: 82: combined search request `host_texts` (the host gives the full-text pool lines' texts: a session page answers `need_texts`, the host calls se_hybrid_session_add_texts and asks again; the texts feed the phrase / rare-word bonuses and, without a vector set, the identical-text key), a full-text line's identical-text key is the semantic side's (its first window's key) when a vector set is open, se_hybrid_search refuses `host_texts`
- 81: se_zstd_decoder_open / _add_dict / _free and se_zstd_decode (zstd frames decoded with a database's dictionaries, seforim.db `zstd_dict`: the engine's own zstd, no system libzstd)
- 80: se_search_count_batch_passing (se_search_count_batch plus which texts passed and were counted: the host locates only those)
- 79: combined search: the full-text side is the regular search held open (best BM25 score first, sorted as read): a session reads on in it for a wider window instead of searching again; it holds at most 10,001 full-text lines; `fulltext_total` is every full-text line when the new `fulltext_total_exact` (plain words: always), else the lines read so far (a phrase or distance whose list was cut)
- 78: combined search: grouped lines (`merged`) carry `semantic_score` / `window` when the semantic side found them, a promoted lead its own scores and source (`both` when both sides found it), a semantic-only search the semantic side can serve no line of (`sources: user`, ranges covering no library book) returns no hits with `fallback_reason` (no longer the full-text hits)
- 77: se_find_in_texts: each text its own document (`break_at` gone, cross-line / same-section matching, books, catalog places, resume, sources and order do not apply; matches in the given order); se_search_count_batch / _pairs on a line regex keep at most 100,000 matching lines (Otzaria's MAX_LINE_HITS): the count that meets one more drops it and the hits after it (se_search_hit_count shrinks), ends the stream and sets info `truncated`; a line regex's stream waits for the host (bounded) and a cancelled one ends without delivering a batch (pull reads the cancel)
- 76: combined search: the filters hold for grouped lines too (a lead out of them gives its place to its first grouped line in them), `position_ranges` narrow the semantic side to the books they cover, a session page served from the lines held never fails as stale (only one that needs a wider window)
- 75: combined search result field `order_truncated` renamed `truncated` (any list cut at 10,000 lines; `has_more` false at the cap), the semantic side's lines pass the full-text side's `position_ranges` / `skip_positions` (none for `sources: user`), a session page after the index or the vector set changed fails (stale session), session pages under grouping never repeat a line
- 74: combined search paging session (se_hybrid_session_new / _page / _set_votes / _free: the pages continue the lines shown, Otzaria's pagination session), result field `has_more`
- 73: semantic updates through the host (update options `host_http` with se_sss_http_next / _head / _body / _end, `local_source`, `check_only` with the outcome's `plan`: releases, bytes, model_bytes, model_label; `mirror_dir`: an Otzaria update mirror folder the user has), se_sss_vectors_format (keyed / oxv / unknown), vectors_info `format` (an oxv set reads as format oxv, not as damage), se_sss_model_check (a query model and ONNX Runtime checked with no set)
- 72: se_hybrid_search (one call: the full-text search on an index and the semantic search on an se_sss engine, ranked as one list by SeforimSemanticSearch's coordinator; votes, grouping, books order, paging)
- 71: library search runs a line regex (search option `line_regex`, Otzaria's line kind: candidates from the pattern's fixed words, decided by the host's texts through se_search_locate_batch / se_search_count_batch, count_needs_text true); se_find_in_texts (the library search's words + flags on texts with no index, all matches marked)
- 70: one index directory, several processes (index/locks.rs): se_index_open_ex / se_shared_index_open_ex / se_docs_open_ex (flag SE_OPEN_READ_ONLY), se_index_changed / _reload_if_changed, se_docs_changed / _reload_if_changed, se_update_lock_take / _free, se_update_owner; writers, the background merge and the FM sidecar repair take the directory's update lock (busy across processes: an error starting with `busy: `), a create over an index open elsewhere replaces it in place when the schema is the same (busy otherwise)
- 69: the user documents layer leaves the engine (app usage): se_user_id_base, se_user_index_create / _open / _handle / _close, se_index_attach_user / _users, se_writer_put_document, se_writer_doc_begin / _lines / _end, se_writer_delete_documents, se_index_documents, se_index_line_sources, se_index_line_texts, index info `user_index` and search option `path_prefixes` removed, ids from 2^62 no longer refused; generic se_shared_index_create / _open / _handle / _close, se_index_attach_peers, se_index_set_rules, se_writer_add_lines_values (values of the schema's own columns), se_index_stored_texts
- 68: Otzaria's text helpers leave the engine (they are Dart in otzaria/lib): se_text_helper, se_matcher_open / _find / _free and se_book_content_fingerprint removed, feature `otzaria` gone; se_regex_plan (a user regex query's kind and folded patterns), se_term_regex_open / _is_match / _free (a whole-term matcher of one word pattern) and se_line_regex_open / _find / _free (the line matcher of a pattern that spans spaces, UTF-16 ranges) added
- 67: the old semantic C ABI removed (its code lives on branch old-semantic): se_vectors_*, se_semantic_search / _nearest / _moved_query / _artifact_check, se_hybrid_*, se_knn_*, se_query_*, se_oxv_*, se_passage_*, se_live_keys_*, se_writer_book_chunk_keys, se_index_line_hashes; writers no longer write the chunk-recipe columns
- 66: SeforimSemanticSearch C ABI (se_sss_*, src/sss.rs): open / close, vectors_info, coverage, covered_books (+ stamp), window_span, library_version, info, model_info, reload, search, similar, nearest, embed, query_tokens, highlights, highlights_now, compact, verify, retire_previous, update_start / _progress / _cancel / _wait / _free, cancel tokens, se_sss_last_error (kind JSON)
- 65: se_vectors_verify (Otzaria verifySemanticVectors, the sidecar scrub: a failing segment condemned by its verdict file `segments/<id>.corrupt`; opens, dir info and installs pass a condemned generation over; installs and compactions settle verdicts; a compaction condemns a damaged source)
- 64: autocomplete session (se_completion_open / _set_text / _add_texts / _next / _close)
- 63: hybrid page / window meta `group_count` (Otzaria 7.6.1: under grouping the groups, `total_count` their lines) and `timings` (Otzaria SemanticTimings: expansions, lexical_ms, semantic_ms, embed_ms, scan_ms, resolve_ms, fuse_ms, hydrate_ms, page_ms, total_ms; absent in the fallback without a vector set)
- 62: Otzaria 7.6.1 hybrid `grouping` (same_section / identical_text; hit `merged_count`, `merged`), `order` (relevance / catalogue / generation with `book_ranks`), `metadata_bonus` per book (since removed), se_hybrid_set_lexical_count (a later page turns the lexical count on)
- 61: Otzaria semanticCoveredBooks (se_vectors_covered_books, se_vectors_coverage_add_named_book_rows, coverage book JSON `name`; coverage counts live vectors only, alias rows through a live vector), retirePreviousSemanticGeneration / retirePreviousOpenedSemanticGeneration (se_vectors_retire_previous), se_vectors_compact refuses a policy out of range (`invalid`, policy.<option>)
- 60: se_semantic_nearest (Otzaria semanticNearest: points, top_k, books, exclude, min_score, best / per-point pools, max_candidates, rescore), se_hybrid_set_vector (Otzaria votes on a session: unshown results ranked again), se_semantic_moved_query (Otzaria's Rocchio vote vector), hybrid option `lexical_count` and meta `lexical_count_skipped`
- 59: se_semantic_artifact_check (Otzaria openSemanticArtifact identity check: model.json vs the set identity, the graph package checksum among query_packages, tokenizer checksum, dims)
- 58: se_query_embed_batch (texts as a query or a stored passage, Otzaria semanticEmbed(texts, asPassage)), se_query_tokens_batch, se_query_token_counts (Otzaria semanticQueryTokens); Otzaria embedding_text_version 4
- 57: semantic query model (se_query_runtime_init, se_query_model_open / _close / _dims, se_query_embed, se_query_tokens: Otzaria model.json and Pardes pardes-model.json)
- 56: se_docs_writer_add_batch (a compact binary batch of documents: strings once, field names once, varint numbers; indexed exactly as se_docs_writer_add)
- 55: streamed user document put (se_writer_doc_begin / se_writer_doc_lines / se_writer_doc_end: a document's lines fed in batches, one open document per writer, a commit while one is open fails)
- 54: se_search_hit_positions (lazy matched-token positions of chosen hits, from the index positions)
- 53: Lucene byte-vector index searched as Lucene 10.5 does (se_knn_open / _close / _info / _search / _prefetch; Pardes's pardes.vec.lucene)
- 52: se_docs_search takes a cancel token (null = none); documents query `fuzzy` takes optional `max_expansions` (one cap over the whole index) and `expansion_rank` (`edits` | `relative_similarity`: Lucene's order, terms of similarity <= 0 dropped)
- 51: documents search request `presence` (terms whose presence is read per match as a bit set), se_docs_matches_presence_words / se_docs_matches_presence; request `flags` (sub-queries whose match is read per match as a bit set), se_docs_matches_flag_words / se_docs_matches_flags
- 50: search option `relevance_params` (the relevance order's scoring parameters `tier_boosts`, `fuzzy_exact`, `fuzzy_exact_bm25`, `fuzzy_lexical`, `fuzzy_edit`, `fuzzy_phrase`, each optional; unset = the previous ranking)
- 49: se_writer_put_document lines take `scope_key` (the index within the document of the line opening the line's scope, the host's value; absent = the line's own scope) instead of `section_id`, unknown line fields are refused; the engine no longer applies the heading rule to user documents (hosts apply ScopeKeys)
- 48: the library takes words + flags only (appendix H step 5): search options `query`, `user_regex`, `words` and `exclude.query` / `exclude.words` removed, phrase alternatives take `terms` (words) instead of `query`, a string alternative / form is a plain word (no syntax read), a request is the SearchOptions form when it has `terms`; se_user_regex_kind removed (the app decides a regex's kind)
- 47: search option `terms` (appendix H: the words with their flags, no query syntax; beside the transitional `query`, never both) with word flags `wildcard`, `ftslib_grammar`, `regex`, `exclude`, `phrase`, `gap_to_next`, alternatives / forms as a string or a word object, and `line_regex`; a request with `terms` is the SearchOptions form
- 46: a user regex of several words is AND-ed word walks (distance / order only from the distance options, no longer Otzaria's adjacent ordered Sequence): se_user_regex_kind returns "words" instead of "sequence"
- 45: the line kind of user regex is rejected in library search (an unsupported error; it runs in one book's text): se_search_line_status, se_search_line_match_batch, se_search_line_scan_batch and se_search_copy_line_hits removed (se_user_regex_kind still returns "line")
- 44: a line's scope key is the host's value: se_writer_add_line parameter `section_of` -> `scope_key`, SE_LINE_HAS_SECTION_OF -> SE_LINE_HAS_SCOPE_KEY (2, the value itself, no longer an anchor line), SeLineRecord.section_of -> scope_key (layout unchanged); the engine no longer computes sections (no heading rule: without the flag a line is its own scope); se_index_scope_of / se_index_scope_before (as searches see the index) and se_writer_scope_of / se_writer_scope_before (the last commit only) read stored scope values back
- 43: the line index runs on a host-declared schema: se_index_create / se_user_index_create options are `{"schema": <schema spec>}` (required; `positions` / `keep_marks` keys removed, read from the text field), roles `marked`, `first_word`, `last_word` in the schema spec, an index without a stored schema spec does not open (rebuild)
- 42: the generic documents index over a host-declared schema (se_docs_create / _open / _close / _info / _reload, se_docs_writer_open / _add / _delete / _commit / _rollback / _merge / _close, se_docs_search, se_docs_matches_free / _count / _addresses / _scores / _column_size / _numbers / _blobs / _positions_size / _positions / _document, se_docs_terms)
- 41: se_writer_refresh (the lines added so far become searchable on this handle without a commit: near-real-time search during a build; C# LineWriter.Refresh, Dart IndexWriter.refresh)
- 40: search option `skip_positions` (base64 bitmap of catalog positions the caller holds: such lines are no hits; FtsLib's skipPositions)
- 39: optional MessagePack wire format (se_set_wire_format / se_wire_format, SE_WIRE_JSON 0 default, SE_WIRE_MSGPACK 1, process-wide): every JSON result becomes a length-prefixed MessagePack blob (8-byte LE length, then rmp-serde named maps with the JSON keys) freed with se_msgpack_free, and every JSON request is read as MessagePack; nothing goes through JSON on that path
- 38: opt-in per-hit BM25 score over the union's global statistics (search option `with_scores`, se_search_copy_scores; not with order "relevance")
- 37: user indexes as a SET (issue #44): se_index_attach_users (any number, one search over their union, a user index may lead the set so no library is needed), documents carry their PATH (JSON `key` is now `path`; `key` still read by se_writer_put_document), path-prefix filter `path_prefixes` in the search options, se_writer_put_document `store_text` (false = the host supplies the text), `stored` in documents / line sources, se_user_id_base is 2^62 and ids are 2^62 + (hash of the path << 22) + line (unique across every user index), se_index_attach_user replaces the whole set
- 36: se_writer_add_line / SeLineRecord field `section_id` becomes `section_of` (flag 2 `SE_LINE_HAS_SECTION_OF`: the line whose section a footnote line takes); the engine computes each line's section by Otzaria's rule (a new section at each heading line), hosts no longer feed TOC entries
- 35: Otzaria-compat option `otzaria_compat` of se_semantic_search / se_hybrid_open options (default off; re-check of column hits, search plans, line hash uses, moved windows), result fields `unverified` / `stale`, hit field `stale`, hybrid meta `unverified`, se_vectors_library_changed
- 34: host rows' notes (se_vectors_add_rows / se_hybrid_add_rows) carry `row` (index in the call) and `line_index` = the database lineIndex; the resolver reads a line from its whole book's rows (Otzaria's whole-book read)
- 33: se_index_line_hashes (index columns `line_hash` per line and `text_hash` per book, Otzaria's lineHash / textHash; identical-text grouping from the index)
- 32: lazy semantic resolver like Otzaria (issue #18): index column `chunk_key` (se_writer_book_chunk_keys at build and per-book update), se_vectors_add_rows / se_hybrid_add_rows (`need_rows` of se_semantic_search / se_hybrid_page / se_hybrid_window), se_vectors_map_book / se_vectors_map_book_rows / se_vectors_set_mapping removed, info `books_mapped` = set books the index holds
- 31: se_vectors_coverage_add_book_rows (a coverage book from its raw rows + notes, Otzaria semantic_coverage), se_passage_window_texts (a semantic hit's embedded window text, Otzaria embedded_window_texts), se_vectors_book_lines (a book's lines and heading-count sections as Otzaria indexes them), live keys for compaction (se_live_keys_open / _add_book_rows / _free, se_vectors_compact takes `live`: Otzaria's live_library_version re-anchoring), issue #18
- 30: search word option `fuzzy_distance` (0..=2, 0 = Otzaria's distance-0 fuzzy word), hybrid `fuzzy_max_distance` 0 accepted (Otzaria's smart search; several words on an index without positions: the adjacency boost from the line texts)
- 29: hybrid session options `retrieval`, `lexical_mode`, `fuzzy_max_distance`, `match_nikud`, `match_teamim`; page fields `lexical_truncated`, `total_count`, `counts_are_exact`, `requested_mode`, `executed_mode`, `semantic_available`, `fallback_reason`, `fallback_kind`, `candidate_window_truncated`, `stale_dropped`; hit fields `matched_window`, `section_id`; no vector set = Otzaria's lexical fallback; se_hybrid_window (otzaria_search_engine 7.2.0 search_semantic port, issue #18)
- 28: se_vectors_coverage_add_book requires one section per line, a passage target's missing section means no context window (Otzaria context_window)
- 27: semantic passage highlights (se_passage_plan, se_passage_mark), vector set directory info and coverage (se_vectors_dir_info, se_vectors_coverage_open / _add_book / _result / _free; vector install error kind `missing`), otzaria_search_engine 7.2.0 port (issue #18)
- 26: search request fuzzy group field `exact_quotes` (default off: Otzaria's quote-transparent fuzzy rule)
- 25: se_search_group_terms, index highlight matchers (se_matcher_open kinds index_highlight / index_fuzzy / index_smart, se_text_helper ops fuzzy_index_highlight_tokens / smart_index_highlight_words)
- 24: Otzaria's text / query helpers (se_text_helper, se_matcher_open / _find / _free, se_book_content_fingerprint, otzaria_search_engine 7.2.0 port)
- 23: se_vectors_compact (vector set compaction, Otzaria sidecar port, issue #18)
- 22: se_hybrid_open options `ranking` (Otzaria's RankingProfile) and `foundational_books` replace `fusion` / the penalties (issue #18)
- 21: Otzaria's hybrid search session (se_hybrid_open, se_hybrid_page, se_hybrid_add_texts, se_hybrid_close; se_search_fuse_semantic removed, issue #18)
- 20: se_vectors_install report `needs_compaction` (Otzaria sidecar compaction policy, issue #18)
- 19: user index (se_user_index_create / _open / _handle / _close, se_index_attach_user, se_writer_put_document, se_writer_delete_documents, se_index_documents, se_index_line_sources, se_index_line_texts, se_user_id_base), search option `sources`, info `user_index` (issue #44)
- 18: se_oxv_verify and se_vectors_install take a cancel token, se_vectors_install the query model's model.json (issue #18)
- 17: se_oxv_verify, se_vectors_install (vector set install, Otzaria sidecar port, issue #18)
- 16: se_vectors_map_book_rows (Otzaria's text check + newline-row split, issue #18)
- 15: semantic search like Otzaria over its own vector set (se_vectors_open, se_vectors_close, se_vectors_map_book, se_vectors_set_mapping; se_vectors_info / se_semantic_search JSON changed; se_vectors_update and se_vectors_import_oxv removed, issue #18)
- 14: search options `position_ranges`, `decline_over_cap`, `substring`, info `declined` (issue G-K1)
- 13: Otzaria vector import (se_oxv_expand, se_oxv_info, se_vectors_import_oxv), several vectors (chunks) per line (se_vectors_update `chunks`, hit `chunk`, info `vectors`, option `chunk_penalty`, issue #18)
- 12: se_index_release_memory (issue #40)
- 11: semantic search (se_vectors_update, se_vectors_info, se_semantic_search, se_search_fuse_semantic)

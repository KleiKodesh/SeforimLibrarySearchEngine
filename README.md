# SeforimDB Search Engine

A Hebrew full-text search engine for the Otzaria / Zayit `seforim.db`, built on
tantivy and made to return **exactly what KitveiHakodesh's FtsLib returns**:
the same matches, catalog order, snippets and highlights. It adds Otzaria's
search options (prefixes, suffixes, ktiv, nikud, …) as fast walks over the
term dictionary.

Runs on any native platform (Windows, macOS, Linux, Android, iOS) through one
C library. From .NET it's a package that works on both .NET 10 and .NET
Framework 4.8.

## Rule: the index is the bare minimum (engine + seforim.db in tandem)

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

## Rule: Rust is capabilities, hosts are usage

The Rust engine holds functionality only: FST walks, cross-line matching,
snippets, the FM sidecar, ordering, queries, deletes, fast fields and postings.
It holds no specific usage: no hard-coded schema or field names, and nothing
that knows what a "line", a "file" or a "catalog entry" is. Each host (C#, Dart,
any other) declares its fields and their roles when it creates an index (type;
indexed / fast / stored / positions; tokenizer; which u64 is the sort key), and
the capabilities run on the fields it names. Book search, a files index or a
catalog index are each a schema plus rules in the host over one generic API.
The line index's schema is being moved out of Rust the same way (the features
stay; FtsLib parity is the safety check). Ranking beyond the engine's own
capabilities stays in the host.

Decided (2026-12-04): a document's scope key (same-section search) is a value the
host supplies; relevance order stays in Rust as a scoring capability with host
parameters; Otzaria-specific Rust (semantic resolver, chunking columns, text
helpers, the user-documents registry) is usage and leaves the core engine; a
format bump with a rebuild is acceptable. Order of work: (1) a schema spec and a
generic documents API (term, prefix, wildcard, regex, boolean and constant-score
queries, delete by query, uncapped match iteration with fast-field values and
per-term positions) across Rust, the C ABI, C# and Dart; (2) the line index on a
host-declared schema through roles (doc key, sort key, group key, scope key,
flags, text) with a thin line profile in each host; (3) usage rules move out.
FtsLib parity gates each step.

### Step 1 (built in Rust): schema spec and documents index

`seforim-engine/src/schema.rs`: `SchemaSpec`, the schema a host declares as JSON
(`{"fields":[{"name","type","indexed","fast","stored","positions","tokenizer"}],
"roles":{"key"|"sort"|"group"|"scope"|"flags"|"text"|"marked"|"first_word"|"last_word": field}}`; types `u64`,
`i64`, `f64`, `text`, `facet`, `bytes`). It is stored beside the index
(`schema_spec.json`) and read back on open; the `sort` role is the index sort key.

`seforim-engine/src/documents.rs`: `DocIndex` / `DocWriter` over that spec.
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
C ABI (version 42, `engine-ffi/src/documents.rs`): `se_docs_create` / `_open` /
`_close` / `_info` / `_reload`; `se_docs_writer_open` / `_add` / `_delete` /
`_commit` / `_rollback` / `_merge` / `_close`; `se_docs_search` and its matches
(`_count`, `_addresses`, `_scores`, `_column_size`, `_numbers`, `_blobs`,
`_positions_size`, `_positions`, `_presence_words`, `_presence`, `_flag_words`, `_flags` (ABI 51), `_document`,
`_free`); `se_docs_terms`. Requests
and structured results follow the process wire format (JSON or MessagePack); match
data is copied into host buffers. C#: `SeforimSearch.Engine/DocumentsIndex.cs`
(`DocumentsIndex`, `DocumentsWriter`, `DocumentMatches`; specs, documents and
queries as JSON text). Dart: `seforim_search/lib/src/documents.dart` (the same
three classes; specs, documents and queries as maps).
Compact batch (ABI 56, `seforim-engine/src/documents/batch.rs`): `se_docs_writer_add_batch`
takes documents in a binary layout where each distinct string (field names, stored texts,
tokens) is sent once per batch and numbers are varints; it decodes into the same values as
the wire documents and indexes them through the same path (test
`batch_and_wire_documents_index_alike`). C#: `DocumentBatch` + `DocumentsWriter.Add(DocumentBatch)`
(KitveiHakodesh's catalog index: 3.4 GB of wire documents per full build before). Not in Dart.

### Step 2 (built): the line index runs on the host's schema

The line index (search, walks, snippets, cross-line, same-scope, sidecar) has no
field names in Rust. `se_index_create` / `se_user_index_create` take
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

The C# and Dart packages hold the line profile (`IndexOptions`: the field names
and roles for a positions / keep-marks choice), so their callers are unchanged.
Still by fixed name in Rust until the last phase: the semantic resolver's column names (`semantic::CHUNK_KEY_FIELD` etc., read through
the generic fast-field API; they leave with the resolver).
Rust tests and benchmarks use a sample schema (`schema::sample_line_spec`).

### Step 3 (done): usage rules leave Rust

Crate `otzaria-compat` (workspace member) holds Otzaria's usage over the core's PUBLIC API;
the core never depends on it, `engine-ffi` links it behind the `otzaria` feature (on by
default, one native library). Stage 2 (no ABI change): the chunk-recipe columns. The core
gives two generic capabilities: **host-valued columns** (`LineDoc.extra`: `(Field,
ExtraValue::{U64s, Text, Facet})` pairs, checked against the host's schema: a field outside
the roles, of the value's type; handles resolved once with `LineWriter::extra_field`) and a
**writer hook** (`LineHook`, `LineWriter::set_hook` / `hook_mut`: derives column values
from each document as it is written, `put_document` included, and runs after each durable
commit). `otzaria_compat::install` (called by `se_writer_open` / `_ex` when the schema
declares any of `chunk_key` / `line_hash` / `text_hash` / `line_check`),
`set_book_chunk_keys` and `line_hashes` (over the generic `LineIndex::first_values`) are
the Otzaria side. Stage 3 (no ABI change): Otzaria's text and query helpers
(`otzaria_compat::text`, formerly `hebrew_fts::otzaria`) and their C ABI glue (`se_text_helper`,
`se_matcher_*`, `se_book_content_fingerprint`, `se_passage_*`, `se_vectors_coverage_*`,
`se_vectors_book_lines`, `se_vectors_dir_info`, `se_live_keys_*`; later `se_vectors_covered_books`,
`se_vectors_retire_previous`, `se_vectors_verify`): built with the `otzaria` feature only, so a `--no-default-features`
library exports none of them.
Stage 4 (no ABI change): the semantic resolver (`otzaria_semantic::semantic_resolver`,
`semantic_moves`) and semantic-only search (`otzaria_semantic::semantic`: `SemanticIndex`
= `open_vectors` / `close_vectors` / `semantic_library_changed` / `add_semantic_rows` /
`vector_info` / `semantic_search` / `hybrid`, `SemanticResult`, the `chunk_key` column
names, `CHUNK_KEYS_FILE`). Two new generic core capabilities: **index extensions**
(`LineIndex::extension::<T: IndexExtension>()`: state of any type kept with the index, one
per type, freed by `release_memory` through `IndexExtension::release`; the vector set is
otzaria-compat's `VectorCache` extension, so the FFI index handle is unchanged) and a
**semantic side** for the hybrid session (`SemanticSide`; None = Otzaria's lexical
fallback; `HybridSession::semantic_side_mut` reaches it for host rows,
`otzaria_semantic::semantic::HybridRows::add_rows`). `index::fast_u64` is public. Without the
`otzaria` feature the `se_vectors_*` / `se_semantic_search` symbols stay but answer an error
(`se_vectors_info` "null").
Stage 5 (no ABI change): the hybrid session left the core. `otzaria_semantic::hybrid` holds
`HybridSession` (`hybrid_session(index, query, vector, options, side)`, also re-exported from
`otzaria_semantic::semantic`), the fusion, Otzaria's retrieval modes and lexical fallback, its
smart exact query (`exact_phrase`: the query's words, each with its divine-name placeholder
alternative, `placeholder_alternative`) and its smart fuzzy lexical side (the core search in
relevance order, ranked there). The core keeps one generic capability: the **BM25 top window
over per-word spelling sets** (`LineIndex::bm25_window(&SpellingPhrase { words, match_nikud,
match_teamim }, groups, window, texts)` -> `(Vec<Candidate>, total)` or `NeedTexts`; the
reusable handle `LineIndex::bm25_source(vocalized)` -> `Bm25Source::window` /
`sections_of`, reading the shared reader plus the attached user indexes); each word is a list
of forms whose spellings are unioned; scoring internals stay private.
`relevance::text_holds_phrase` and the fuzzy phrase constants are public. The core no
longer depends on `seforim-vectors` (`cargo tree -p seforim-engine -e normal`). Without the
`otzaria` feature `se_hybrid_open` returns null with "built without the otzaria feature" (the
other `se_hybrid_*` symbols stay; no session can exist): decided over a lexical-only fallback
through the generic window, since the fallback's response shape is Otzaria's.
Stage 6 (C ABI 49): user documents' lines carry the host's `scope_key`; no heading rule is
left in Rust.
Stage 7 (no ABI change): the user-documents registry left the core for the workspace crate
`user-docs` (public core API only; engine-ffi links it always): `Registry`, the id layout
(`USER_ID_BASE`, `doc_number`), `normalize_path`, the process-wide number pool,
`user_spec` (the library's schema + `doc_text` stored text + `path` facet), `create` /
`open` / `init`, and the traits `UserDocsIndex` (`documents`, `line_sources`, `line_texts`,
`attach_user_indexes`, `is_user_index`) and `UserDocsWriter` (`put_document[_opts]`,
`delete_documents`). A user index is a plain `LineIndex::create(dir, spec)`. The core keeps
generic capabilities only: **peer indexes** (`LineIndex::attach_peers` / `peers`: one search over
the union, options + field-prefix check; `Sources::{All, Own, Peers}`, JSON `all` / `library` /
`user`), **index rules** (`LineIndex::set_rules(IndexRules { full_build, refresh, resort,
peer })`, set again after each open), a **group resolver** (`GroupResolver`, the request's
`group_prefixes`, JSON key `path_prefixes`, become group ids per index of the set), **commit
payload sections** (`WriterState` via `LineWriter::state`: its section is saved atomically with
the commit, `after_commit` / `after_rollback` run, then it is dropped; `LineIndex::
payload_section`, `committed_payload` = the host part). The user-range id check on directly
added lines moved to the C ABI (`se_writer_add*`). A user index written before stage 7 (the old
payload wrapper) does not open (re-putting into it would duplicate its lines): the error message
starts with the fixed prefix `index needs rebuild: ` (a C ABI contract, `user_docs::REBUILD_PREFIX`,
from `se_user_index_open` / `se_index_open`); on it the host deletes the directory, creates the
index fresh and feeds its documents again. The packages do it: Dart
`SeforimIndex.openUserOrRebuild` (and `SearchWorker.openUserIndex` / `SeforimLibrary.openUserIndex`,
which return `true` when they rebuilt; `isIndexNeedsRebuild`, `indexNeedsRebuildPrefix`), C#
`UserSpaceIndex.OpenOrRebuild(dir, options, out rebuilt)` (`SeforimEngineException.NeedsRebuild`).
A rebuilt index has no documents, so a stamp-based sync re-puts every file. Both packages also
rebuild a user index whose stored `schema_spec.json` field names do not start with the fields the
host's `IndexOptions` declares now (built before a line column such as `window_keys` was added: it
would open, but `attach_peers` refuses it beside an index built now).
Stage 8 (C ABI 50): relevance parameters. The relevance order is a named scoring capability
whose constants are host parameters: search option `relevance_params` (Rust
`relevance::RelevanceParams`, Dart `RelevanceParams`; not in C#, which has no relevance order)
with `tier_boosts` (four values, default 1000 / 100 / 10 / 1), `fuzzy_exact` (1000),
`fuzzy_exact_bm25` (1), `fuzzy_lexical` (30), `fuzzy_edit` (1), `fuzzy_phrase` (2000), each
optional: unset = the previous ranking exactly. The per-group rank was already the host's
(`base_books`, `book_generations`).
Stage 9 (no ABI change): cleanup. `schema::sample_line_spec` holds no semantic columns
(`otzaria_semantic::semantic::sample_line_spec` / `create_sample` add them for its tests), two
unused imports gone, core doc comments keep Otzaria only where they cite a ported algorithm.

Built: the scope key is the host's (C ABI 44, see "same section" below): the
section rule and the footnote anchor are in the C# and Dart packages, the
engine keeps the same-scope search and two generic scope lookups. Next: the
Otzaria-specific Rust (semantic resolver and its columns, text helpers, the
user-documents registry) moves out of the core engine. The code that moves
reads the core only through public `LineIndex` calls: `fields`, `field`
(any host-declared field), `searcher`, `column_values` (a u64 fast field by
doc key; an empty list when the key is absent or has no value),
`stored_text` (a stored field by doc key) and `raw_payload` (the last
commit's payload as stored).

The governing design (layers, flags not syntax, open items): `USAGE-CAPABILITIES-API.md`.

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

<!-- SPECS:BEGIN (generated by tools/report/specs_report.py) -->
## Specs

_Generated by `tools/report/specs_report.py` from the same data as [FTS-SPECS-AND-COMPARISONS.md](FTS-SPECS-AND-COMPARISONS.md) (full charts, per-query stages, hit-count comparison, first-page profile). Index formats: ours `tantivy22`, FtsLib `fts14`._

**Stale (full-DB rerun pending):** Since 2026-12-07 (appendix G) a capped ktiv walk keeps the fewest-change forms first: capped ktiv hit counts above predate it. The keep-marks build row is from buildprof run 46244427221 (2026-11-29, `tantivy20`, the old full build, a windows-latest runner of its own); every other result is from fullrun run 46353395212 (2026-11-30, `tantivy21` / `fts14`, disjoint full build, one GitHub windows runner per job). Since 2026-12-02 (engine cfcd9b5) an expansion cap's cut ranks a slot of several forms by the lines holding any of them (not the sum), and an index without positions streams its candidates: capped expansion hit counts and no-positions first-page times above predate it. Format `tantivy22` (2026-12-04) holds the same fields in the same order as `tantivy21`, now declared by the host and stored beside the index (`schema_spec.json`); no result above was rerun on it. Since 2026-12-07 (appendix F) wildcards have no FtsLib limit (letters, `?`, `*` budget): wildcard parity and hit counts above predate it (patterns beyond FtsLib's limits now differ on purpose).

| Feature | Status |
|---|---|
| FtsLib query syntax (`* ? % ~N \|`), results identical to FtsLib | done, parity below |
| Every option one FST walk per word, shortest first, cap per request (default 2000, 0 = none) across all segments, exact word kept, matched terms returned | done |
| Otzaria word options (grammar/advanced/Aramaic prefixes+suffixes, ktiv, part of word, typo modes, quotes); typo as Otzaria engine 7.0.1 (single-letter edits in phrases and beside other options, exact option forms first when a typo expansion overflows; issue #36) | done; Otzaria 7.0.1 cases |
| Ketiv rule sets: Otzaria's or FtsLib's KetivExpander (`ktiv_rules`) | done |
| One search options object, per-word options (negative words too), alternatives, acronyms | done |
| Divine-name placeholder spellings (issue #39): a word in one spelling of the tetragrammaton (full, U+05E7 / U+05D3 placeholders, double yod) or of Elohim (U+05E7 for U+05D4) also finds the other spellings, up to two prefixes, other-word prefix pairs excluded, always on, every literal word and quoted phrase (both engines) | done; unit tests; parity rerun pending |
| Otzaria proximity (per-pair gaps, any order), word match (all/any/most/at least N) | done |
| Otzaria tokenizer rules (one-letter words, digits, joiners, geresh, paired readings, 128-byte limit) in both engines | done |
| Vocalized matching (nikud / te'amim) as a walk on a keep-marks index (plain, wildcard and fuzzy words) | done |
| Wildcards with no FtsLib limit (appendix F): any letter count, `*` unbounded, any number of `?`; the walk cap is the only limit (named FtsLib parity break) | done |
| Exact totals + per-book counts, cancellation, pull streaming | done |
| Substring find (FtsLib `FindSubstringCandidates`, issue G-K1): `substring` query (every term containing each fragment, FM sidecar, no budget), `position_ranges` filter, `decline_over_cap`; C# Core-shaped coordinator (build, progress, reset, DB change, one-shot / streamed / lines search, related forms) | done; unit tests + selftest; parity on fixtures only |
| Per-book updates by seforim.db `contentHash` (delete by book, crash-safe pending record) + background full merge / repack at low priority, restarted on open (issue #29) | built; unit tests; full-DB not measured |
| Search before the commit (C ABI 41): `se_writer_refresh` writes the queued lines to segments without committing (tantivy `IndexWriter::flush`) and shows them on the handle (`IndexReader::reload_from_writer`); queued deletes apply to the view; rollback, crash or close leave the last commit | built; unit tests (tantivy, engine, C ABI, C# selftest); full-DB not measured |
| Hits decided from positions during the search, streamed in batches (issue #21): exact totals with no text, word-tightest window | done |
| Non-blocking search in the packages (Dart worker isolate `SearchWorker`, also serving the index writer (#38), C# `SearchAsync` / `IAsyncEnumerable` batches) | done |
| Release rebuildable caches without closing the index (`releaseMemory`, #40) | done |
| Cold start: an opened index warms its dictionaries, fast fields, norms and FM sidecar into the OS page cache on a background thread (tantivy `PageWarmer`), no search, no API | done |
| Packaging (issue #17): C ABI version check at load (`se_abi_version`), Dart Native Assets hook (SHA-256 pinned prebuilt download / cargo / local file), NuGet RIDs win/linux/osx x64+arm64, release workflow + sync check | done |
| Resume after a catalog position (FtsLib's `afterPosition`; C# demo `PositionOfLine`, Core's `StreamSearch` with `Restarted`) | done |
| User regex `/.../` (word kind, several words AND-ed; the line kind only in a book's text, rejected in library search) | done |
| Relevance / generation order (option; catalog default) + notice when positions are needed | done |
| Truncated flag when a cap is hit | done |
| Locate match mode: best window (default) or ALL MATCHES (whole text, every full occurrence marked, session locates; Core passes it through); find in an open text without an index (`se_find_all_matches`: words or phrase, quotes / marks options; both engines) | done; unit tests |
| Footnotes (schema 7 `line_note`) as a virtual notes book after each book; ids in a reserved 64-bit range (2^52+, JS-safe), hit maps to the source line (both engines) | done; unit tests; full-DB rerun pending |
| Cross-line phrases (one break, any search type; line-edge enumerators skipped as Otzaria) and same-section scope | built; unit tests; full-DB verification pending |
| Fuzzy: a swap of two adjacent letters is one edit (Otzaria; FtsLib changed too) | done |
| Quoted phrases (Otzaria's rule, both engines): a whole-query phrase is literal and may cross a line (ours); a phrase among words is required in the line; in lexical fuzzy mode each quoted word keeps its slot (fuzzy, forms), in order, at most 1 word between | done; unit tests; FtsLib per line only |
| Snippets from index positions (`locate_lines`, per-batch cost rule) | done |
| Morphology (Otzaria's MagicDictionary over lexical.db) as host lexicon: Dart `LexicalDb` (package `seforim_search_sqlite`) + expansion step (opt-in per word), dictionary forms as `lexical_forms` (lexical tier in relevance), blacklisted forms searched but not marked (`unmarked_alternatives` / `unmarked_lexical_forms`), per-word cap | done (Dart package host); unit tests + real lexical.db smoke test |
| Negative query defaults to the positive proximity (Otzaria's negativeDistance; `proximity_base` under a custom spacing) | done |
| Semantic search (issue #18), like Otzaria: Otzaria's downloaded vector set is the only copy (set directory: CURRENT / gen-N / `.del` / `.links`, base + delta segments, or one base `.oxv`; read-only, nothing converted or built); Otzaria's exact scan ported step for step (integer kernels i8-sym-vec / i8-sym-dim / rot192-i8i4 with the query rotated once, scalar / AVX2 / NEON bit-identical; threads half the cores, at most 8; book filter as slot ranges + extras / foreign slots; window and alias penalty 0.04; total order score, key, slot; cancellation); the host maps each book's line ordinals to its line ids, with Otzaria's text check from the raw rows (keys recomputed, rows holding a newline split, moved lines found within 16, failing records dropped and counted; one result per line); hybrid = Otzaria's hybrid session: its smart exact query's top window by BM25 (book filter; a phrase on an index without positions counted from the line texts) fused with Otzaria's semantic side (top_k = window x the profile's multiplier, a foundational-books query by share) by Otzaria's fuse_candidates under its RankingProfile (default = otzaria_search_engine's: RRF 60, threshold 0.55, foundational bonus 0.002; presets Fast / Balanced / Best, every bonus), the window doubling per page as Otzaria's; retrieval modes hybrid / semantic only / lexical only, exact or fuzzy lexical side (whole-query quotation exact), match_nikud / match_teamim, matched window per hit, Otzaria's response fields (executed mode, fallback reason and kind, stale results dropped, window capped), the lexical fallback without a vector set, raw fused windows for a host that groups (Meivin model: query embedding in the host demos) | built; unit tests (synthetic base + delta set, both codecs, kernels vs float) + local read-only runs on the real v36 rot set (10.0 M slots, ~400 ms per query, 4 threads) and the v37 QA491 i8 base (~240 ms); full-library latency on CI (vectors.yml) |
| Vector set install / verify / compaction (issue #18): the sidecar's install in the engine (`se_vectors_install`: block CRCs, header vs manifest, a delta's tombstones / duplicates / foreign links, generations written as Otzaria writes them; `se_oxv_verify`), its compaction (`se_vectors_compact`, its segment writer ported), Dart host API, C# `InstallVectors` / `CompactVectors` / `VectorsDirInfo` (KitveiHakodesh: delta chains); release lookup and download stay in the host app (Otzaria's own downloaders) | built; unit tests (base + delta install opened by the set reader, equal to a hand-written set; corrupted block refused), Dart test (base + delta chain installed from fixtures on a worker, then compacted); compaction unit tests (merged set searches the same, same bytes twice, cancel, re-anchoring on a live key source); the real installed Otzaria segments verify against their manifests |

**Index builds (full DB, 7,920,835 lines; CI runner, times not representative):**

| Build | Total | Size |
|---|---|---|
| ours, positions | 5.67 min | 1,822.4 MB |
| ours, no positions | 4.75 min | 872.1 MB |
| ours, positions + keep marks | 20.20 min | 1,871.7 MB |
| FtsLib (fts14) | 9.57 min | 817.0 MB |
| Otzaria 5babbce | 5.89 min | 2,182.0 MB |

**Parity with FtsLib** (first 20,000 hits): no positions: every set identical (diff10, large, words, rules, ketiv); positions: identical hit sets on every set, snippet windows differ (word-tightest window, issue #21).

**Machine:** OS windows (GitHub Actions windows-latest runner, shared: builds and speed are this runner's, all four engines measured in the same job); CPU GitHub-hosted runner (4 vCPU class)

**Search speed** (every hit read, median per query):

| Set | Per engine |
|---|---|
| queries-large.txt (61) | ours, positions: median 0.02 min, first batch 218 ms; ours, no positions: median 0.09 min, first batch 198 ms; FtsLib: median 0.10 min, first batch 242 ms; Otzaria: median 0.09 min, first batch 54 ms |
| queries-words.txt (14) | ours, positions: median 322 ms, first batch 191 ms; ours, no positions: median 0.02 min, first batch 194 ms; FtsLib: median 0.03 min, first batch 242 ms; Otzaria: median 666 ms, first batch 90 ms |
| queries-rules.txt (21) | ours, positions: median 236 ms, first batch 194 ms; ours, no positions: median 0.03 min, first batch 195 ms; FtsLib: median 0.05 min, first batch 240 ms; Otzaria: median 404 ms, first batch 40 ms |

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
| `tantivy/` | Our modified copy of tantivy 0.27.0 (the "KleiKodesh version"). Git submodule → github.com/KleiKodesh/tantivy (separate repo, plain commits on `main`). After tantivy commits, `git add tantivy` here to move the pointer. Clone with `--recurse-submodules`. | — |
| `hebrew-fts/` | Hebrew layer: tokenizer, walks, wildcard, snippet locator. | tantivy |
| `seforim-engine/` | The engine. **No database code**: the host feeds lines and texts. Includes the FM-index sidecar (FtsLib's `FmIndex`) for leading-`*` and the open-letter word options. Fuzzy words go through the FST walk (Levenshtein DFA) by default; `SEFORIM_FUZZY_PATH=fm` forces the sidecar for A/B runs. | hebrew-fts |
| `otzaria-compat/` | Otzaria's text and query helpers over the core's public API (`src/text/`). Linked by engine-ffi (feature `otzaria`, default on); the core never depends on it. |
| `semantic/` | All semantic search, kept apart to move to its own repo later ([semantic/README.md](semantic/README.md)): `seforim-vectors/` (below), `otzaria-semantic/` (the chunk-recipe columns `chunk_key` / `line_hash` / `text_hash` / `line_check` through the writer hook, `line_hashes`, semantic search and the lazy resolver, Otzaria's hybrid session, the passage highlights; linked by engine-ffi with feature `otzaria`), `supported-models.json` (read by the daily model watch). | seforim-engine, otzaria-compat |
| `user-docs/` | User documents (issue #44, stage 7): the registry, id layout, path rules and number pool over the core's generic peers, index rules, group resolver and commit payload sections. Linked by engine-ffi and otzaria-compat. | seforim-engine |
| `semantic/seforim-vectors/` | Semantic search over Otzaria's own vector set (issue #18): `.oxv` segments + set layout read-only, Otzaria's exact integer scan (scalar / AVX2 / NEON), the `CandidateResolver` seam (the engine's lazy resolver reads the index's `chunk_key` column), Otzaria's hybrid fusion, the chunker (line recipe + keys); `lucene.rs`: a read-only reader for a Lucene 9.9+/10 index (default LZ4 stored fields) of int8 cosine vectors (flat vectors + IndexedDISI, long stored fields with LZ4, one segment, no deletions; e.g. Pardes's `pardes.vec.lucene`) with an exact cosine scan, and Pardes's dense search over the index's HNSW graphs (`search_knn`: Lucene 10.5's graph walk, scores and ties ported step for step, exact pass for small group filters; 200/200 result lists identical to Lucene, `tools/lucene-ref/`; ~4 ms unfiltered). C ABI `se_knn_open` / `_info` / `_search` / `_prefetch` / `_close` (ABI 53), C# `VectorKnnIndex`, Dart `VectorKnnIndex`. C# also binds Otzaria's own set for KitveiHakodesh's Otzaria libraries (`SeforimIndex.OpenVectors` / `SemanticSearch` / `AddVectorRows`, `SeforimIndexWriter.BookChunkKeys`, `SeforimIndex.InstallVectors`, `CompactVectors`, `VectorsDirInfo`; no hybrid in C#). The query model is `semantic/semantic-query` (C ABI `se_query_*`, ABI 58: queries and Otzaria's passage role, batches, token counts; C# `QueryModel` queries only, Dart `QueryModel` all); ABI 59 `se_semantic_artifact_check` (Otzaria's `openSemanticArtifact` identity check; Dart `openSemanticArtifact`); ABI 60 Otzaria's `semanticNearest` (`se_semantic_nearest`), votes (`se_hybrid_set_vector`, `se_semantic_moved_query`), `lexical_count`; ABI 62 hybrid `grouping`, `order`, `metadata_bonus`, `se_hybrid_set_lexical_count`; ABI 63 hybrid meta `group_count`, `timings` (Dart only; C# binds none of them, the app uses none). | - |
| `engine-ffi/` | C ABI → `seforim_search_native.dll / .so / .dylib`. | seforim-engine |
| `tools/release/`, `.github/workflows/` | Release targets, hash pinning, sync check, third-party notices; release + CI workflows; per-commit Windows DLL (`native-windows.yml`). | — |
| `csharp/SeforimSearch.Engine/` | .NET API package (netstandard2.0 → .NET 10 and .NET Framework 4.8). | native lib |
| `dart/seforim_search/` | Dart package over the native library (`dart:ffi`, finalizers); Native Assets build hook (`hook/build.dart`). | native lib |
| `dart/seforim_search_sqlite/` | The ready-made sqlite data source for the Dart host layer (`SeforimDb`, zstd, `openSeforimLibrary`) and `LexicalDb`; the core package has no SQLite dependency: hosts plug in their own `SeforimDataSource`, or only their SQL connection (`SeforimSqlDb` / `LexicalDictionary` over `SeforimSqlConnection` / `SqlReadConnection`, the queries stay in the package). | `seforim_search`, `sqlite3` |
| `dart/otzaria_demo/` | Dart CLI doing Otzaria's search on this engine: reads seforim.db through `dart/seforim_search_sqlite` (`sqlite3`, system libzstd), maps Otzaria's options to walks. See `dart/README.md` for gaps. | Dart package |
| `csharp/SeforimSearch.SeforimDb/` | The demo's seforim.db reading: schema probe, zstd content, catalog order, footnotes, fingerprint, pooled corpus (`SeforimDbSqliteDataSource`), plus `SeforimDbSqliteRelatedFormLexicon`. net10.0 and net48. | SQLite, zstd |
| `csharp/SeforimSearch.Demo/` | The demo CLI and selftest on the engine package. `Host/` holds its host logic ported from KitveiHakodesh Core / FtsLib (index build and per-book updates, coordinator, FtsLib's batch plan, snippet texts). KitveiHakodesh itself runs on the engine through its own drop-in (`FtsLib.Tantivy` in its repo). net10.0 and net48. | Engine package, SeforimDb |

## Build and run

```
cargo build --release -p engine-ffi                  # native library
dotnet build csharp/SeforimSearch.Demo -c Release    # both net10.0 and net48

SeforimSearch.Demo build  [--db path] [--index dir] [--max-lines N] [--no-positions] [--keep-marks] [--heap-mb N] [--lines-per-commit N]
SeforimSearch.Demo search [--db path] [--index dir] [--prefixes] [--suffixes] [--distance N] <query>
```

Build profiling: `--heap-mb N` builds with a fixed writer (N MB total, normal priority, at most 4
threads) instead of the auto mode, for comparison. With `SEFORIM_ENGINE_TIMING` set, the engine
prints `engine timing:` lines to stderr: the writer's threads and budget, the feeding thread's own
work per line apart from the time `add_document` waits on the indexing threads, the commits, the
segments before and after the final merge, and the merge time. `.github/workflows/buildprof.yml`
runs these builds on GitHub Actions (Windows timings + CPU sampling, Linux `perf` top functions).
`.github/workflows/buildexp.yml` and `.github/workflows/memexp.yml` (TEST ONLY) time the full build
(`base` = the defaults) against other variants on the same runner (`tools/bench/buildexp_variant.sh`):
`legacy` is the full build before the disjoint default (`SEFORIM_EXP_LEGACY_BUILD=1`,
`seforim-engine/src/experiments.rs`: threads per core in the OS background mode, tantivy's merge
policy, 512 MB budget cap, no mapping trim / heap release, the C# demo's feeding threads in the
background mode and its 64 MB SQLite cache with mmap; plus `--lines-per-commit 20000`), `lpcN` a
commit every N lines. Each variant's hits on the buildexp + diff10 queries are hashed and compared
with base's; memexp also samples the build under `tools/bench/memsample.py` (Linux anon /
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
add time printed. `specs_report.py` carries the stage peaks into FTS-SPECS's build table.

Release profile (workspace `Cargo.toml`): fat LTO, `codegen-units = 1`, `strip = "symbols"`.
Measured win-x64: `seforim_search_native.dll` 8.92 MB -> 8.35 MB, locate_bench / find_all_bench
same or faster (find_all one word best 24.1 -> 21.3 ms); release build ~7.4 -> ~13.5 min from clean.
Rejected: opt-level "s" (7.22 MB, find_all ~23% slower); panic = "abort" (engine-ffi catches panics
at the C boundary).

Tests: `cargo test` at the root (hebrew-fts, seforim-engine, engine-ffi), and
`cargo test --lib query::` in `tantivy/`.

Measured on the real Otzaria DB (7.08M lines), first 200k lines:
- Building takes ~12 s through the C# feed, so a full build is roughly 5–7 min.
- Searching תורה with prefixes returns 2,002 hits with snippets, identical on
  .NET 10 and .NET Framework 4.8.

## Packaging and releases (issue #17)

**C ABI version.** `se_abi_version()` returns engine-ffi's `SE_ABI_VERSION`
(`se_version()` stays, for diagnostics). **Bump rule: every change to the C
ABI bumps it**: a function added, removed or renamed, a signature, a struct
layout, a JSON shape or an enum / flag value a host reads. Bump the three
copies together (engine-ffi `SE_ABI_VERSION`, Dart `seforimAbiVersion`, C#
`NativeAbi.Expected`). Both packages check the loaded library at load and
refuse a mismatch with an error naming both versions and the library's path
(`se_native_library_path()`): Dart `NativeAbiMismatchException`, C#
`SeforimEngineException` from the first `SeforimIndex` call.

**Index format for prebuilt indexes.** Dart exports `indexFormat` (`seforim_search`) and
`indexSchemaVersion` (the indexing-output version, the same value as the C# host's
`IndexFormatVersion`, today `tantivy22`; `check_sync.py` keeps them equal), so a host that
ships a prebuilt library index can tell whether this engine opens it as is or a rebuild is due.

**Dart package: Native Assets build hook** (`dart/seforim_search/hook/build.dart`,
`hooks` 2.2 / `code_assets` 2.1, Dart >= 3.10; the pattern of `package:sqlite3`
v3). The app picks the source in ITS root `pubspec.yaml`:

```yaml
hooks:
  user_defines:
    seforim_search:
      source: prebuilt            # default
      # url_pattern: https://mirror.example/{tag}/{file}   # optional mirror
      # source: cargo             # build from a checkout of this repository
      # source: file              # offline: a library on disk
      # path: native/seforim_search_native.dll            # string, or a map per OS name
      # sha256: <hex>             # optional check for source: file
```

- `prebuilt`: downloads `seforim_search_native-<os>-<arch>.<ext>` from this
  repository's GitHub release `v<package version>` and verifies its SHA-256
  against `lib/src/hook/asset_hashes.g.dart` (generated, pinned in the package);
  a mismatch is refused. When no hash is pinned for the target (or the pinned
  release is not this version) the hook builds with cargo if cargo and the Rust
  workspace are present, otherwise it fails naming the target and the release.
- `cargo`: `cargo build --release -p engine-ffi` (with `--target` when cross
  compiling; Android / iOS need the usual cargo linker setup). This package's
  own pubspec selects it, so `dart test` in the repository builds the library.
- `file`: a library on disk, path relative to the pubspec.
- `SEFORIM_SEARCH_NATIVE` (environment) and `SeforimNative.load(path)` still
  override everything (dev).
- Targets: windows / linux / macos x64 + arm64 (required in every release);
  android arm64 / x64 / arm and iOS device arm64 + simulator arm64 / x64 as
  dynamic libraries (best effort in the release workflow; iOS is bundled by
  Flutter as a framework).

**C# package**: `runtimes/<rid>/native/` for win-x64, win-arm64, linux-x64,
linux-arm64, osx-x64, osx-arm64, packed from `native-artifacts/<rid>/` (filled
by the release workflow). A dev build still copies `target/release`'s library
next to the app (.NET Framework 4.8).

**Always in sync** (`tools/release/check_sync.py`, CI on every push / PR,
`.github/workflows/ci.yml`): one version in engine-ffi `Cargo.toml`, the Dart
pubspec and the csproj; one ABI version in the three copies; the pinned hashes
file names no release newer than the version and, for this version, every
required target. `Cargo.lock` is committed and release builds use `--locked`.
`THIRD-PARTY-NOTICES.md` (every Rust crate in the library, with its license)
is generated by `tools/release/third_party.py`; CI fails when it is stale.
License: MIT (`LICENSE`, as every crate's `Cargo.toml` declares).

**Per-commit Windows library for submodule hosts.** Every push to master runs
`.github/workflows/native-windows.yml`: it builds `seforim_search_native.dll`
(windows-x64) and attaches it to the prerelease `native-<full commit sha>`. A host
that holds this repo as a git submodule (KitveiHakodesh) downloads the DLL of its
pinned commit into `target/release/`, where `SeforimSearch.Engine.csproj` picks
it up, with no Rust toolchain: the csproj's `SeforimFetchPrebuiltNative` target does this
on build when no DLL is there or the one there was fetched for another commit (a
`.sha` stamp beside it; a cargo-built DLL has none and is never replaced, so delete the stamp
when cargo builds over a fetched DLL; needs MSBuild 16.8+; opt out with
`-p:SeforimFetchPrebuiltNative=false`). Release assets, not workflow artifacts: some
networks block artifact downloads. These prereleases are not versioned releases.

**Releasing** (the maintainer decides when; no versioned release publishes without a tag).
A dry run first: `gh workflow run release.yml --ref master` builds every target
and keeps the libraries as workflow artifacts only (no release, no pin).
1. Bump the version in engine-ffi `Cargo.toml`, `dart/seforim_search/pubspec.yaml`
   and `SeforimSearch.Engine.csproj` (and the ABI version if the C ABI changed);
   run `python -I -X utf8 tools/release/check_sync.py` and
   `python -I -X utf8 tools/release/third_party.py`; commit, push.
2. `git tag vX.Y.Z && git push origin vX.Y.Z`. `.github/workflows/release.yml`
   builds every target, creates the GitHub release with the libraries,
   `SHA256SUMS`, `asset_hashes.g.dart` and the `.nupkg`, and opens a pull
   request "Pin native library hashes for vX.Y.Z" (needs the repository setting
   Actions > "Allow GitHub Actions to create and approve pull requests"; a pull
   request opened by the workflow token does not start CI by itself, so run
   `check_sync.py --pinned` locally or re-run CI on it). Re-running the workflow
   replaces the release assets and the pin branch.
3. Merge that pull request. Dart apps depend on a commit that has the pinned
   hashes (the merge commit, or a later one); the NuGet package from the
   release can be pushed to a feed by hand.

## What's in each part

### tantivy: the changes made to tantivy itself, and why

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

### hebrew-fts
- **Divine-name placeholder spellings** (`divine_names.rs`, issue #39; FtsLib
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
  - `scanner_reference.rs` runs Otzaria's own functions (`word_rule.rs`,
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
      `רמב"ם` typed still needs the quote unless `ignore_quotes`.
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
    - **שגיאות כתיב**, two behaviours, chosen by `typo_mode` (letters
      counted without quotes/marks; ≤2 letters never take a typo):
      - `otzaria` (default, exactly Otzaria engine 7.0.1, otzaria_search_engine
        5babbce, issue #36): a lone word of 4+ letters whose only option is
        typo gets edit distance 1 (substitution, deletion, insertion,
        adjacent transposition: Otzaria's Levenshtein-1 scan). Otherwise
        (another option, a phrase word, or 3 letters) Otzaria's sampled list
        `generate_typo_variations`: confusions (א/ע/ה, ח/ה, ו/ב, כ/ק, ט/ת, ס/ש, צ/ז) and adjacent
        transpositions, then deletions, then insertions of its 13 letters;
        3 letters only confusions; cap 128 roots (64 in a phrase), each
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
        walk's overflow rank; tantivy walks shortest first and sorts by the
        rank only on overflow, so nothing changes while every match fits).
        Vocalized, the edits come from the mark-free base and match under
        any marks (Otzaria's free-mark edit branches), no Aramaic swap.
        FtsLib mode is unchanged (it has no typo option).
      - `full_edit1`: edit distance 1 for every ≥4-letter word in every
        combination; 3 letters only the confusions.
      The edit distance is edit states of the walk automaton's core phase;
      the sampled list and the 7.0.1 edit roots are core forms of the same
      walk's trie. Either way one
      walk per word, shortest-first and capped, with the matched-terms sink.
      Not ported: Otzaria's char budgets (`MAX_PATTERN_CHARS`,
      `MAX_TYPO_EDIT_CHARS`) and the edit-root count cap, which only trim
      regex text it compiles; so its 7.0.1 fixes for options narrowing
      each other (Aramaic prefixes as one lead, ccefc81 / bf684bc) hold
      here by construction (one walk, no text budget), tested with
      Otzaria's cases.
    - **Plain fast path**: a word whose options only add core forms (none,
      ktiv, Aramaic endings, the typo list and edit roots) walks the core trie alone, with
      no per-byte option checks.
  - **Length limits are set by the caller** (Otzaria), as plain ints; unset
    means the default:

    | Option | Default |
    |---|---|
    | `PrefixMaxLetters` | 3 (5 for a word of ≤3 letters) |
    | `SuffixMaxLetters` | 5 (7 for a short word) |
    | `PartOfWordMaxLetters` | 3 per side (2 for 4+-letter words) |
    | `GrammarPrefixMaxLetters` | none (Otzaria's full set, ≤5 letters) |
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
  library is text normalisation (`query_terms.rs` `word_terms`): the word
  rule cuts a word into sub-words exactly as the index tokenizer (maqaf,
  punctuation; `*` / `?` count as word chars in a wildcard), quotes and
  marks fold as in the index, and a literal of 128 bytes or more is
  `QueryTerm::Unindexed` (no term, one position, see the proximity item).
  On an index that keeps marks a plain word keeps its typed nikud /
  te'amim (vocalized search). The paired-reading reduction `(X) [Y]` -> Y
  is a host text helper (`se_reduce_paired_readings`). FtsLib's syntax
  parser lives in the test-only crate `test-support/ftslib-syntax`
  (`tokenize_query`, `quoted_phrases`, `terms(q)`), and in the C# demo's
  `Host/FtsQuerySyntax.cs`.
- **User regex queries `/.../`** (`user_regex.rs`, Otzaria's
  `user_regex.rs` `parse` / `fold_pattern` / `prepare_term_part` and its
  `term_automaton`; the app decides a regex and its kind (ABI 48: the
  `user_regex` option and `se_user_regex_kind` are gone) and sends one
  `regex` word per word, or `line_regex` for the line kind, always the BARE
  pattern: the `/.../` slashes are the app's syntax, the app strips them and
  the engine never sees, checks or adds a slash (ABI 66; Otzaria's
  `parse_user_regex` is available to it as the text helper
  `user_regex_plan` on the bare pattern); not in C# (the C# package supports only what KitveiHakodesh's UI uses, so it has none)):
  - Detected when the trimmed query is longer than 2 chars, starts and ends
    with `/` and has no slash next to a space between the outer slashes
    (`/a/ /b/` is two words). The whole query is the regex, on its own:
    word options, distance, negative query and phrase alternatives do not
    apply (as Otzaria). An invalid pattern (syntax, over 300 chars, only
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
  - A regex word is just a per-word flag + an FST walk (bare pattern; the
    slashes are the app's syntax). The engine hardcodes NO proximity or order
    for regex words: several are AND-ed like plain words and only the search's
    proximity options place them, set by the app if it wants (an app that
    wants Otzaria's adjacent ordered `Sequence` sets an ordered proximity with
    gaps 0; `USAGE-CAPABILITIES-API.md` appendix E). Otzaria's book-view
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
    `[ ,]`, an edge `^` / `$`, inner anchors or `\b`, a wildcard-only word among several) is
    NOT a library search (ABI 45): `search` / `se_search` fail with an unsupported error
    naming the line regex. It runs in one book's text, the book view: Otzaria's
    `prepareUserRegexMatcher` / `find_matches` (`otzaria-compat/src/text/api.rs`
    `UserRegexMatcher`, C ABI `se_matcher_open` kind `user_regex`), ported as Otzaria does
    it (`hebrew-fts/src/line_regex.rs`: `LinePlan`, `LineView`). The app tells the
    user before searching. Why: Otzaria's library
    path counted unverified candidates in its totals and its full scan returned nothing; no
    host but our Dart demo fed it (KitveiHakodesh and C# never use it), so the candidate /
    full-scan feed (`seforim-engine/src/line_search.rs`, `se_search_line_*`) was removed.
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

### seforim-engine / engine-ffi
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
  `se_index_wait_background_merge`, `se_index_stop_background_merge` (ABI 9); C#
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
  200 MB, a plain one-segment merge 198 MB (before this fix the re-sort's merge took
  794 MB: whole fast-field columns and the new positions held at once, 16-24 bytes per
  line in the plan, unbounded per-term buffers); time 1.91 min with the sidecar (was
  1.46-1.77 min). The FM sidecar rebuild after it peaked at 770 MB, the same as a build's
  sidecar step; since issue #20 it peaks at 123 MB (see FM-index sidecar). Tests: `seforim-engine/src/resort.rs`,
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
  mapping, the compiled user-regex words, the line-search flag cache, the
  vector store mapping and the reader's segment readers (a fresh snapshot).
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
  come back (an empty set = no hits). The Dart demo's `--book` also adds
  each matched book's virtual notes book (host-side; the engine knows
  nothing of notes). Checked per doc on the `book_id` fast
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
  `tools/parity/substring_fixture.py` (a 3,200-line fixture: acronyms, nikud,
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
    the hosts (C ABI 44): the engine stores the u64 scope key a host gives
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
    (C ABI 49): each `put_document` line carries `scope_key` = the index,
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
  (`dart/seforim_search/lib/src/async_search.dart`): a worker isolate that opens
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
    doubling to 65536) and sent in the search's order as each chunk is done;
    a catalog-order search of the position-sorted index reads them straight
    from the query's scorer, any other order collects and sorts first, then
    streams the decision. Rust `LineIndex::search_streaming` /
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
    cut-off: 32 KiB of text. Positions reads use the same pool. The old per-call
    thread spawn cost about 1 ms a batch (16 short lines: 0.04 ms, 32: 1.1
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
    Each demo parses its own syntax: the C# demo's `Host/FtsQuerySyntax.cs` (a port of `terms(q)`:
    `-`, `"..."`, `|`, `%`, `~N`, `*`, `?`, `>N`, FtsLib's `^`; used by `TantivySeforimIndex`; the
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
  `Levenshtein.Distance` and FM `FindFuzzy` were changed to the same rule,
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
    until the sidecar is rebuilt; this and the build error change bumped the C ABI to 5.
    The reason is read with `LineIndex::fm_sidecar_problem` (C ABI
    `se_index_fm_sidecar_problem`, C# `SeforimIndex.FmSidecarProblem`, Dart
    `fmSidecarProblem`; ABI 6). A broken file is remembered by its size and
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
    `fmAutoRepair` / `fmSidecarRebuilding`; ABI 7). The rebuild thread is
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
  (issue #10): the Dart `LexicalDictionary` (`dart/seforim_search/lib/src/db/lexical_dictionary.dart`, over the host's SQL connection;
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
  process is seen after `se_index_reload` (C# `Reload()`, Dart `reload()`) or a reopen.
- **Search before the commit (refresh, C ABI 41):** `se_writer_refresh` (Rust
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

### C# demo (`csharp/SeforimSearch.Demo`)
- **Layout:** the demo uses the engine package directly; its host logic (ported from
  KitveiHakodesh Core / FtsLib) is in `csharp/SeforimSearch.Demo/Host`, and its seforim.db
  reads in `csharp/SeforimSearch.SeforimDb` (`SeforimDbSqliteDataSource(dbPath)`: pooled
  `SeforimDbFtsCorpus` leases with line texts in catalog order, per-book reads + content
  hashes for updates, snippet texts with neighbours, placements, catalog order, book
  position ranges, footnotes as virtual ids; unreadable rows are reported to
  `SeforimDbFtsUnreadableRows.Current`; `SeforimDbSqliteRelatedFormLexicon(path)` /
  `.FindNextToApp()` for the related-forms artifact). The former FtsLib-shaped facade
  project (`SeforimSearch.FtsFacade`) is gone: KitveiHakodesh runs on the engine through
  its own drop-in (`FtsLib.Tantivy`).
- **Scope: what KitveiHakodesh's UI uses, nothing more** (user's rule, 2026-11-16): the C#
  package and demo carry Core's FTS operations only (search, stream, snippet texts,
  status, progress, reset, lines / in-book search, index build / update). Semantic search,
  vector sets (open, map, install, verify, download) and the Meivin query model are NOT on
  the C# side (the user index set is: user's request for KitveiHakodesh's folder indexes, issue #44); the C ABI keeps them for Dart (`NativeAbi.Expected` still
  equals `SE_ABI_VERSION`). Nor are user regex `/.../` (incl. the line kind), the engine's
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
  plan on `TantivySeforimIndex.FindSubstringCandidates`, = FtsLib's, over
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
  (`TantivySeforimIndex.ApplyKetivMarkers`); a reset waits for one-shot
  searches in flight (and refuses new ones) before it closes the engine,
  where Core closes it under them.
  Selftest: substring find, coordinator lifecycle, related forms, `^`.
- **DB code** (`csharp/SeforimSearch.SeforimDb`), copied from KitveiHakodesh Core with namespace renames only:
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
  - index with positions: `TantivySeforimIndex.Search` asks for word-level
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
  `TantivySeforimIndex` (`Search`, `LocateSnippetWindow`, resumable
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
- **Dart demo** (`dart/otzaria_demo`) does the same: no widening; short rows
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

Full comparison on any machine (index builds, parity, speed, Otzaria hit counts, report) with one command: [tools/bench/README.md](tools/bench/README.md) (`tools/bench/run-all.sh`). Its small result files are committed in [bench-results/](bench-results/README.md); `python -I -X utf8 tools/report/specs_report.py` (no argument) regenerates the specs docs from them.

On GitHub Actions: the manual workflow [fullrun](.github/workflows/fullrun.yml) (`gh workflow run fullrun.yml`) runs the full-DB correctness checks through `run-all.sh`: seforim.db from a pinned Otzaria release (input `db_tag`, cached), our positions / no-positions, FtsLib and Otzaria index builds, the FtsLib parity sets (fail on a regression: no positions any difference, positions hit set and order), the Otzaria hit-count comparison and the full-DB cross-line + sameSection check (`tools/bench/verify_xl_ss.py`). Speed stays local; times the workflow prints are not representative. Per search type speed, ours (positions + keep marks) vs Otzaria in one job: the manual workflow [typespeed](.github/workflows/typespeed.yml) (`tools/bench/typespeed.py`, queries `tools/bench/typespeed-queries.json`; results in `bench-results/typespeed/`). One artifact `fullrun-report` holds every log, every parity diff in full, the hit-count table, the verification output, the build reports, the regenerated specs and `summary.json`: `gh run download <run id> -n fullrun-report`.

- `SeforimSearch.Demo build` prints progress, then each stage's time
  (indexing, merge into one segment, FM-index sidecar), the total, and the
  index size in total and per file type.
- `python -I tools/report/search_report.py <demo exe> <index> <queries> <out> [--runs N]`
  runs every query with the engine's stage timing on and writes
  `search-report.md`: per query the engine hits and the time of each stage
  (query weight; FST walks / FM lookups + hit collection; host text fetch +
  snippet locate + seeded short-row context), time to the first batch, total, and exit code. Every run's full
  log is kept next to the report. `--runs N` adds one warm-up run, then
  reports each stage as the median of N runs (every run in `search-<n>.log`).
- Load mode (issue #31): `python -I tools/report/search_report.py <demo exe> <index> <queries> <out>
  --load N [--db <seforim.db>] [--rounds R] [--commit-every MS] [--update-lines K]` copies the
  index to `<out>/load-index`, runs `SeforimSearch.Demo load` (N concurrent searcher threads, each
  running every query R times through the streaming path, while one writer re-indexes K lines,
  delete + add of the same documents, and commits every MS ms; defaults 3 / 1000 / 100), and writes
  `load-report.md` / `.json` (per query first-batch and total p50 / p95 / max, hit counts stable;
  commit latency p50 / p95 / max) plus the full `load.log`. In the full benchmark it is the `load`
  step (`LOAD_*` in `tools/bench/bench.env`); its section in FTS-SPECS-AND-COMPARISONS.md says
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
- Quotes as the walks read them (Otzaria's QuoteTransparent; our terms keep
  quotes): a quote-free word finds the quoted token, a typed quote needs it
  unless ignore-quotes; the same in both engines (tested on both sides).

Speed (`cargo run --release -p hebrew-fts --example find_all_bench`, a
1,048,579-unit book-like page: vocalized words, tags, entities, quotes;
one call per page, best of 30; this machine was shared with other builds,
so absolute numbers are noisy, ratios hold): one word (20,311 matches): Rust 33.6 ms; from Dart through FFI 47.0 ms, the
same page with Otzaria's Dart literal-regex approach (letters with optional
marks and inline tags, word-boundary lookarounds; ported as a scratch
benchmark) 77.9 ms in that run (74 ms vs 199 ms in a busier run); from C#
54 ms (.NET 10) / 61 ms (.NET Framework 4.8), encode + FFI + copy
included. Two-word phrase: Rust 49 ms. Issue #23's own figures (another
machine): Dart 22.9 ms, the old Rust prepared matcher 62.5 ms. The default
best-window locate is unchanged (`locate_bench` before/after, alternated:
full locate 38.7 vs 39.0 µs per 2.2 KB line, within noise).

## Autocomplete (Rust only so far)

`LineIndex::completion` (`seforim-engine/src/complete.rs`): the words that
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
counts right and wrong suggestions (`tools/bench/completion_bench.py`).

## Snippet-locate speed

The host loop that reads every hit spends most of its engine time locating
snippets. Measured single-thread on 2.2 KB HTML lines
(`cargo run --release -p hebrew-fts --example locate_bench`): the scanner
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

Measured (`cargo run --release -p seforim-engine --example positions_bench`,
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
page (hit 100 000) is there at once. When nothing is left to check (one
word, a plain AND, spans already on positions) no position is read: the
hits pass as they come. The hits are streamed (see "Cancellation and
streaming"). Code: `seforim-engine/src/stream.rs`.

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
With the option on, every hit's positions are read during the search (also
for queries that otherwise need none: one word, a plain AND). A cross-line
pair has no descriptor (`WordWindow::NONE`, most pairs are decided from the
per-line bitmaps): finishing locates it from its two lines. A text that
disagrees with the positions (the line changed since indexing) finishes as
no snippet. Off (default): nothing kept, nothing costs.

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

Cross-line matching on an index with positions decides every candidate pair
on the joined positions (`cross_line.rs`: `L` up to its last content word,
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

## Otzaria's text and query helpers (otzaria_search_engine 7.2.0)

The search helpers an Otzaria host took from its old engine, `otzaria_search_engine` 7.2.0
(the version the app's `pubspec.lock` pins), built into this engine so the app can drop
the old package. Results are byte-identical to the old engine's (golden tests below).

- **Query helpers**: `sanitizeQuery`, `splitQueryWords`, `queryWordSpans` (the words
  per-word options are keyed by, with their UTF-16 source ranges; a paired reading gives
  its second reading only).
- **Display highlight**: `generateHighlightPattern` (advanced search: distance, per-pair
  spacing, alternative words, per-word options, any order) and
  `generateSmartHighlightPattern` (smart search, exact / fuzzy), each with its prepared
  matcher (`findMatches`, `findWordMatches`, `allowsCrossLine`; displayed HTML in, UTF-16
  ranges out), and `generateLiteralHighlightPattern` (the literal in-book search regex).
- **Index highlight**: `generateIndexHighlightPattern`, `generateIndexFuzzyHighlightPattern`
  and `generateIndexSmartHighlightPattern` (an opened book painted with exactly the index
  terms the search matched). The old engine scanned its own dictionary for each word's
  terms; here the terms come from this engine's search, which hands its walks' matched
  terms back per query word (Dart `SearchSession.groupTerms`, C# `SearchSession.GetGroupTerms`, C ABI `se_search_group_terms`:
  the `MatchedTermsSink` sets, aligned with the request's groups), and the pattern is
  built from them by Otzaria's own code (`build_display_highlight_from_terms`,
  `smart_query::display_pattern`). The host gives: advanced = each word's group terms;
  fuzzy = each token's (`fuzzyIndexHighlightTokens`) terms from a fuzzy search of the
  token at the request's distance plus its dictionary forms (none at distance 0); smart =
  the same per word of `smartIndexHighlightWords`. The engine adds the token and its
  quote-free form, and reads every term as Otzaria's plain `text` field holds it (a
  keep-marks index's marks dropped).
- **User regex in a book**: `parseUserRegex` (kind, folded pattern, words) and
  `prepareUserRegexMatcher` (its matches in displayed text), both on the bare
  pattern (ABI 66, JSON field `pattern`): the app strips its `/.../`. Built on this engine's own
  port of Otzaria's user regex (`user_regex::parse` / `parse_line`, `line_regex`), with
  `user_regex::plan` added for the classification. The app's in-book regex search
  (`searchUserRegexInContent`) and its PDF regex pattern are app code over this matcher.
- **Book stamps**: `textHash` of a text (`contentFingerprint` / `contentFingerprintBytes`,
  already in the Dart package), `contentHash` (`bookFingerprint`) and `metadataHash`
  (`bookMetadataFingerprint`) as pure Dart FNV-1a 64; the `textHash` of a library book
  (`libraryBookContentFingerprint`) as `SeforimSqlDb.bookContentFingerprint(bookId,
  dbTitle:, withNotes:)`: the host reads the rows and `line_note` rows exactly as the old
  engine did (title check, `lineIndex, id` order, TEXT bytes as stored, frames decoded,
  NULL empty) and the engine assembles and hashes the text (`line_note` bodies put back,
  `data:` URIs of 64+ chars dropped, a leading BOM skipped only with a data URI), so
  existing index stamps stay valid.

Layers: Rust `otzaria_compat::text` (`sanitize_query`, `split_query_words`,
`query_word_spans`, `literal_highlight_pattern`, `highlight_pattern`,
`smart_highlight_pattern`, `index_highlight_pattern`, `fuzzy_index_highlight_pattern`,
`smart_index_highlight_pattern`, `UserRegexMatcher`, `book_content_fingerprint`); C ABI
`se_text_helper` (JSON op: `sanitize_query`, `split_query_words`, `query_word_spans`,
`literal_highlight_pattern`, `user_regex_plan`, `fuzzy_index_highlight_tokens`,
`smart_index_highlight_words`), `se_matcher_open` / `se_matcher_find` / `se_matcher_free`
(kinds `highlight`, `smart`, `user_regex`, `index_highlight`, `index_fuzzy`,
`index_smart`), `se_search_group_terms`, `se_book_content_fingerprint`;
Dart `package:seforim_search` with the old package's names (`otzaria_text.dart`). Not in C#
(KitveiHakodesh uses none of them).

Not ported, with the existing engine path that serves it:
- `searchUserRegexStream` (the old index's `/.../` search): this engine's own search runs
  `/.../` queries (term kinds as walks), streamed; the line kind runs only in a book's
  text (`UserRegexMatcher`), library search rejects it.
- User-books / attached-database sources of `libraryBookContentFingerprint`: Otzaria app
  sources; a host opens such a DB with `SeforimSqlDb` and calls the same method
  (`withNotes: false`, as the old engine read them).

Deviations (named):
- The code is ported verbatim into `otzaria-compat/src/text/` (Otzaria's tokenizer core,
  query normalisation, display classes and matcher; MIT, see THIRD-PARTY-NOTICES), not
  rebuilt on this engine's FtsLib scanner: option keys, regex strings and match offsets
  must be the old engine's byte for byte, and the two word models differ in details
  (entities, tags, quotes at edges). `quoted_phrases` is reused from `seforim-vectors`
  (the same code as Otzaria's sidecar).
- `char::is_alphanumeric` is a pinned table (`otzaria/unicode_alnum.rs`): the 7.2.0
  release binary has a newer Unicode than this toolchain (12,833 more letters / digits),
  found by probing its `splitQueryWords` on every code point; the table makes the
  helpers independent of the toolchain. `to_lowercase` still follows the toolchain (no
  difference seen on the goldens).
- Index highlight: the terms are this engine's (its walks, its cap of 2000 shortest
  first, where the old scan kept the first 2048 in dictionary order), so they differ where
  the searches differ: the divine-name placeholder spellings (issue #39) are painted too,
  and the fuzzy terms are Otzaria's own (the engine's default fuzzy rule is Otzaria's
  `QuoteTransparent`: the word as typed, quote included, against a term as written or
  without its quotes). Given the same terms the pattern is the old engine's byte for byte.
- `computeContentFingerprintBytes` and the stamps return a Dart `int` (unsigned 64-bit in
  two's complement, `fingerprintHex` for text) where the old package returned `BigInt`.

Tests: `otzaria-compat/tests/otzaria_helpers.rs` compares every helper with goldens written
by the old engine itself (`tests/fixtures/otzaria_helpers/`: 33 queries incl. paired
readings, quotes, gershayim, marks, entities, digits, divine-name placeholders; 18
highlight cases over all option kinds, distance, spacing, any order, alternatives;
15 user regexes of every kind; matches on 9 texts with markup and marks).
`dart/seforim_search_sqlite/test/otzaria_text_test.dart` checks the Dart API through the
C ABI on the same goldens, the pure stamps, and the library book `textHash` on a small
DB (BOM, data URIs, rows with line breaks, notes with and without `charPos`, a note
inside a row's second line, invalid UTF-8, NULL rows, title check) against the old
engine's output.
`dart/otzaria_demo/test/index_highlight_golden_test.dart` checks the index highlight
patterns end to end: the same 9 texts indexed by this engine (plain and keep-marks), each
case's terms from this engine's search, against `tool/seforim_index_goldens.dart`'s output
of the old engine over its own index of the texts (18 advanced cases, 33 queries x fuzzy
distances 0-2, smart exact and fuzzy 0-2), the two named term differences above set
aside.

## User index: documents outside the library (issue #44)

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
  the user index's commit payload (section `user_docs`), so it lands atomically
  with the lines. All of it is the `user-docs` crate (stage 7).
- **Streamed put** (ABI 55): `begin_document(path, stamp, store_text)` ->
  book id, `add_document_lines(batch)` (indexes and `scope_key` continue over
  the whole document), `end_document()`; the same result as one
  `put_document`, which now runs as begin + lines + end. One open document per
  writer: a begin, put, delete or commit while one is open is an error, lines
  or end without one too; a rollback drops it. C ABI `se_writer_doc_begin` /
  `se_writer_doc_lines` / `se_writer_doc_end`; C# `BeginDocument` /
  `AddDocumentLines` / `EndDocument`, Dart `beginDocument` / `addDocumentLines`
  / `endDocument` (the `ScopeKeys` state carries over between batches).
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
  of a hit). It is derived from the path, so no host or central authority
  chooses it: book `2^62 + n`, line id and position
  `2^62 + (n << 22) + line` (4M lines per document), `n` = 40 bits of a fixed
  hash of the normalized path. A put picks a number free in its own index AND
  in every user index open in the process (a process-wide pool of document
  numbers; it re-hashes with a salt until free), and a re-put of a replaced
  document whose number another path has taken since gets a fresh one, so
  indexes searched together never collide as long as they are open when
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
  regex / cross-line checks without positions, hybrid lexical texts) takes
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
  hybrid BM25 scores over the union too. A user index is never re-sorted (its
  positions are its ids). Semantic search: the vector scan reads the library's
  set only (Otzaria embeds no user document), the hybrid session's lexical
  side reads the union. Cross-line matching covers user documents (a line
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
- **C#** (`SeforimSearch.Engine`, netstandard2.0; plain P/Invoke, own JSON,
  no reflection): `UserSpaceIndex.Create/Open` (+ `.Index` for writers, FM
  sidecar, search alone), `SeforimIndexWriter.PutDocument(path, stamp, lines,
  storeText)` / `DeleteDocuments(paths)`, `UserSpaceIndexSet(indexes)` with
  `Index` (search with `SearchOptions.PathPrefixes` / `Sources`),
  `Documents()`, `LineSources(ids)`, `LineTexts(ids)`; self-test
  `user index set` in the demo.

## Semantic search (issue #18)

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

## Parity with FtsLib (measured)

`tools/parity/` runs KitveiHakodesh Core's own searcher on the installed FtsLib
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

The larger set (`tools/parity/queries-large.txt`, 58 queries: every query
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
named"); the hit-count comparison in FTS-SPECS-AND-COMPARISONS.md classifies
every differing query.
- **Wildcards have no FtsLib limit** (USAGE-CAPABILITIES-API appendix F, the
  user's decision): FtsLib rejected a pattern with fewer than 2 letters or
  more than 4 `?`s and let a `*` match at most 3 characters (leading), 4
  (trailing / internal) or 7 (both ends). Here only the walk cap limits a
  wildcard (default 2000, shortest first), so a one-letter pattern (`a*`)
  or a long star searches where FtsLib skipped the slot or found fewer
  terms: FtsLib parity breaks on purpose for such patterns (identical for
  patterns within FtsLib's limits, unless the cap cuts differently because
  longer forms now compete). Only a pattern with no required letter is
  rejected.
- **Word-tightest window on an index with positions** (issue #21, the
  user's decision): the snippet window (and the occurrence a distance
  filter reads) is the one spanning the fewest word positions, the earliest
  on a tie, decided from the postings during the search; FtsLib picks the
  fewest UTF-16 units. 0.1-3% of the hits show another occurrence than
  FtsLib (measured on full-library samples; a single word: the first
  occurrence instead of the shortest), and in rare lines a distance filter
  passed under the word rule only (full-DB parity 2026-11-13: large 4,
  words 3, rules 3, ketiv 1 of the queries added 1-30 lines, explained by
  `tools/parity/explain_pos_diffs.py`: FtsLib measured the distance only on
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
- **Mark spans can contain tags.** A word that ends at a block tag (heading,
  `<br>`, …) has its mark run up to that tag's `>`, e.g. `בראשית</h1`. This is
  FtsLib's span exactly: its scanner flushes the word at the `>`. Renderers
  must strip tags inside a mark, as the KitveiHakodesh page does.
- **`%word`** uses FtsLib's GrammarExpander tables (34 prefixes / 32
  suffixes). The Otzaria prefix/suffix options are separate walk options.
- **Ketiv/qere expansion** (`expandKetiv`) is replaced by the Otzaria walk
  options (`ktiv_male_haser`). As FtsLib since KitveiHakodesh `71162c83`,
  ketiv also varies a wildcard's literal core (only leading / trailing
  `*`, no `?`) and a `%` word: each variant is expanded like the typed
  pattern and ORed in its slot. The rules are a per-word option,
  `ktiv_rules`: `otzaria` (default, Otzaria's vav / yod rules) or `ftslib`,
  a step-for-step port of FtsLib's `KetivExpander` (`hebrew-fts/src/ftslib_ketiv.rs`:
  preserved suffixes, edge vav / yod consonantal, single deletions, bare
  skeleton, base-3 insertion masks over the first 4 gaps, original-stem
  insertions, cap 40 distinct forms in FtsLib's order), whose forms are the
  walk's core forms. The C# demo sets `ftslib`, so with ketiv
  on its plain, wildcard and `%` words take exactly FtsLib's variants; a test
  checks the port against output generated by running FtsLib's own code.
  Parity set: `tools/parity/queries-ketiv.txt` with `--ketiv` on both dumpers.
- **Order and distance:** results are in catalog order, as FtsLib (the
  default; Otzaria's relevance and generation orders are options). Word
  distance is checked from the line text, so an index without positions works.
- **Doc order = catalog order** (index format `tantivy11`): the index is
  created sorted by the `position` fast field (tantivy's `sort_by_field`,
  recorded in `meta.json`), so every segment is written in position order
  and the merge keeps it; the merged single segment's doc ids ARE the
  catalog order. `LineIndex::catalog_ordered` is true for such an index with
  one segment, and the search then skips its sort of all hits (catalog
  order, no cross-line hits). An update (delete + add) adds a segment: the
  flag is off and the sort runs until the next `merge_all`; deletes alone
  keep it. Older indexes (no sort setting) always sort. Build cost on a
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

## Open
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

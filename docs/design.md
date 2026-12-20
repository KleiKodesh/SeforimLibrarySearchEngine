# Design rules and the capabilities split

[Back to README](../README.md)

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
payload wrapper) does not open (re-putting into it would duplicate its lines), nor does any index
whose format / schema spec this engine does not read (spec missing or not matching, tantivy's
incompatible format): a typed error, `seforim_engine::Error::NeedsRebuild` (`ErrorKind`), read by hosts
as `se_last_error_code() == 4` (ABI 67; 0 none, 1 other, 2 cancelled, 3 stale resume, 4 needs rebuild;
an IO error, a lock or a damaged file is 1), never from the message (which still starts with
`index needs rebuild: `, for display); on it the host deletes the directory, creates the
index fresh and feeds its documents again. The packages do it: Dart
`SeforimIndex.openUserOrRebuild` (and `SearchWorker.openUserIndex` / `SeforimLibrary.openUserIndex`,
which return `true` when they rebuilt; `SeforimEngineException.code` = `SeforimErrorCode.needsRebuild`,
`isIndexNeedsRebuild`; `SeforimIndexBuilder.status` maps it to `outdated` (reason `format`), any other
open error to `unreadable`), C# `UserSpaceIndex.OpenOrRebuild(dir, options, out rebuilt)`
(`SeforimEngineException.Code` = `SeforimErrorCode.NeedsRebuild`, `.NeedsRebuild`).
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

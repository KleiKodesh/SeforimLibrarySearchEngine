# Seforim search engine: usage, capabilities, API

This file is the governing design (user, 2026-12-05/07: "usage, capability and api are
paramount"). Every change is checked against it. Open items are the appendices.

## Layers

- **Rust (tantivy / hebrew-fts / seforim-engine) = capabilities only.** No SQLite, no app logic.
- **Dart package / C ABI / C# package = API only.** Thin bindings, no search logic.
- **Dart app (Otzaria) / C# app (KitveiHakodesh) = usage only.** UI, seforim.db reads,
  dictionaries, grouping, display.

Rules:
- A search capability is built in Rust. A host never fakes one with several calls.
- The engine takes flags, not syntax. The app's UI parses its syntax into flags (appendix H).

## Usage

### Search flags

The engine takes words + flags, never a syntax string. The app's UI parses whatever syntax
it shows the user (e.g. FtsLib's) into these flags (appendix H, done: ABI 48).

Per word:
- **Prefix / suffix / infix walk**: `advanced_prefixes`, `advanced_suffixes`,
  `part_of_word`: up to N Hebrew letters (and quotes) added (prefix 5 for a short word,
  else 3; suffix 7 or 5; part of word 3 or 2; `*_max_letters` override), not any letters. Word start uses the FST; word end / inside uses the FM index (the FST
  cannot start from the middle of a word).
- **Optional / any single letter**: `wildcard` (a `*` / `?` pattern; flag since ABI 47).
- **Fuzzy**: `fuzzy_distance` 0..2 = number of typos; two swapped letters = one typo. Goes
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

### UI syntax (parsed by the app into flags)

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

### Regex

User regex = a flag on the word (`regex`, the pattern) or the search's `line_regex`; the app decides which. The engine takes the BARE pattern everywhere (search flags, `user_regex_plan`, the `user_regex` matcher): `/.../` is the app's syntax, the app detects and strips it (ABI 66). Two uses:
- **By word** (`/abc.*/`): FST walk with the regex automaton, plus our walk-time cap and
  matched-words sink. Several words = each its own walk; distance between them = the
  distance flag. A regex word is just a flag + an FST walk: NO proximity or order is
  hardcoded; the app sets the proximity options if it wants (Otzaria's adjacent ordered
  Sequence = an ordered proximity with gaps 0; appendix E).
- **On the line** (crosses spaces, `^` / `$`, `\b`): the index finds likely lines from the
  pattern's fixed words, the regex checks each line's text. For the book view only; today
  also reachable from library search, needs an audit (appendix D).

### Wildcard limits (FtsLib)

Done (appendix F): no FtsLib limit; any letter count, `*` unbounded, any number of `?`. The walk
cap is the only limit; only a pattern with no required letter is rejected.

### Walk cap

- FST and FM walks stop at 2000 words; the app can change it (0 = no cap).
- Capped inside the walk, by relevance: the words closest to the typed word are kept, per
  walk kind (appendix G, done).
- The typed word itself is always kept.
- One cap for the whole index: results don't depend on how the index is split.

### Prefix / suffix / infix flags

Per word, each on its own, any mix:
- Grammatical prefix: Hebrew `grammar_prefixes`, Aramaic `aramaic_prefixes`.
- Grammatical suffix: Hebrew `grammar_suffixes`, Aramaic `aramaic_suffixes`.
- Prefix letters: `advanced_prefixes`; suffix letters: `advanced_suffixes` (up to N Hebrew
  letters and quotes, see above; not any letters). This Otzaria-style edge-star mapping is a
  different capability from an FtsLib `*` `wildcard` (any characters, unlimited since
  appendix F, only the walk cap): two capabilities, each app picks which its `*` means.
- Infix / part of word: `part_of_word`.

### Expanders

- **Divine names**: always on; one spelling also finds the others. Audit vs KitveiHakodesh
  (appendix C).
- **Ktiv expander**: male / haser spellings, built into the FST / FM walk, no extra pass.
- **Dictionary expander**: the app's dictionary gives other words, searched as or-words with
  all the typed word's flags (inflections, synonyms, Aramaic translation, acronyms).
  Dictionaries live in the app; the engine only gets the words.
- Open decision: expand before the walk (today; cost stays small) or after (looks up every
  found word, blows up). Recommendation: before; if wanted, expand only the top few (e.g. 20).

### Search scopes and filters

Only in chosen books; word distance; in order; Otzaria proximity; cross-line; same section
(and "not in the same section").

### Results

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

### Index

- Built on the user's machine; the app feeds it the lines.
- With or without positions; keep-marks flavour optional.
- Only what search needs, no text (text stays in seforim.db).
- Update one book without a rebuild.
- User index: the user's own documents outside the library.
- Streamed document put (ABI 55, `se_writer_doc_begin` / `_lines` / `_end`, C# `BeginDocument` /
  `AddDocumentLines` / `EndDocument`, Dart `beginDocument` / `addDocumentLines` / `endDocument`): a
  document's lines fed in batches, same result as one put; one open document per writer.

### Semantic

Search by meaning with Otzaria's vector set (Dart / C ABI); can mix with normal search. The app turns the
query into a vector.

A Lucene int8 vector index (Pardes's `pardes.vec.lucene`) is searched as Lucene 10.5 searches it
(`se_knn_*`, C# `VectorKnnIndex`, ABI 53): HNSW k-NN per field, book filter (exact pass for small
filters), results identical to Lucene's; the host names the fields, embeds the query and does any
fusion with normal search. Open: the Dart binding of `se_knn_*`.

## API

- **C ABI**: `seforim_search_native` dll / so / dylib, JSON (or MessagePack). Every binding
  checks the ABI version.
- **Dart package**: everything in the C ABI.
- **C# package** (net10 + net48): only what KitveiHakodesh uses; FtsLib's shape; reads
  seforim.db through the app's own SQLite.
- **Web**: through a server.

## Simple C ABI

ABI 74 (`engine-ffi/src/api.rs`, built on the same Rust internals as the older per-function
exports, which stay until the hosts are ported, then go in one ABI bump). Opaque `u64`
handles; every call returns `i32` (0 ok, -1 error); `se_error(out)` gives `{code, cancelled,
message}` (codes as `se_last_error_code`). Results are `SeBytes {ptr, len}`, freed with
`se_free`.

**Wire format, both kept:** control data (requests, replies, errors, the batch's counts block)
is JSON (default; Otzaria) or MessagePack (`se_set_wire_format(1)`, process-wide; KitveiHakodesh),
named maps with the same keys. Each request is decoded ONCE straight into its Rust type and each
reply encoded straight from its Rust value: no JSON inside MessagePack, no conversion between the
formats, nothing parsed twice (a search request, whose type depends on its `terms` key, is read
once into an in-memory tree and built from it). Hot paths are binary in both modes.

| call | what |
|---|---|
| `se_about(out)` | `{abi, engine, wire}` |
| `se_open(path, opts, out_h)` | `{kind: lines\|user\|documents, create, schema, fm_auto_repair}` |
| `se_close(h)` | any handle (index, writer, session, matches, completion, matcher, progress, cancel) |
| `se_call(h, req, out)` | `{op, ...}`; `h` = 0 for stateless ops |
| `se_search_open(h, req, cancel, out_s)` | `{search, fields, first_page}`: one pass, counts + first page before it returns |
| `se_next(s, max_hits, out)` | the next hits, binary batch (below); blocks until `max_hits` more or complete |
| `se_session_info(s, out)` | `{counts, info, group_terms, hits_in, complete, cursor, count_needs_text}` |
| `se_session_call(s, req, out)` | session ops (close with `se_close`) |
| `se_cancel_new(out_c)`, `se_cancel(c)`, `se_cancel_free(c)` | cancel tokens, any thread |
| `se_writer_new(h, opts, out_w)` | `{auto, heap_bytes, threads, low_priority}` (documents: `{heap_bytes, threads}`) |
| `se_writer_feed(w, kind, bytes, len)` | 1 lines (wire format), 2 packed lines (u64 count + 48-byte `SeLineRecord`s + texts), 3 documents (wire format), 4 documents binary batch |
| `se_writer_op(w, req, out)` | `delete`, `delete_book`, `refresh`, `rollback`, `merge` (documents), `scope_of`, `scope_before`, `memory_budget`, `chunk_keys`, `put_document`, `doc_begin`, `doc_lines`, `doc_end`, `delete_documents` |
| `se_writer_save(w, mode, opts, cancel, out)` | 0 commit `{payload}`, 1 merge and close, 2 re-sort and close `{books, progress}` |

`se_call` ops. Stateless: `exists`, `user_id_base`, `reduce_paired_readings`,
`find_all_matches` (binary), `progress_new`, `matcher_open`, `sanitize_query`,
`user_regex_plan`, `book_content_fingerprint`, `thread_background {on}` (the calling
thread into / out of the OS background mode for a build, as the old
`se_thread_background_begin` / `_end`: nesting-safe, pair on the same thread). Rows of
`book_content_fingerprint` and writer `chunk_keys` are raw content AS STORED (bytes, not
necessarily UTF-8): a text string, a MessagePack `bin`, or in JSON `{"base64": "..."}`;
decoded once in the engine (ABI 75). Line / user index: `info`, `num_lines`,
`reload`, `release_memory`, `order_stamp`, `merge_start`, `merge_state`, `merge_wait`,
`merge_stop`, `fm_build`, `fm_status`, `fm_auto_repair`, `scope_of`, `scope_before`,
`line_hashes` (binary u64), `line_texts`, `line_sources`, `documents`, `attach_users`,
`completion_open`. Completion (a session handle, as KitveiHakodesh uses it): `set_text`,
`add_texts`, `next`. Matcher: `find`. Progress: `get`. Documents index: `info`, `reload`,
`terms`, `search` (-> a matches handle). Matches, binary: `addresses` (u64), `scores` (f32),
`numbers {column}` (u32 count per match, u64 values), `blobs {column}` (u32 count per match,
u32 length per value, bytes), `positions {term}` (u32 counts, u32 values), `presence` /
`flags` (u32 words per match, u64 words); `count`, `document {address}`.

Session ops. Binary: `page {offset, count, fields}` (a batch, cursor unmoved), `windows`
(3 x u32 per hit), `scores` (f32), `locate {texts}`, `locate_lines {hits}`, `locate_pairs
{items}`, `finish_windows {items}` (the u32 snippet output of `se_search_locate_*`),
`hit_positions {line_ids}`. Wire format: `pull`, `set_match_mode`, `take_new_terms`,
`group_terms`, `counts`, `info`, `count_needs_text`, `count_batch`, `count_batch_pairs`.

**Hit batch** (`se_next`, `page`), little-endian: header of 48 bytes = u32 magic `0x31424553`
("SEB1"), u16 header size (48), u16 flags (1 DONE: no hit after this batch, 2 COUNTS_CHANGED,
4 TERMS_CHANGED, 8 COUNTS_EXACT, 16 COMPLETE: every hit taken in), u32 n hits, u32 field mask,
u64 index of the first hit, u64 hits taken in so far, u64 counts total, u32 J = trailing
block length, u32 reserved. Then one array per mask bit in bit order, each zero-padded to 8
bytes: 1 position u64, 2 line id u64, 4 book id u64, 8 next line id u64 (`u64::MAX` none),
16 score f32 (NaN: no scores), 32 window 3 x u32 (matcher, left, right; `u32::MAX` x3 none;
needs `word_windows`). Then J bytes: the counts `{total, books, validated, exact}` in the wire
format, present when COUNTS_CHANGED. Every hit is kept and streamed; counts come from the
same pass and never shrink; a cancel ends the next call with code 2.

## Host usage (not engine)

Reading seforim.db (texts, TOC, neighbour lines, line index); dictionaries and their UI;
grouping, sorting by word distance for display, highlighting; downloads, settings, UI trees.

## Notes

- One walk, two outputs: a bitset of lines with any matched word (the hits) + the list of
  matched words (`MatchedTermsSink`). The word list says which postings to read for positions
  and what to highlight. Two paths today:
  1. Stream (`stream.rs` -> `positioned.rs` occurrences): reads positions only for candidate
     lines, per listed word, per chunk.
  2. SpanQuery: each slot opens every listed word's postings and merges them line by line
     (cost grows with the word count). Used for per-pair distance (proximity, gaps;
     positions index only), phrase alternatives and negatives with a distance.
  To check: whether SpanQuery should use the stream's way (measure first).

## Appendix A: fuzzy through the FST (done 2026-12-07)

- Fuzzy `~` uses the FST walk (tantivy Levenshtein DFA) by default
  (`seforim-engine/src/search.rs` `fuzzy_through_fm()` returns false);
  `SEFORIM_FUZZY_PATH=fm` forces the FM sidecar for A/B runs. The FM sidecar serves
  `*suffix` / `*infix*`. Unit tests keep the FM path as their default so
  `fm_sidecar_equals_the_walk` still compares both paths.
- Cost: typespeed run 46339044079 (distance 2, medium word): FM 43 ms, walk 77 ms.

## Appendix B: word distance syntax

- Change: the user types the distance per pair: `a >N b` (b within N words of a; 0 =
  adjacent). `a >1 b >5 c`; no `>N` = no limit; each word keeps its own syntax.
- Today: the engine has it (`options.rs` `ProximitySpec`, gaps per pair, `any_order`); the
  parser has no `>` operator (it is a separator).
- How (with appendix H: in the app's parser): `>N` between two words -> gap N; pairs without
  it no limit; syntax wins over flags; errors for `>N` at start / end, `>` without a number,
  `>N >M`; a negative word takes no gap. Tests: `a >1 b`, `a >1 b >5 c`, `a b >2 c`, `>3 a`,
  `a >x b`, mixed with `*` / `~`.
- Decided (2026-12-07, appendix H step 1): flag `gap_to_next` = up to N words BETWEEN this
  word and the next, in typed order (0 = adjacent). When any word sets it, all words keep
  their typed order; a pair without it has no word limit (`ProximitySpec::NO_LIMIT` =
  u32::MAX in the ordered gaps). Any order (`a <>2 b`) stays open.

## Appendix C: divine names audit (done 2026-12-07)

- Result: `hebrew-fts/src/divine_names.rs` equals KitveiHakodesh's FtsLib `Search/DivineNames.cs`
  byte for byte (compared by escapes): prefixes (7, up to 2), the tetragrammaton forms (4),
  the Elohim rule and its 10 suffixes, the 3 excluded (prefix, form) pairs. Nothing missing,
  extra or in another class; issue #39's approved / excluded / not-built classes hold in both.
- One behaviour difference (ours broader): a vocalized word also gets its alternatives with
  its marks carried over; FtsLib compares the plain string. KitveiHakodesh has no other
  search-side mapping (the Vue read-aloud names and Core's patch tables are not search).

## Appendix D: line regex, book view only

**Done (2026-12-07, ABI 45).** Library search rejects the line kind (`Error::Unsupported`,
`seforim-engine/src/search.rs`); the candidate / full-scan feed is gone (`line_search.rs`,
`se_search_line_status` / `_match_batch` / `_scan_batch`, `se_search_copy_line_hits`, Dart
`lineRegex` / `lineMatchBatch` / `lineScanBatch` / `lineHits`). Book view keeps it
(`otzaria-compat/src/text/api.rs` `UserRegexMatcher`); `se_user_regex_kind` said `"line"` (removed
in ABI 48: the app decides the kind). Otzaria's library path was wrong (totals counted unverified candidates, the full
scan returned 0); KitveiHakodesh and C# never used it. docs/hebrew-fts.md "User regex" says where.


## Appendix E: multi-word regex

**Done (2026-12-07, ABI 46).** A user regex of several words (`/abc de.*/`) is no longer
Otzaria's Sequence: each word is its own regex word walk (walk-time cap, matched-words sink,
shortest first), AND-ed like plain words, in any order; distance and order come only from
`max_word_distance` / `require_ordered` / `proximity` (`seforim-engine/src/options.rs`).
`se_user_regex_kind` returned `"words"` (was `"sequence"`; removed in ABI 48). Nothing about
proximity or order is hardcoded for regex words: an app that wants Otzaria's Sequence sets an
ordered proximity with gaps 0 itself; the book-view `UserRegexMatcher` and `user_regex_plan` keep Otzaria's kinds. Tests:
`user_regex_queries_walk_the_dictionary` (both flavours), Dart user regex test.

## Appendix F: drop the wildcard limits

**Done (2026-12-07).** `wildcard.rs` has no anchor / `?` / `*` limit (`?` is an optional token
in the automaton, no variant expansion); `WildcardRejected::NoLetters` only for a pattern with
no required letter; FM serves a one-letter core and equals the walk (`fm_sidecar_equals_the_walk`
covers one-letter cores at the cap's cut); docs/differences-from-ftslib-otzaria.md names the break.

- Drop: at least 2 letters; `*` limits 3 / 4 / 7; at most 4 `?`. The walk cap is the only
  limit.
- Today: `hebrew-fts/src/wildcard.rs` (`MIN_ANCHOR_LENGTH`, the `*` budget,
  `WildcardRejected`); check `seforim-engine/src/fm_expand.rs` for the same limits.
- How: remove them; verify FM == walk without the budget; update the tests that assert the
  limits; FtsLib parity breaks on purpose (README "differences", compare allows it); measure
  one-letter `a*` / `*a*` with the cap (must stay under a second).

## Appendix G: the cap keeps the most relevant (DONE 2026-12-07)

- Done: tantivy's existing rank hook (`set_expansion_rank`, full walk only on overflow) carries
  a ktiv rank (hebrew-fts `walk.rs` `ktiv_rank`: tier = fewest ktiv changes); fuzzy already
  ranked by distance; wildcard / affix / regex = shortest then doc count; FM `expand_cores` takes
  the walk's rank. Tests: `seforim-engine/src/cap_relevance_tests.rs`. No tantivy change.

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
- Code: tantivy shortest-first capped walk, `hebrew-fts/src/walk.rs`,
  `seforim-engine/src/fm_expand.rs` (same cut order); candidates from all segments merged
  before the cut.
- How: a rank key per kind; fuzzy walks distance 0, then 1, then 2; FM uses the same key;
  tests per kind on a tiny index with a small cap (e.g. 5), asserting kept and cut words;
  FM vs walk at the cut; walk time stays under a second.

## Appendix H: flags, not syntax

- Change: the engine takes flags per word; it does not parse query syntax. The app's UI
  parses `*`, `?`, `~1`, `%`, `>N`, `-`, `|`, `/regex/` into flags. One thing, one way (today
  `*word` and `advanced_prefixes` are two ways with different limits).
- Was: the engine parsed syntax (`hebrew-fts/src/query_parser.rs`, `user_regex.rs`);
  flags in `seforim-engine/src/options.rs`. KitveiHakodesh sent an FtsLib-syntax string.
- How: list every syntax item and its flag; add missing flags to `WordOptions` (wildcard
  pattern, optional letter, fuzzy distance, gap to next word, exclude); the query = a list
  of words + flags; remove the syntax parser from the engine API, no parser helper in the
  library; each app's UI parses its own syntax; C ABI / Dart / C# JSON shape changes -> ABI
  bump; README: API = flags only.
- Decided (user, 2026-12-05): the library exposes flags only; parsing is fully the app's.
- Progress: step 1 of 5 done (2026-12-07, ABI 47, additive): `SearchOptions.terms`
  (`WordSpec` = text + flags: `wildcard`, `ftslib_grammar`, `regex`, `exclude`, `phrase`,
  `gap_to_next`, alternatives / forms as words) and `line_regex`, beside the transitional
  `query`; one lowering for both; test-only crate `test-support/ftslib-syntax` (`terms(q)`,
  still on the engine's tokenizer); `tests/terms_equivalence.rs`: every parity query lowers
  alike. Decided (2026-12-07): a host with FtsLib syntax keeps `*word` / `word*` / `*word*`
  as FtsLib wildcards (`terms(q)`, KitveiHakodesh parity); `terms_with_flags` is the
  Otzaria-style mapping to `advanced_prefixes` / `advanced_suffixes` / `part_of_word`. Step 3 done (2026-12-07, no ABI change): the C# / Dart packages take typed `terms` (`WordSpec`); the C# demo parses FtsLib syntax (`Host/FtsQuerySyntax.cs`, selftest: every parity query gives the same hits and matched terms as the query string), the Dart demo builds Otzaria-style terms (`otzaria_query.dart`). The string constructors stay until step 5. Step 2 done (2026-12-07, tests only, no behaviour change): the Rust tests (seforim-engine unit + integration, engine-ffi) search on `terms` from `ftslib-syntax` (`opts(q)` / `opts_plain(q)` = the `query` path without `user_regex`, `negative(q)`, `opts_neg(q, neg)`, `set_word` = a per-word override kept on top of the syntax flags; the engine's unit tests reach it through `src/test_syntax.rs`, words crossing as JSON); per-word `words` / `exclude.query` overrides became flags on the `WordSpec`; FFI test JSON sends `terms`. Step 5 done (2026-12-07, breaking, ABI 48): the library exposes words + flags only. Removed: `SearchOptions.query`, `user_regex`, the `words` index map, `ExcludeOptions.query` / `words`, `PhraseOptions.query` (now `terms`, words), string alternatives / forms in syntax (a string = a plain word), the query-path lowering, `se_user_regex_kind` (the app decides a regex's kind), C# `SearchOptions(string)` / `ExcludeOptions(string)` / `Query`, Dart `SearchOptions(query)` / `userRegex` / `words` / `userRegexKind`. FtsLib's operator parsing (`tokenize_query`, `quoted_phrases`, the fuzzy clamp) moved into `test-support/ftslib-syntax`; the library keeps text normalisation (`hebrew-fts/src/query_terms.rs` `word_terms`), the paired-reading reduction and regex pattern compilation. The hybrid session's lexical side builds words (`semantic.rs`). `tests/terms_equivalence.rs` became `tests/terms_flags.rs` (flag semantics only). Appendix H is done.

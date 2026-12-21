# SeforimdbSerachEngine

Hebrew full-text search over the Otzaria / Zayit `seforim.db`, built on a modified
tantivy, returning **exactly** what KitveiHakodesh's FtsLib returns, plus Otzaria's
search options. Read `README.md` for the architecture; this file is the working
knowledge: rules the user set, how the parts fit, and lessons learned the hard way.

**Purpose:** a new and improved search engine for Otzaria, and one engine that unifies
the search of the KleiKodesh project (KitveiHakodesh, today on FtsLib) with Otzaria,
so both apps share the same engine, index format and results.

**The two main changes** (the reason this engine exists; keep them central):
1. **Custom FST walks**: every search option is an automaton walked over the term
   dictionary, shortest first, capped inside the walk.
2. **Matched FST terms returned with the search** (`MatchedTermsSink`): the hits plus
   the words the walks matched, in one pass, with no separate query.

**Keep this file learning.** When a session teaches something non-obvious (a rule the
user states, a trap hit, a decision made and why), add it to the right section below
in one or two lines. Remove entries that turn out to be wrong.

## The user's rules (stated explicitly, follow them)

**Decisions log: [`docs/decisions.md`](docs/decisions.md)** (newest first). Every agent / session keeps it current: add
new decisions, edit or remove changed ones (no stale entry), in the same commit as the work.

- **ALL SEMANTIC CODE LIVES IN `semantic/`** (user, 2026-12-17): kept apart from the full-text engine so it
  can move to its own repo later (one native DLL still). `semantic/seforim-vectors`, `semantic/otzaria-semantic`
  (moved out of otzaria-compat: chunk columns, resolver, semantic search, hybrid, passage highlights),
  `semantic/supported-models.json` + the daily `model-watch.yml` (issue per unsupported model). New semantic
  code goes there, never into the core crates. The semantic C ABI is `semantic/ffi/` (engine-ffi `#[path]` modules).
  It must also serve Otzaria itself when Otzaria migrates to this engine (user, 2026-12-17): generic API, Dart
  as complete as C#, Otzaria's own flows (catalog model switching, recipes, install / deltas), all desktop OSes: a drop-in
  replacement for what Otzaria uses today, exact same functionality and usage.

- **NO SYNTAX IN THE ENGINE, FLAGS ONLY** (user, 2026-12-20): the engine takes words + per-word flags
  (regex, wildcard, fuzzy, ...), never query syntax. `/.../` (regex), quotes, `~`, `*` as syntax etc. are
  FRONTEND syntax: the app detects them and passes the bare pattern + flag. No slash stripping / wrapping /
  detection anywhere in Rust (core, otzaria-compat, FFI) or in the packages. Code comments say so too.
- **THE APP USES THE ENGINE, THE ENGINE NEVER USES THE APP** (user, 2026-12-20): one direction only. The
  engine never calls back into, depends on, or does work for the app (no app text, app syntax, app DB, app
  rules); it exposes capabilities and the app calls them.
- **A REGEX WORD IS JUST A FLAG + AN FST WALK; NO HARDCODED PROXIMITY** (user, 2026-12-20): each word
  with the regex flag is walked like any other word; several are AND-ed like plain words. Order / distance
  come ONLY from the search's proximity options, which the app sets if it wants (e.g. Otzaria's adjacent
  ordered `Sequence` = the app sets ordered, gap 0). Never hardcode a proximity for regex words in the engine.
- **THE ENGINE IS A SEARCH ENGINE, NOT A TEXT REGEX RUNNER** (user, 2026-12-20): a line regex (pattern
  crossing spaces, `^` / `$` / `\b`) gives the engine only CANDIDATES (lines holding its required fixed
  words, from the index); the full regex on the text runs in the HOST only, as its fallback check. The
  engine never takes line / book text to run a regex on it.
  **Library-wide line regex is NOT built and not wanted** (user, 2026-12-20: Otzaria doesn't need it);
  a library search with a line regex stays rejected.

- **`USAGE-CAPABILITIES-API.md` IS THE GOVERNING DESIGN** (user, 2026-12-07: "usage, capability
  and api are paramount"). Rust = capabilities, bindings = API only, apps = usage. The engine
  takes words + flags, never syntax; each app parses its own syntax (decided 2026-12-05). Its
  appendices A-H are the open work; check every change against it.

- **THIS IS A REUSABLE SEARCH LIBRARY, NOT OTZARIA.** It provides the search features
  Otzaria (and KitveiHakodesh) need, but nothing in it is Otzaria-specific. Otzaria's
  app code (its other sources such as user books / attached libraries, downloaders,
  UI trees, its own DBs and settings) is NOT our work and NOT an engine gap: never port
  it, never open issues or plan work for it. When auditing "what Otzaria has", ask only:
  is this a SEARCH capability a host needs? If yes, build it generically (engine) or in
  the host demo as an example; if it is Otzaria app plumbing, skip it and say so.
  (User, 2026-11-08, after agents repeatedly treated Otzaria app features as our gaps.)

- **RUST = CAPABILITIES, HOSTS = USAGE** (user, 2026-12-04). Rust holds functionality only
  (FST walks, cross-line, snippets, FM sidecar, ordering, queries, deletes, fast fields,
  postings). It holds NO specific usage: no hard-coded schema or field names (`line_id`,
  `position`, `book_id`, `text`, `path`, ...) and nothing that knows what a "line", a "file"
  or a "catalog entry" is. The host (C#, Dart, any other) declares the fields and their roles
  at index creation (type; indexed / fast / stored / positions; tokenizer; which u64 is the
  sort key) and the capabilities run on the fields it names. Book search, the files index and
  the catalog index are each a schema plus rules in the host over ONE generic API, never a
  second side type in Rust. The line index's schema moves out of Rust the same way (features
  stay; FtsLib parity is the safety check). Applies to C# and Dart alike. All ranking beyond
  the engine's own capabilities stays in the host.
  Decisions (user, 2026-12-04, after the full audit: "Rust simply extends the capabilities of
  tantivy, it is not specific to our app at all; anything that is truly a search-engine
  capability is done in Rust"):
  1. A doc's scope key (same-section) is a host-supplied value; the heading rule
     (`SectionTracker`) and the footnote anchor leave Rust. One shared test file of lines with
     expected keys keeps C#, Dart and KHS identical.
  2. Otzaria-specific Rust (semantic resolver, chunking recipe columns, `otzaria_text`,
     `semantic_aux`, the user-docs registry / id layout / path rules) is usage: it leaves the
     core engine, last phase. The generic parts stay as capabilities (vector scan, host-valued
     u64 columns, facet filter, atomic commit payload).
  3. Relevance order stays in Rust (it reads postings) as a named scoring capability whose
     per-group rank and tiers are host parameters.
  4. Index format: a format bump with a rebuild is fine; no reading of old layouts.
  Order of work: (1) schema spec + generic documents API (term / prefix / wildcard / regex /
  boolean / constant-score queries, delete by query, uncapped iteration with fast-field values
  and per-term positions) in Rust, C ABI, C#, Dart; (2) the line index runs on a host-declared
  schema through roles (doc key, sort key, group key, scope key, flags, text), hosts keep a thin
  line profile; (3) usage rules move out. FtsLib parity (116 searches) gates each step.
  Done: step 1 (`schema.rs`, `documents.rs`, ABI 42) and step 2 (2026-12-04, ABI 43, format
  `tantivy22`: `LineIndex::create(dir, &SchemaSpec)`, fields through roles, `index::fast_u64` by
  handle; hosts' `IndexOptions` holds the line profile; Rust tests use `create_sample` /
  `schema::sample_line_spec`). Step 3a (2026-12-04, ABI 44): the scope key is the host's
  (`LineDoc.scope_key`; the section rule lives in the C# / Dart package writers, `ScopeKeys`;
  lookups `scope_of` / `scope_before`; shared cases `testdata/scope_keys.json`, KHS must run them
  too if it ever feeds keys itself). Stage 2 of decision 2 (2026-12-07, no ABI change): crate
  `otzaria-compat` (engine-ffi feature `otzaria`, default on) writes the chunk-recipe columns
  through the core's generic `LineDoc.extra` / `LineHook`; core unit tests compile its
  `chunk_columns.rs` via `#[path]` (a dev-dependency would be a second copy of the core; gone in stage 4).
  Stage 3 (no ABI change): Otzaria's text / query helpers moved `hebrew-fts/src/otzaria/` ->
  `otzaria-compat/src/text/` (hebrew-fts no longer depends on seforim-vectors); their FFI glue
  (`otzaria_text.rs`, `semantic_aux.rs`) is `cfg(feature = "otzaria")`, so 18 se_* symbols are
  absent with `--no-default-features`.
  Stage 4 (2026-12-07, no ABI change): the semantic resolver and semantic-only search moved to
  `otzaria-compat` (`semantic.rs` = `SemanticIndex` trait on `LineIndex`, `semantic_resolver.rs`,
  `semantic_moves.rs`, with their tests; the core's `#[path]` test copies are gone). Core gives
  `LineIndex::extension::<T: IndexExtension>()` (state per type, freed by `release_memory`: the
  vector set is otzaria-compat's `VectorCache`, FFI handle unchanged) and the hybrid session's
  `SemanticSide` (None = lexical fallback). Without the feature the se_vectors_* symbols error.
  Stage 5 (2026-12-07, no ABI change): the hybrid session (fusion, retrieval modes, fallback,
  placeholder alternatives, fuzzy lexical ranking) moved to `semantic/otzaria-semantic/src/hybrid.rs`; the
  core keeps the generic BM25 window `LineIndex::bm25_window` / `Bm25Source` over per-word
  spelling sets and no longer depends on seforim-vectors. Without the feature `se_hybrid_open`
  errors (null). Stage 6 (ABI 49): user-docs `put_document` lines carry `scope_key` (index of
  the opening line in the document, None = itself); C# / Dart apply `ScopeKeys` per document (+ a
  new scope at a host section change); Rust has no heading rule left (test-only
  `set_rule_scope_keys` stays for library tests). Stage 7 (2026-12-07, no ABI change): crate
  `user-docs` holds the registry, id layout, path rules, number pool and `put_document` (traits
  `UserDocsIndex` / `UserDocsWriter`; `user_docs::create` / `open` / `init`); the core has generic
  peers (`attach_peers`, `Sources::{All, Own, Peers}`), `IndexRules`, `GroupResolver`
  (`group_prefixes`, JSON `path_prefixes`) and commit payload sections (`WriterState`). Old user
  indexes are refused (rebuild). Stage 8 (2026-12-07, ABI 50): search option `relevance_params`
  (tier boosts + fuzzy floors, each optional, defaults = Otzaria's; Rust + Dart, not C#); the
  per-group rank is the host's `base_books` / `book_generations`. Stage 9: cleanup
  (`sample_line_spec` without semantic columns, otzaria-compat's own spec helper). Step 3 done
  (stages 1-9). Left: none.
- **THE INDEX IS THE BARE MINIMUM (engine + seforim.db in tandem).** The engine is
  always used together with the seforim.db SQLite DB, so the index stores only the
  postings (+freqs/positions when built with positions, for span/slop) plus
  `line_id`, `position` and `book_id` (book_id only because the engine must support
  FILTERED SEARCH by book), plus (user's decision 2026-10-21, for cross-line and
  sameSection) per-line `word_count`, `line_flags` (no-cross bit) and `section_id`. No text, nothing the host can get from SQLite by line id.
  Grouping, sections, line index, references, neighbours: the HOST does them with
  SQLite on the returned line ids ("easy sqlite super speed"). Applies to C# and Dart
  too, and to any similar future need.
- **NO HACKS. A missing capability is built properly INTO THE ENGINE.** If Otzaria (or
  FtsLib) has a feature we lack, design it as a real engine feature, never a host-side
  workaround or a composition of existing calls that only approximates it. Example (the
  user's): Otzaria's per-pair word distance must be an engine capability, evaluated with
  positions on an index that has them (SpanQuery gaps) and validated on the line text by
  the locator on an index without positions — NOT "search by pairs" or remapping it onto
  a different distance rule. Same for every other gap (cross-line phrases, sameSection
  scope, quote-free matching, ...).
- **Design deep, not beside** (user, 2026-11-08, after having to say it repeatedly): a
  missing capability extends the EXISTING engine component that already does most of it
  (a mode/option, default unchanged), never a separate side API, host-side copy or parallel
  path. Example: find-all-matches = the snippet locator's ALL-MATCHES mode (issue #14).
  Analyses list this built-in design first; "leave it to the app" only for non-search
  app plumbing. The limit (user): build in only SEARCH capabilities; anything that USES
  the engine (UI, viewers, highlighting widgets, downloaders, seforim.db reading, app
  dictionaries, result grouping/display) stays in the host, never in the engine.
- **Quick tests only by default** (user's rule): unit tests, otzaria_cases, small fixtures,
  builds. Full-DB rebuilds, full parity sets, speed benchmarks and hit-count reruns run ONLY
  when the user explicitly asks; meanwhile mark the affected report sections as stale.
- **Long runs: progress + full log + error tracking, always.** Any build, index
  build, parity dump or benchmark that takes more than a few seconds writes its FULL
  output to a log file (`2>&1 | tee <scratchpad>/logs/<name>.log`), shows its progress
  while it runs, and records the exit code (`${PIPESTATUS[0]}`). Never pipe a long run
  through `tail`/`head`/`grep` alone: that hides progress and swallows errors (a failed
  index build was lost this way). On failure, read the log's error first and report it.
  Give the user a progress line (stage, count, ETA) when asked or when a run is long.
- **Time units in reports: ms below one second, minutes otherwise, never seconds**
  (e.g. 830 ms, 7.1 min). Search comparisons come with charts: each stage and the
  total, per query and per engine.
- **`FTS-SPECS-AND-COMPARISONS.md` (repo root) stays up to date** (user's rule): feature specs,
  index builds, FtsLib parity, speed comparison with charts (ours both flavours, FtsLib,
  Otzaria) and the Otzaria hit-count comparison. Regenerate it with
  `python -I -X utf8 tools/report/specs_report.py` (no argument: reads the committed
  `bench-results/`) after every build, parity or speed run, and update its specs table with
  every feature change, in the same commit. Full-run results go to `bench-results/` (the
  run-all `report` step publishes them there), NEVER only to a scratchpad: scratchpads vanish
  and the measured numbers were once lost that way. A new stale note goes into the script's
  `STALE` list, never by hand into the generated blocks.
- **Specs are generated together:** the "Current specs" block here, README's Specs section
  and FTS-SPECS-AND-COMPARISONS.md all come from `tools/report/specs_report.py`; never
  hand-edit text between the `SPECS:BEGIN` / `SPECS:END` markers, rerun the script.
- **Every build and search run is reported in full.** An index build reports total
  time, the time of each stage (indexing, merge, FM sidecar) and the index size
  (total and per file type): the C# `build` command prints all of it. Search runs go
  through `tools/report/search_report.py`, which keeps every run's full log and writes
  `search-report.md`: per query engine hits, weight ms, walks+collect ms (the walks run
  inside scorer creation, not in the weight), host ms (text fetch
  + locate + short-row context; widening until 5e1091b8), first batch, total, and exit code. Quote these numbers to the
  user; keep the logs and report in the scratchpad `logs/`.
- **Parity with FtsLib is the goal.** Port FtsLib/Core logic step for step ("tit for
  tat"); no generalizing, no guessing. Before porting, quote the C# and list its exact
  steps; the user checks. Deviations must be named and justified.
- **Port the CURRENT code.** KitveiHakodesh: `C:\Users\Public\Documents\KleiKodeshProject\KitveiHakodesh`.
  FtsLib: `CSharpBackend\FtsLib-Csharp\FtsLib`. Core: `CSharpBackend\KitveiHakodesh.Core`.
  Check on-disk vs git HEAD (`git status`) first; files were once deleted on disk.
- **No database code in Rust / tantivy.** Anything that needs SQLite or knows the
  seforim.db schema lives in the C# host side (`csharp/KitveiHakodesh/Db`, the app's
  seforim.db code; the engine package has no SQLite). The engine is
  fed lines and texts by the host. This includes a short snippet's neighbour
  context: "it has to do with the seforim db", so no neighbour helper in Rust; the
  host reads the neighbours and shows them as plain context (user's rule).
- **tantivy/ is our modified copy** ("KleiKodesh version", the user dislikes "fork"
  meaning anything online). Commit straight to its `main`, no branches. It is a git submodule
  (origin = KleiKodesh/tantivy); after tantivy commits, push it, then `git add tantivy` here.
- **Engine changes belong IN tantivy when they reuse what the engine already computes**
  (e.g. keep the FST walk's matched words instead of throwing them away). Must cost
  nothing when unused.
- **tantivy changes stay upstream-PR ready.** No Hebrew / FtsLib rule inside tantivy
  (the zero-width quote and marks are passed in by hebrew-fts via `ZeroWidthChars`); both
  dictionaries (FST and quickwit SSTable) must build and pass; don't touch upstream's
  tests (hide new query fields from Debug instead); rustfmt-clean; CHANGELOG entry.
  Test both: `cargo test --lib -- query:: termdict::` and the same with
  `--features quickwit`.
- **Expansion caps apply inside the walk**: walk shortest-first, stop at the cap, so the
  closest matches come first and the walk stays short. Applies to every wildcard /
  regex / walk expansion. The cap is a per-request option (`max_expanded_terms`,
  default 2000 = FtsLib's, any value as is, 0 = uncapped, no ceiling), ONE cap across
  all segments (segments walked together, doc counts summed: results do not depend on
  the segment layout), and the exact typed word (+ quote-free twin) always keeps a slot
  (user's decisions, issue #5). Order per walk kind (appendix G): a rank first (fuzzy edits,
  ktiv changes), then shortest, then doc count; FM cuts with the walk's rank.
- **Options are the user's choice**: nikud / te'amim ignore, quotes ignore, index with
  or without positions — offer them, never force one behaviour.
- **Options are PER WORD** (user's decision): a negative (exclude) word is a word like
  any other, with its own `WordOptions` and alternatives (`exclude.words`); the top-level
  SearchOptions fields are only the default for words that set nothing. No separate
  global option set for the negative query (Otzaria's negativeGlobalSearchOptions is
  expanded onto each negative word by the host).
- **C# must build and run on .NET 10 AND .NET Framework 4.8.** Package =
  netstandard2.0; demo = `net10.0;net48`, x64.
- **The C# app layer (`csharp/KitveiHakodesh`) keeps FtsLib / Core class and member names** (step-for-step port).
- **The C# package (`SeforimSearch.Engine`) supports ONLY what KitveiHakodesh uses** (user,
  2026-11-16; KHS reaches it through FtsLib.Tantivy and its folder indexes; verify in KHS's
  CSharpBackend + vue-frontend before adding/removing), e.g. full-text search (search, stream, group
  terms, locate, counts, index build / update), the user index set (issue #44, user 2026-12-01)
  and the opt-in per-hit BM25 score `with_scores` (folder search, user 2026-12-01), and semantic
  search over a Lucene vector index (`VectorKnnIndex`, ABI 53: Pardes's pack, user 2026-12-08), and Otzaria's own
  vector set for Otzaria libraries (open / install / semantic search / host rows / book chunk keys, user 2026-12-08: "for Otzaria
  libraries use the Otzaria model"; the Meivin query model is KHS's). Not in C#
  (deleted, not hidden): Otzaria's hybrid, downloader, user regex, relevance / generation ORDER (KHS sorts by word distance in Vue), all-matches
  mode / TextMatcher. The C ABI and Dart keep them; `NativeAbi.Expected` stays in sync.
- **Commit as you go**, one commit per finished step, without waiting to be asked;
  tests green first.
- **Commit only this session's own work.** Other sessions may be editing the tree:
  stage your files by explicit path (never `git add -A` / `.`), and check the staged
  diff holds only your changes before committing.
- **Run a QA subagent before EVERY commit**: it reviews the staged diff (correctness,
  FtsLib parity, README kept current, no AI co-author line). Fix what it finds, then commit.
- **NEVER add Claude as co-author** (no `Co-Authored-By: Claude` or any AI attribution
  line) in ANY commit or PR, in this repo AND in tantivy/. No exceptions, ever.
- **Keep README.md current automatically**: every commit that adds, changes or
  removes a feature, option, layout item, known difference or open item updates
  README.md in the SAME commit. Never leave it for later; don't wait to be asked.
  **It must read like a README** (user, 2026-12-20): what the project is, how to build / use it,
  the API at a glance, links to deeper docs. Up to date, NOT a record of every detail or history:
  details live in code comments and docs/ files, history in git.
- **One SQLite per host app** (user, 2026-11-16): the C# engine package holds no SQLite / zstd;
  each host feeds it from its own DB code (KitveiHakodesh through its own `FtsLib.Tantivy`
  drop-in; the demo through `csharp/KitveiHakodesh/Db`). The FtsLib-shaped facade project
  (`SeforimSearch.FtsFacade`) was deleted 2026-12-02 (user): obsolete once KHS had its drop-in;
  its host logic lives on in `csharp/KitveiHakodesh`.
- **C ABI version (issue #17):** every C ABI change (function added / removed / renamed,
  signature, struct layout, JSON shape, enum / flag value) bumps engine-ffi `SE_ABI_VERSION`,
  Dart `seforimAbiVersion` and C# `NativeAbi.Expected` together, in the same commit;
  `tools/release/check_sync.py` fails CI otherwise. Releases: `docs/packaging.md`;
  only the user pushes a version tag.
- **Multi-platform**: any native OS through one C ABI; web goes through a server.
  The index is shipped prebuilt AND must be buildable/updatable on the user's machine.
- **Correct windows over speed, under one second** (user, 2026-12-02): on an index with
  positions every hit keeps its tightest window (issue #21), found during the search (all occurrences read),
  never an early exit at the first matching occurrence (Otzaria counts hits that way: 5-8x faster
  totals on common phrase / distance queries, typespeed 46839494137: 256 vs 46 ms). The window
  is the hit's correct descriptor (snippet + KitveiHakodesh's sort by word distance); a total
  under one second is fast enough. Don't propose the early-exit shortcut.
  **Updated (user, 2026-12-20): fast enough = UNNOTICEABLE**, not just under one second. The
  default view (counts, first page in the default order, several searches at once) must feel
  instant to a human (the usual ~100 ms perception limit): get there by doing the work in the right order (counts / first page
  first, the rest streamed) and in parallel, still with correct windows and every hit kept.
  Never by a second index query, and never a count that is not the final truth (a count shown
  early must not shrink when hits are filtered later): counts and first page come from the ONE pass.
- **Replies: full information, few words** (user, 2026-11-30: "I can't read a megillah for
  each response"). First line = the answer. Then only the facts that matter, as short bullets
  or a small table; numbers, file:line and caveats kept, said once. No restating the question,
  no background the user knows, no narration of steps. More detail only when asked.
- **CODE LAYOUT: GENERIC API + APP FOLDERS, NO PACKAGES** (user, 2026-12-21): Dart and C# are source folders
  the apps import directly (e.g. a submodule), not packages. One generic folder per language exposes only the
  engine API; app logic lives in its own folder (`otzaria` for Dart, KitveiHakodesh for C#), split by concern
  (build, updates, db, ...). Three folders per language: engine API (thin), app logic, demo (`otzaria_demo` / `KitveiHakodesh.Demo`, each also the app's test project; demo -> app ->
  engine). The app folder also exposes a thin API (open library, build / update, search, page, cancel); the
  demo only runs it (very thin, no logic of its own). The engine itself exposes a SIMPLE usage-level C ABI (few calls), so each
  language wrapper is one small thin file. Wire format JSON or MessagePack, switchable by a flag (Otzaria JSON,
  KitveiHakodesh MessagePack); NOTHING is parsed twice: decode straight from the app's format into Rust structs,
  encode straight from Rust structs (no JSON<->msgpack conversion). Hit batches are binary.
- **EVERY SEARCH IS CANCELLABLE** (user, 2026-12-20): every engine path checks the cancel token; in the
  packages a new search cancels the previous one, and any search can be cancelled on demand (a Cancel button).
- **Orchestrator acts on decisions** (user, 2026-12-20): the main session delegates work to subagents;
  once a decision is made, start the work without asking again. Decisions on review issue
  Otzaria/SeforimLibrarySearchEngine#2 are recorded in `docs/review-issue-2-decisions.md`.
- Answer short. Confirm understanding before big work when asked. Report honest
  numbers and failures.

<!-- SPECS:BEGIN (generated by tools/report/specs_report.py) -->
## Current specs (generated; update with the specs md)

Generated by `tools/report/specs_report.py` together with FTS-SPECS-AND-COMPARISONS.md and the README Specs section: rerun it whenever the engine, index format or a full-DB run changes. Index formats: ours `tantivy22`, FtsLib `fts14`. Features: words + flags API (no query syntax; apps parse their own) + FtsLib parity, per-word Otzaria options as FST walks (cap per request, default 2000, global across segments), proximity / word match, vocalized walks (plain, wildcard and fuzzy words), user regex (word, several words AND-ed; line only in a book), relevance / generation order, totals + per-book counts, cancellation, re-sort into a new catalog order (one merge), per-book updates + background merge (restart on open), search before the first commit (writer refresh), non-blocking package APIs, hits decided from positions + streamed (word-tightest window, word-level descriptors finished for display), resume after position, truncated flag, cross-line (enumerators skipped) and same-section, quoted phrases, divine-name placeholder spellings, positions snippets, FM sidecar, all-matches locate + find in an open text, substring find over position ranges (decline over the cap), morphology forms from the host (lexical tier, unmarked forms), semantic search like Otzaria (exact integer scan over Otzaria's own vector set, read-only, host line mapping) + hybrid fusion (retrieval modes, fuzzy and vocalized lexical side, lexical fallback), Meivin query model in the hosts (text normalization 1 and 2), semantic passage highlights (clauses cut and marked in the engine, embedded by the host) + vector set info / coverage / status, vector set install + compaction (Otzaria's sidecar install and compaction in the engine; the app downloads), Otzaria's text and query helpers (query sanitizing, user regex in a book, book stamps; highlights from the engine's own marks; otzaria_search_engine 7.2.0, byte-identical).
Builds: ours, positions 5.67 min 1,822.4 MB; ours, no positions 4.75 min 872.1 MB; ours, positions + keep marks 20.20 min 1,871.7 MB; FtsLib (fts14) 9.57 min 817.0 MB; Otzaria 5babbce 5.89 min 2,182.0 MB.
Parity with FtsLib: no positions: every set identical (diff10, large, words, rules, ketiv); positions: identical hit sets on every set, snippet windows differ (word-tightest window, issue #21).
Machine: OS windows (GitHub Actions windows-latest runner, shared: builds and speed are this runner's, all four engines measured in the same job); CPU GitHub-hosted runner (4 vCPU class).
Stale: Since 2026-12-07 (appendix G) a capped ktiv walk keeps the fewest-change forms first: capped ktiv hit counts above predate it. The keep-marks build row is from buildprof run 46244427221 (2026-11-29, `tantivy20`, the old full build, a windows-latest runner of its own); every other result is from fullrun run 46353395212 (2026-11-30, `tantivy21` / `fts14`, disjoint full build, one GitHub windows runner per job). Since 2026-12-02 (engine cfcd9b5) an expansion cap's cut ranks a slot of several forms by the lines holding any of them (not the sum), and an index without positions streams its candidates: capped expansion hit counts and no-positions first-page times above predate it. Format `tantivy22` (2026-12-04) holds the same fields in the same order as `tantivy21`, now declared by the host and stored beside the index (`schema_spec.json`); no result above was rerun on it. Since 2026-12-07 (appendix F) wildcards have no FtsLib limit (letters, `?`, `*` budget): wildcard parity and hit counts above predate it (patterns beyond FtsLib's limits now differ on purpose).

<!-- SPECS:END -->

## How the parts fit

```
tantivy/ (our copy)   MatchedTermsSink · shortest-first capped walk · SpanQuery
   ↑
hebrew-fts/           tokenizer (FtsLib scanner) · walks · wildcard · snippet locator
   ↑
seforim-engine/       line index fed by host · search in catalog order · snippet session
                      · FM-index sidecar (FtsLib FmIndex) for leading-* and fuzzy
   ↑
engine-ffi/           C ABI → seforim_search_native.dll
   ↑
csharp/SeforimSearch.Engine/   thin engine API: one file Engine.cs over the simple C ABI,
                               MessagePack only, only what KitveiHakodesh uses
   ↑
csharp/KitveiHakodesh/         all KitveiHakodesh logic (Db/ seforim.db code from Core, sqlite
                               + zstd; Build/ build + updates; Search/ coordinator, batch plan,
                               snippet texts); thin app API KitveiHakodeshSearch
   ↑
csharp/KitveiHakodesh.Demo/    demo and test project: thin CLI over the app API + selftest
```

Search flow: the app parses its own syntax into words + flags (`SearchOptions.terms`;
the library reads no syntax, appendix H) and the engine lowers them to groups (AND
across, OR inside). Each group is a walk with a sink, and the
BooleanQuery returns every hit's line id + catalog position. The host fetches texts
in FtsLib's batch plan (256×16, then doubling to 2048). The engine then locates
each batch in one multi-core call and applies the distance and order filters. That
located window IS every hit's final descriptor (KitveiHakodesh 5e1091b8: no
re-locate, no joined text). A window with fewer words than the context is flagged
`SnippetFlagShort`; the HOST shows it with its same-book ±2 non-empty neighbour
lines as PLAIN context (`FetchSnippetTexts` / Dart `snippetTexts`, one SQL
statement per batch). Rust holds no neighbour logic (user's rule: it is
seforim.db knowledge). Hits carry no TOC entry; the host reads it by line id.

## Key facts about the data and FtsLib

- seforim.db shapes (probe, never trust `schema_meta`): Zayit (`line.content` TEXT),
  Otzaria pre-6, Otzaria 6+ (`line_content` sidecar, zstd with a dictionary from
  `zstd_dict`; match frames by the dict id INSIDE the dict bytes, e.g. 32768; some rows
  are base64 text of a frame, prefix "KLUv"). Decide by the value's runtime type.
- DB path order: registry `HKCU\Software\VB and VBA Program Settings\KitveiHakodesh\Database`,
  `%APPDATA%\otzaria\books\seforim.db`, `%APPDATA%\io.github.kdroidfilter.seforimapp\databases\seforim.db`.
- Catalog order = `SeforimDbBookTreeOrder` (per folder: base texts = `isBaseBook` flag ONLY
  (user, issue #6: the title-equals-folder rule was a bug), subfolders, rest;
  negative orderIndex last) then `lineIndex, id`. FtsLib's FTS rowid IS this position.
- Footnotes (schema 7 `line_note`, issue #13) = a virtual notes book right after its book, in all
  three hosts. Ids (64-bit, JS-safe < 2^53): R = 2^52; line = R + (lineId << 16) + noteIndex, book = R + bookId; real ids must
  stay < R (build fails loudly otherwise). Note lines are no-cross. Text read by decoded id.
- `line_toc` is the authoritative TOC mapping (`line.tocEntryId` is mostly NULL).
- FtsLib indexes with `detail=none` (no positions); distance is computed from the
  text by the locator. Snippet = ONE best window per hit (tightest span, strict-< tie
  = earliest), marks = every query-term token in the window. With a word distance a
  line passes when ANY occurrence set is within it (ordered too) and the window is the
  tightest among those (user's fix 2026-11-15, FtsLib + our no-positions path; it used
  to check the distance only on the overall tightest window and drop such lines).
- **Index WITH positions = hits decided from positions, word-tightest window** (user,
  issue #21): every search decides each hit during the search from the postings
  (`stream.rs`, `tokenize_occurrences` + `passes_tokenized`), streams them in batches
  (`search_streaming` / `pull`, `se_search_stream`), totals exact with no text. The
  window spans the fewest WORD positions (`set_word_span`), a NAMED DEVIATION from
  FtsLib's fewest-UTF-16 rule (0.1-3% of hits show another occurrence). Distance
  queries used to return MORE hits than FtsLib (FtsLib checked the distance only on its one
  fewest-UTF-16 window); fixed 2026-11-15 (any occurrence set passes): full-DB parity 2026-11-16
  has identical hit sets in both flavours. compare.py `--strict positions` still allows only
  added distance hits. An index
  WITHOUT positions stays FtsLib's path step for step. Cross-line pairs are decided on the
  joined positions by the matcher itself (`verify_positions`, `tokenize_occurrences_across`),
  chunk by chunk with the scan (`stream::CrossRun`, `CrossInput::range`). With `word_windows` each hit keeps its decided window as a `WordWindow` (matcher + first/last word positions) and `finish_windows` turns it plus the text into the snippet (forced-window locate over the tokens between the two positions, so paired readings resolve alike); without it nothing per hit is kept and the window is re-found for displayed rows.
- Offsets are UTF-16 (.NET/JS indices) everywhere the page reads them.
- Word model (user: "fix fts lib, make it match otzaria", 2026-10-21): FtsLib's words =
  Otzaria's: runs of letters AND ASCII digits, any length, one letter included (`ב5`
  one word; digits script-neutral); a term over 128 UTF-8 bytes (inner quote = 1 byte)
  is not indexed / dropped from queries but keeps its position (dropping is ON PURPOSE, user
  2026-11-15; Otzaria's advanced mode keeps it as a required word and returns 0: an intentional,
  documented difference, hit-count rules q19). FtsLib index `fts9`
  (ours `tantivy10`), our scanner = FtsLib's, so there is ONE model (the old `word_model` option is gone).
  A dropped one-letter word is a bug (a x b checks x).
- FM index codes are u16 (sigma up to 65536); suffix-sort keys pack codes at the
  alphabet's own bit width (`sort_key_bits` in `fm_index.rs`). On a keep_marks dictionary the FM text is the mark-free form.
- **keep_marks = Design 1 (user's decision):** terms keep their marks (canonical order),
  every walk reads them zero-width (`MarkFree`) unless match_nikud / match_teamim
  require typed marks; the cap groups mark-free forms. Vocalized mode filters to lines
  carrying a mark (`marked` field), as Otzaria's textVocalized. Old exact-marks mode gone.
- **Divine-name spellings, always on** (user, issue #39): a literal query word in one spelling
  also searches the others of its class (hebrew-fts `divine_names.rs` = FtsLib `DivineNames.cs`,
  query-side, no index change, no ktiv on the alternatives). Classes (user-approved from the
  seforim.db survey): tetragrammaton (full, U+05E7 / U+05D3 placeholders, double yod) and Elohim
  with U+05E7 for U+05D4 (fixed suffix list). Excluded other words: U+05E9 + U+05D3 form,
  U+05D4 / U+05DB + double yod. Not built (ambiguous): U+05E7 U+05DC, letter+geresh, dashed forms.
- Wildcards have NO FtsLib budget (appendix F, user's decision; FtsLib had anchor ≥2, ≤4 `?`,
  `*` ≤3/4/7): the walk cap (2000, shortest first, then doc count) is the only limit; only a
  pattern with no required letter is rejected. A named FtsLib parity break.

## Benchmarks on any machine

`tools/bench/run-all.sh` runs everything (builds, indexes, parity, speed, Otzaria hit counts,
report); config `tools/bench/bench.env`. A request like "run the benchmarks" means following
`tools/bench/AGENT-RUNBOOK.md` end to end. The inventory step (`--steps detect`) comes first:
reuse the existing environment, DB, binaries, indexes of the current format and finished
results; never redo work. KitveiHakodesh is the sibling checkout `../KleiKodeshProject`
pinned to `KITVEI_REF` (bench.env: KHS 952146d, the last FtsLib on SQLite FTS5; run-all makes a
worktree of it), because KHS's current FtsLib runs on this engine (user, 2026-12-02: parity is with FTS5). Open items: the runbook's TODO list.

## Lessons learned (traps already hit)

- **PowerShell 5.1 text pipes corrupt Hebrew** (reads UTF-8 as ANSI). Never edit source
  with `Get-Content | Set-Content`; use the Edit/Write tools or `[IO.File]` with an
  explicit `UTF8Encoding($false)`.
- `cargo`/`rustc` are not on PATH in new shells: prefix
  `$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`.
- First tantivy build ~10 min; fork tests: `cargo test --lib query::` (~30 s after).
  Workspace uses rust-lld + `debug = 0` for speed. Run long builds in the background.
- tantivy's `IndexWriter` needs ≥15 MB heap PER THREAD; cap threads by budget.
- zstd dictionary training needs enough sample data (tests pad samples).
- `MatchedTermsSink` keys a FuzzyTermQuery's Debug output; query-parser tests assert
  Debug strings, so hide new query fields from Debug; never edit upstream's tests.
- C# search sessions must outlive result enumeration (Core snippets the last batch
  after the loop); the native session is freed by its SafeHandle.
- The native last-error must be cleared at the start of every FFI call, or stale
  errors look like new failures.
- Core's sources use implicit usings; keep `ImplicitUsings` on in the demo.
- XML comments in .csproj cannot contain `--`.
- The cdylib must not share a crate name with a dependency (it is
  `seforim_search_native`).
- A quote AFTER the last letter (יצחק") is punctuation: FtsLib drops it. Keeping it made
  separate terms and broke parity everywhere. Only quotes BETWEEN letters stay.
- Doc order = catalog order: the index is created with tantivy's `sort_by_field` on
  `position`, so the merged segment needs no hit sort (`LineIndex::catalog_ordered`:
  sorted setting AND one segment). Never skip the sort on several segments (an update's
  extra segment) or with cross-line hits appended. Costs ~50 % more indexing time.
- C# corpus pool: `SeforimDbFtsCorpus` is a LEASE on a pooled `SeforimDbCorpusConnection`
  (idempotent Dispose; lazy sequences counted, an abandoned one closes the connection).
  Run `KitveiHakodesh.Demo selftest` (both TFMs) after touching it.
- Index MUST be merged to one segment after a build: every walk repeats per segment
  (*יצח* 4.8 s on 37 segments → 1.1 s on 1), and the FM-index sidecar needs one segment.
- **A slot's terms come only from segments where its scorer was built**, and an AND skips
  later clauses' scorers in a segment where an earlier one has no term. Cross-line (pairs
  across segments) lost terms that way: a 1-in-2 flake on a 2-thread test build. Cross-line
  now walks every slot in every segment first; tests that depend on the layout enumerate
  layouts deterministically (one thread, a commit per segment), never a multi-thread build.
- **FtsLib's dictionary is quote-free** (its FTS5 vocab and terms.db hold no `"` / `'`), so
  term counts against FtsLib caps count quote- and mark-free forms.
- **Deleted docs were hits.** Search collected through `weight.for_each_no_score`, which
  does NOT skip deleted docs (tantivy's collectors check `segment.alive_bitset()`
  themselves). An updated line (delete + add) came back in its old version too when its
  segment kept other live docs. It looked like a 1-in-9 test flake because a fully
  deleted segment is dropped whole. Fixed; `deleted_docs_are_not_hits` reproduces it
  deterministically (one indexing thread). Any new doc loop must check the alive bitset.
- **Build profile (buildprof run 46244427221, 2026-11-29):** same build = 20.7 min on the Windows
  runner, 6.1 min on Linux. On Windows the auto writer's low-priority background mode starves
  tantivy's background merges (positions build: 804 segments before the final merge vs 38 on Linux, 27 with
  `--heap-mb`), its 9.75 min final merge spends ~5.5 min at 0.3 cores; 398 commits (every 20,000 lines)
  cost 4.8 min on the single feeding thread. Profile with `.github/workflows/buildprof.yml`.
- **Full build = disjoint build** (2026-11-30, `writer_auto` on a library index): one indexing thread
  over the catalog-ordered feed gives disjoint segments that tantivy's sorted merge stacks; merge 4
  adjacent as you go, commit every 1M lines, normal priority, trim mappings + release heap. memexp run
  46321427091: Windows 18.77 -> 4.03 min, peak 4,133 -> 479 MB; same hits. Updates stay low priority.
- **Port tables from FtsLib's CODE, never from its comments.** FtsLib writes Hebrew
  tables as `\u` escapes with the letters in a comment; one comment was wrong (`ום`
  for `\u05D5\u05DE` = `ומ`) and our port copied the comment, losing every ומ- form.
  Check any ported table byte-for-byte against the escapes
  (scratchpad `grammar_tables_check.py` did it for the grammar tables).
- **Fix FtsLib when FtsLib is wrong** (user: "just fix the fts lib"), in the
  KitveiHakodesh repo, committing only the touched file (that repo has other people's
  uncommitted work), no AI attribution.
- **A parity difference is analysed before it is fixed** (user's rule: is it our gap or
  a bug in FtsLib, or the reverse?). Example: `יצחק~1` differed because FtsLib's
  quote-free term יציק was 1 edit away while our DFA counted the quote in יצי"ק: our bug
  (fuzzy ignored ignore-gershayim), fixed with fuzzy `ignore_quotes`.
- Merge race: tantivy's default merge policy merges in the background during a build,
  so a segment list read earlier goes stale and `merge` fails with "segments that were
  merged could not be found in the SegmentManager" (two full builds died this way; the
  first error was lost to a `| tail`). `merge_all` now sets `NoMergePolicy`, reads ids
  from `index.searchable_segment_ids()`, and retries if an in-flight merge wins.
- **Leading-`*` goes through the FM-index sidecar; fuzzy through the FST walk since 2026-12-07 (appendix A; `SEFORIM_FUZZY_PATH=fm` for A/B)** (`seforim-engine/src/fm_index.rs`,
  a port of FtsLib's `FmIndex.cs`; `fm_sidecar.rs` builds `<segment>.fmi` after the merge;
  `fm_expand.rs` = FtsLib's `IsFmWildcard` / `ExpandWildcardWithFm` / `ExpandFuzzy`).
  The user's instruction: "build an fm index like in fts lib", not a trigram index. The
  sidecar only finds candidates (its text is quote-stripped); each is verified with the
  walk's own automaton and capped with the walk's order, so FM == walk (the
  `fm_sidecar_equals_the_walk` test proves it; the switch it uses,
  `test_only_disable_fm`, is `#[cfg(test)]` and must never reach production code).
  *יצח* 1.1 s → 41 ms.
- FM-index trap: the suffix order "up to the first stop, then by position" puts the
  SEP rows in position order, which is NOT LF order. Never map into the SEP range;
  a fuzzy match reads its term off the term-start row (BWT == SEP) instead. FtsLib
  used a rank→rowid table for the same reason.
- Fuzzy counts a swap of two adjacent letters as ONE edit (user's decision 2026-10-22,
  = Otzaria): DFA `transposition = true`, FtsLib `Levenshtein.Distance` / FM `FindFuzzy`
  and our FM verify are optimal string alignment. A q-gram filter must allow n + 1 grams
  lost per swap.
- `<sup>` / `<sub>` breaks a word, except between Hebrew letters around ONE letter (marks optional,
  presentation forms count) or a vocalized letter run (at least one mark): transparent. Bidi / CGJ
  chars and inline tags around it are skipped; a `footnote-marker` attribute always splits (issue #2
  H58, issue #37 = Otzaria 5babbce; `html_tags::is_transparent_sup` = FtsLib `IsTransparentSup`).
- An unterminated `<` (no `>` later in the line) is a plain separator in both scanners
  (Otzaria keeps it); it used to swallow the rest of the line.
- Cross-line hits come from the BITMAP pass (default). The chained pass (each way of matching's
  postings read once in doc order, a pair decided when L + 1 is read; `SEFORIM_CROSS_LINE=chained`)
  measured slower (run 46339044079: 281 vs 200 ms common phrase total): reading positions of every
  line holding a slot term costs more than the bitmap AND + positions of the candidate pairs only. In tests `cross_line::find` runs both and asserts equal pairs.
- Cross-line joins CONTENT words (Otzaria `content_range`): line-edge enumerators are
  skipped via the `line_first` / `line_last` fields (`hebrew-fts/src/line_edges.rs`).
- `%` is FtsLib's GrammarExpander (its own 34/32 tables), NOT the Otzaria walk options.
- FtsLibDump off Windows uses `KitveiHakodesh.Core.Portable` (KitveiHakodesh repo: plain
  net10.0 project linking Core's own FTS / seforim.db / catalog sources; registry and kernel32
  calls behind `OperatingSystem.IsWindows()`). New Core code reached from the FTS path must keep
  that guard, or the Mac benchmark breaks. The demo's `PlatformTarget` is x64 on Windows only.
- Parity is checked with `tools/parity` (FtsLibDump + `KitveiHakodesh.Demo dump` +
  compare.py) against the installed FtsLib index at
  `%LOCALAPPDATA%\KleiKodesh\KitveiHakodeshService\FtsIndex`. Rerun it after any
  tokenizer / walk / snippet change.
- Positions-only tokens (`tokenize_occurrences`) order a paired reading's two terms at one
  position by term id, not text order: any rule reading token ORDER must read positions under
  the word rule (in-order chains need strictly increasing positions), or search and display
  disagree (issue #21 test `hits_decided_from_positions_equal_the_text_decision`). The text
  path (no positions) and FtsLib chain in order by position too: a paired reading is ONE word
  slot (= Otzaria), so its two readings never form an ordered pair in any flavour.
- Positions: FtsLib / Core count from 1 (FTS rowid), the engine from 0 (same order). The C#
  demo converts a resume bound (`afterPosition - 1`); never mix the two.
- Bump `TantivySeforimIndex.IndexFormatVersion` AND Dart `indexSchemaVersion` (check_sync.py) whenever indexing output changes, or
  BuildLines keeps the stale index.
- The same-section scope's section is OTZARIA'S (user, 2026-11-30, ported from 5babbce
  `reference_of_line`): a new section at each heading line (`<h`), computed by the HOST
  packages' writers while a book is fed in order (since ABI 44; before: Rust `SectionTracker`),
  key = the opening line's id; a footnote takes its anchor's (`SectionOf`). Hosts no longer feed `line_toc` (the TOC entry
  is still the host's display grouping, read from SQLite by line id). Since format `tantivy21`.
- Line index stays out of the index (host reads it from SQLite). Sections were
  first kept out too; the user later decided a per-line section fast field so the
  sameSection scope (and its negative) runs in the engine (two passes, as Otzaria).
- PowerShell 5.1 strips quotes from JSON arguments to native exes: pass via a file.
- Git Bash rewrites an argument that starts with `/` into a Windows path (MSYS path
  conversion): a regex query `/.../` silently became a path. Set `MSYS_NO_PATHCONV=1`
  (and then pass `C:/...` paths, not `/c/...`).
- Git Bash heredocs turn `\\u` into `\u`: Python with `\u` escapes must be written to a
  .py file (Write tool), never a heredoc. `python -I` ignores PYTHONIOENCODING: use
  `python -I -X utf8` for scripts that print Hebrew (compare.py).
- Tokenizer = Otzaria's rules in both engines (since tantivy7 / fts8): terms keep `'` and `"`
  (both zero-width in walks); a trailing geresh is in the term, so every automaton must
  accept a quote AFTER its pattern too (the wildcard missed it: 5 parity diffs).
- With every script a word char the dictionary has ~280 chars: FM codes are 16-bit.
  FtsLib's `UnicodeTables.cs` is generated from Rust (`tools/unicode-tables/gen.rs`).
- **Vector text check needs content AS STORED** (issue #18): note bodies are zstd frames like
  line content (read as raw bytes they failed 10% of the full library), and Dart's `utf8.decode`
  drops a leading BOM, which Otzaria's chunker keeps (the last 28 / 58 records). Hosts pass
  `rawContent` bytes (`CAST(col AS BLOB)` + frame decode), never a decoded String.
- **NetFree filter blocks requests ("API Error: 418 I'm a Teapot")**, killing agents twice.
  Rule (user's): keep Hebrew content out of prompts, reports and tool output where possible;
  refer to Hebrew by unicode escapes / hex / file+line, never paste Hebrew text or long Hebrew
  dumps; do Hebrew-heavy work (reading Otzaria/FtsLib sources, test data) inside subagents
  told the same, and have them report without Hebrew.

- **KHS's FtsLib runs on this engine** (KHS `FtsLib/Index/FtsSeforimIndex.cs`, 2026-12-02): FtsLib's
  own code over a no-positions index (engine gives candidate lines + `GetGroupTerms`); parity was
  116 searches identical, then KHS deleted its SQLite FTS5 code (last FTS5 commit: before KHS ba5b6f7).
  Traps: expansion terms go to FtsLib's locator quote-free; a quoted phrase goes as FtsLib parsed it;
  scope keys are stored at build (`block_keys.txt`).
- **An index without positions streams too** (catalog order only; cross-line, relevance and
  generation order complete at once): the host checks each candidate's text, as FtsLib's FTS5 stream.
- **At an expansion cap's cut a slot of several forms counts each doc once** (tantivy
  `union_doc_freq`, FM `slot_doc_freq`), as FtsLib's quote-free dictionary does.
- **The real seforim.db for sessions:** KHS prerelease `seforim-db-mirror` (workflow
  `seforim-db-mirror.yml`); download with `gh api` (REST; `gh release` uses blocked GraphQL).

- **Cold first search = tantivy's mmap + FST layout, not our app** (user, 2026-12-08). FST nodes are
  written bottom-up with the root last (tantivy-fst `build.rs`), so one lookup jumps a page per key byte
  on a cold cache; FTS5 does one B-tree probe and reads one doclist (`fts5SegIterSeekInit`, no mmap by
  default). tantivy's own `warm_*` functions do nothing on a local mmap (`OwnedBytes::read_bytes_async`
  only slices). Fix: our tantivy's `PageWarmer`, on by `LineIndex::open`; no host API (user: native, no
  dummy search). Don't blame host code for this, answer from source, never guess.
- `cargo fmt` at the workspace root reformats thousands of lines (the repo is not stable-rustfmt clean):
  format only the files you touched (`rustfmt --edition 2021 <file>`).

## Open decisions / next

- **User's goal: every search feature Otzaria's current engine has that we lack gets
  added** (from the feature matrix of otzaria_search_engine v5.0.0): vocalized matching
  without a keep-marks index. (sameSection scope and cross-line: built, see above.) Semantic search:
  ask the user first.
- **Reuse Otzaria's tests**: its engine has ~309 inline-line search tests
  (`rust/src/api/search_engine.rs`) and ~92 query tests (`hebrew_query.rs`); plan in
  scratchpad `logs/otzaria-test-cases.md` (first 30 cases already translated to our
  API). Paired readings: done (engine rule; hosts call
  se_reduce_paired_readings). Suspected gap to verify: maqaf counted as two words for distance.
- Cross-line (`cross_line`) and the sameSection scope are verified on the full DB (fullrun CI
  2026-11-13, `verify_xl_ss.py`: 36 sameSection + 36 cross-line queries, 0 failures; again on
  fullrun 46353395212, 2026-11-30, with Otzaria's heading-rule sections, `tantivy21`: 0 failures).
- **Full-DB results: fullrun run 46353395212 (2026-11-30, `tantivy21` / `fts14`; before: 43815271560)**: both rebuilds,
  FtsLib index, parity sets (no positions identical; positions identical hit sets), Otzaria
  5babbce hit counts classified by a line-level diff (`hitcount_diff.py`: footnotes and divine-name
  spellings are intentional differences; a few lines in the `mixed` rows unexplained), and search
  speed of all four engines in ONE job on one runner (comparable with each other, not with a user
  machine). Still pending: the first-page profile and the keep-marks build. CI reads results from
  the run logs (`gh api .../actions/jobs/<id>/logs`, bench-results printed as base64 tar in the
  report job): NetFree blocks artifact downloads.
- **First-page latency** (FTS-SPECS "First-page latency"): ours 350-420 ms vs Otzaria
  55-110 ms. Causes: per-search SQLite corpus open + cold first-use costs in the C# host;
  full-hit collection + sort of all hits. Built: corpus kept open (C# pool, Dart kept
  connection), hits arrive sorted (index sorted by position). **Never suggest top-K** (user's rule,
  2026-10-28): every hit is kept; speed comes from doing the work once, not from dropping hits.

- Benchmark span query vs FtsLib-style post-filter for very broad expansions.
- Relevance / generation order (`relevance.rs`) is scored AFTER the search, for the hits
  only, from the sinks' terms: the walks run inside scorer creation, so the terms exist
  only after collection. Otzaria's score depends on its query shape (tiers, phrase BM25,
  span bonus, fuzzy floors); phrases use tantivy's own `PhraseScorer` (made public).
  **Otzaria app checkout: `C:/Users/Public/Documents/otzaria`** (KleiKodesh/otzaria; pins
  otzaria_search_engine v5.0.0, same as the scratchpad copy): use it for parity checks.
  Otzaria's sources: `github.com/Otzaria/otzaria` (Dart) and
  `github.com/Otzaria/otzaria_search_engine` v5.0.0 (Rust `hebrew_query.rs`,
  `api/search_engine.rs`, `lexicons.rs`); clone them into the scratchpad to port.
- Done: result order option (catalog / Otzaria relevance / generation, `relevance.rs`);
  exact totals + per-book counts (`SearchResult::counts` / `count_batch`);
  cancellation (`CancelToken`, pull-based streaming); user regex `/.../` term kinds
  (Word; several words AND-ed, not Otzaria's Sequence, ABI 46; Line only in a book's text, rejected in library search since ABI 45); vocalized walks (keep_marks); ktiv_rules (otzaria / ftslib);
  truncated flag + relevance-needs-positions notice; positions snippets; Dart binding; full-DB side-by-side parity (16/17); FM sidecar; wordMatchMode;
  negative query (`ExcludeSpec`); תרגום ארמי as a HOST lexicon (Dart demo
  `translation_lexicon.dart`) and ראשי תיבות (host `acronym_lexicon.dart` + engine
  `phrase_alternatives`): app assets/dictionaries stay out of the engine.
- **Snippets from positions** (`positioned.rs`, `locate_lines`): the scan itself stays
  (FtsLib scores windows by character span and needs UTF-16/visible offsets), so the
  gain is bounded (15-24% on long lines, nothing on short ones); a cost rule picks the
  path per batch. Postings hold a term TWICE at one position when a paired reading
  repeats its word: dedup before matching words to positions.
- Trap: Git Bash / PowerShell mangle an ASCII `"` in args to Windows exes (רמב"ם became
  3 words). Test acronyms with the Hebrew ״, which the sanitizer folds to `"`.
- Otzaria's Acronyms.json has no רמב"ם entry (it has רמב"ן etc.); check the asset
  before assuming the code is wrong.

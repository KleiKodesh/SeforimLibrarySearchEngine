# C#: engine API, KitveiHakodesh app, demo and test project

[Back to README](../README.md)

- **Layout: three projects, each with a thin API.**
  - `csharp/SeforimSearch.Engine`: the engine API, ONE file (`Engine.cs`, netstandard2.0) over the
    simple C ABI (`engine-ffi/src/api.rs`, `semantic/ffi/simple.rs`). MessagePack only (the process
    switches at load): each request is written once straight into MessagePack, each reply decoded once
    into its typed class; hit batches, locate output, positions and documents columns are binary,
    read through spans. Words + per-word flags, no query syntax. Every search is cancellable (its
    CancellationToken, `SearchSession.Cancel`, `SeforimIndex.CancelCurrentSearch`; a new search on an
    index cancels the previous one).
  - `csharp/KitveiHakodesh`: all KitveiHakodesh logic over the engine, split by concern: `Db/`
    (seforim.db reading: `SeforimDbSqliteDataSource(dbPath)`, pooled `SeforimDbFtsCorpus` leases with
    line texts in catalog order, per-book reads + content hashes for updates, snippet texts with
    neighbours, placements, catalog order, book position ranges, footnotes as virtual ids, unreadable
    rows reported to `SeforimDbFtsUnreadableRows.Current`, the related-forms lexicon), `Build/` (index
    build, per-book updates, build memory), `Search/` (Core's coordinator, FtsLib's batch plan and
    snippet texts, query syntax, related forms). Its app API is `KitveiHakodeshSearch` (open on a
    seforim.db + index folder; `Build`, `StreamSearch`, `SnippetTexts`, `Search`, `Count`,
    `SubstringCandidates`, `Cancel`).
  - `csharp/KitveiHakodesh.Demo`: the KitveiHakodesh demo and test project. A thin CLI over the app
    API (`build`, `search`, `count`, `dump`, `substring`, `load`) and the C# tests (`selftest`).
  KitveiHakodesh itself runs on the engine through its own drop-in (`FtsLib.Tantivy`). No package is
  published: hosts import these projects as source.
- **Scope: what KitveiHakodesh's UI uses, nothing more** (user's rule): the C#
  package and demo carry Core's FTS operations (search, stream, snippet texts,
  status, progress, reset, lines / in-book search, index build / update), the user index set
  (KitveiHakodesh's folder indexes, issue #44), and semantic search: a Lucene vector index
  (`VectorKnnIndex`), Otzaria's own vector set for Otzaria libraries (`OtzariaVectors`: open,
  install, semantic search, host rows, book chunk keys) and the Meivin query model
  (`QueryModel`). Not on the C# side (the C ABI and Dart keep them; `NativeAbi.Expected`
  equals `SE_ABI_VERSION`): Otzaria's hybrid and downloader, user regex, the engine's
  relevance / generation ORDER, the all-matches snippet mode / find in an open text, async
  wrappers, the JSON wire format, word-level windows (`finish_windows`), text count batches,
  re-sort, release memory and FM auto-repair: no KitveiHakodesh caller uses them (its 'relevance' sort runs in its frontend on each hit's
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
  app writes the DB) and Core's trial-folder cleanup. The demo CLI keeps a
  second constructor `(engine, log)` over an index its `build` command made.
  Named differences from Core / FtsLib: a cap of 0 is uncapped (the engine's
  rule; FtsLib's `maxTermsPerFragment = 0` declines any fragment with a term;
  Core always passes 4000); FtsLib's `^` marker (spelling variants) becomes
  the engine's per-word ktiv with FtsLib's rules on that typed word
  (`TantivySeforimIndex.ApplyKetivMarkers`); a reset waits for one-shot
  searches in flight (and refuses new ones) before it closes the engine,
  where Core closes it under them.
  Selftest: substring find, coordinator lifecycle, related forms, `^`.
- **DB code** (`csharp/KitveiHakodesh/Db`), copied from KitveiHakodesh Core with namespace renames only:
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
  - every hit's descriptor is final when the hit is built: the batch's texts are read and located as
    their lines (`LocateLines` with each hit's index; on an index with positions the matched words
    come from the postings). An unreadable row on such an index stays a hit with an empty window
    (the index decided it) and is counted. Counting where the text decides (index without positions):
    the hits' texts are located batch by batch and the passing ones counted per book.
- **FtsLib's names in the app layer:** `FtsDocumentPlacement`,
  `SearchResult`, `SnippetDescriptor` (the query string is parsed by the
  app's `Search/FtsQuerySyntax.cs`, FtsLib's `QueryParser` rules, and goes to the engine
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
  Every line / book id a virtual id can reach is 64-bit in the hosts. Decoding gives back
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

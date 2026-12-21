# Dart side

Three folders:

| Folder | What |
|---|---|
| `seforim_search/` | The ENGINE API: one thin public file `lib/seforim_search.dart` over the simple C ABI (`engine-ffi/src/api.rs`): `Engine`, `Index` (open / call / search / writer), `SearchSession` (counts + first page in one pass, binary hit batches read as typed views, info, session ops, cancel; a new search cancels the previous), `Writer`, `Cancel`, `EngineError`; semantic in `lib/semantic.dart`. JSON wire format, encoded and decoded once. Nothing else is public. |
| `otzaria/` | ALL Otzaria-specific logic, by concern: `db/` (seforim.db over `package:sqlite3`, zstd, snippet texts, note ids, library), `build/`, `update/`, `lexicon/`, `text/`, `catalog/`, `query/`, `semantic/`, plus `engine/` (Otzaria's typed layer over the thin API: `SeforimIndex`, `SearchOptions`, sessions, workers) and `app/` (the thin app API `OtzariaLibrary` and the demo's commands). Barrel `package:otzaria/otzaria.dart`. |
| `otzaria_demo/` | The Otzaria demo AND test project: `bin/otzaria_demo.dart` only runs `runOtzariaCli` (the commands live in `otzaria/lib/src/app/`), and the app-level tests (`test/`) go through the app API. |

## Build and run

```
cargo build --release -p engine-ffi            # repo root → target/release/seforim_search_native.dll

cd dart/seforim_search
dart pub get
dart test                                      # finds ../../target/release automatically

cd ../otzaria_demo
dart pub get
dart test                                      # app-level tests
dart run bin/otzaria_demo.dart build  --native <path to dll> [--db seforim.db] [--index dir] [--max-lines N] [--keep-marks] [--no-positions]
dart run bin/otzaria_demo.dart search --native <path to dll> [--index dir] [options] <query>
```

Library lookup:
- **Native engine:** the `--native` path, else the `SEFORIM_SEARCH_NATIVE` env var, else the OS loader search path. The file is `seforim_search_native.dll`, `libseforim_search_native.so` or `libseforim_search_native.dylib`. On iOS it is taken from the process.
- **libzstd:** the `--zstd` path, else the `ZSTD_LIB` env var, else the platform names. On Windows the last fallback is Git for Windows' `C:\Program Files\Git\mingw64\bin\libzstd.dll`.
- **DB:** `--db`, else `%APPDATA%\otzaria\books\seforim.db`, else Zayit's DB.
- **SQLite:** `package:sqlite3` 3.x bundles SQLite through build hooks, so no DLL is needed.

Run `search` with no options to see the full option list.

## Engine API (`package:seforim_search`)

```dart
Engine.load(path);                               // optional; else SEFORIM_SEARCH_NATIVE / native asset / OS lookup
Engine.about();                                  // {abi, engine, wire}
final index = Index.open(dir, kind: 'lines', create: true, schema: spec);
index.call({'op': 'info'});                      // any index op (JSON in, JSON out); callBinary for binary replies
final w = index.writer({'heap_bytes': 50000000});
w.feed(Writer.feedPackedLines, bytes: packed); w.op({'op': 'delete', 'line_id': 7}); w.commit('payload');
w.mergeAndClose();                               // or resortAndClose(books, cancel:, progress:)
final s = index.search({'terms': [...], ...}, fields: HitFields.standard, cancel: Cancel());
final batch = s.next();                          // HitBatch: positions / lineIds / bookIds / ... typed views, counts
s.info(); s.call({'op': 'pull', 'min_hits': 1000}); s.cancel(); s.close();
// a new search on an index cancels the previous one (cancelPrevious: false keeps it)
final o = SemanticObject.open('vectors', path, {'index': index.handle}); o.call('search', {...});
```

Errors throw `EngineError(code, message)` (code: other, cancelled, staleResume,
needsRebuild, newerEngine). Handles are closed by `close()` or a finalizer.

## App API (`package:otzaria/otzaria.dart`: `OtzariaLibrary`)

```dart
OtzariaLibrary.loadEngine(nativePath);
final st = OtzariaLibrary.status(indexDir);       // missing / building / ready / outdated / unreadable
if (OtzariaLibrary.needsBuild(indexDir)) {
  await for (final p in OtzariaLibrary.buildOrUpdate(dbPath, indexDir)) print(p);
}
final app = await OtzariaLibrary.open(indexDir, dbPath: dbPath);
await for (final page in app.search(options, pageSize: 50, withCounts: true)) { /* page.results */ }
app.cancel();                                    // also: a new search cancels the previous one
await app.counts(options); await app.findInBook(bookId, words); await app.texts(ids);
await app.close();
```

Below it, `app.library` (`SeforimLibrary`: user documents, semantic, resort)
and the typed engine layer (`SeforimIndex`, `SearchOptions`, `SearchSession`,
`SearchWorker`) stay public:

```dart
final index = SeforimIndex.create(dir, const IndexOptions(positions: true, keepMarks: false));
final w = index.openWriter();
w.add(LineDocument(lineId:, position:, bookId:, text:)); w.commit('payload'); w.mergeAndClose();
final s = index.search(SearchOptions(terms: [WordSpec('word')], grammarPrefixes: true, contextWords: 8));
s.hitCount; s.hits(offset, count); s.locateBatch(texts); s.counts(); s.takeNewTerms(); s.close();
index.search(options, cancel: t);                // t = SearchCancelToken(); t.cancel() -> SearchCancelledException
```

- **Vector set install / verify** (`vector_set.dart`, issue #18). Finding and downloading a release
  (GitHub lookup, release naming, base or delta chain) is the host app's own work (Otzaria keeps its
  downloaders); the host expands the downloaded segment with `expandOxv` and
  `VectorSetWriter(dir).install(segmentPath, manifestJson)` installs a base or a delta in the engine (`installVectorSegment` = `se_vectors_install`, Otzaria's
  sidecar install: block CRCs, header vs manifest, a delta's tombstones / duplicates / foreign links) as the
  set directory Otzaria lays out (`segments/`, `gen-NNNNNN/set.json` + `.del` / `.links`, `CURRENT` /
  `PREVIOUS`, `.lock`). `verifyOxv(path, manifestJson:)` = `se_oxv_verify`. Both take a
  `SearchCancelToken` (`cancel:`); the install checks the release against the candidate's model.json
  (`expectedModelJson`). `VectorSetWriter(dir, worker: w)`
  runs the install on a `SearchWorker` isolate (`w.installVectorSegment`, `w.verifyOxv`); without a worker
  it runs on the calling isolate (it hashes the whole segment).
- **Lexical search expansion** (Otzaria's lexical.db / MagicDictionary, `LexicalDictionary` over the
  host's `SqlReadConnection`; `LexicalDb` in `otzaria` = `package:sqlite3`; never in the
  engine): `LexicalDb.open(path)` / `tryOpen` (null when
  missing or not a lexical.db) opens Otzaria's `lexical.db` read-only (Otzaria ships it next to seforim.db
  and loads it when present; the host passes the path). `recallForms(word)` (searched) and
  `highlightForms(word)` (blacklisted lemmas left out) give Otzaria's forms, at most 32 per word;
  `formsFor(word)` splits them into marked / unmarked. The expansion step
  `db.expand(options, {index: word, ...}, phraseWords: {...})` fills each chosen word's
  `WordOptions.lexicalForms` / `unmarkedLexicalForms` and sets `lexicalFuzzy`; phrase words get Otzaria's
  256-term budget as their cap. Opt-in per word: the host passes the words that take forms; Otzaria's
  mapping is every word of its approximate (fuzzy) mode while lexical.db is loaded (the demo's
  `--lexical path` with `SearchMode.fuzzy`). `TranslationLexicon` (Aramaic translation) and the
  lexicon text rules (`normalizeLexiconWord`, `foldPresentationForms`, `sortedKeys`) live in the
  package too.
- **Offsets.** `Snippet.start`, `end` and the marks are UTF-16 offsets, so they index Dart strings directly.
- **Errors.** In `otzaria`, engine failures throw `SeforimEngineException` (`SearchCancelledException`, `StaleResumeException`), typed from the engine's `EngineError`.

## Host API (`package:otzaria/otzaria.dart`)

The ready-made layer a screen calls directly; seforim.db is read by line id
through a `SeforimDataSource` (the engine itself stays free of SQLite, and so
does this package). A host with its own database layer implements the
interface over it (one connection, its own sqlite library); otherwise
`package:otzaria` gives `SeforimDb` and `openSeforimLibrary`.

A host whose layer is SQLite only plugs in its CONNECTION: `SeforimSqlDb(path,
opener)` holds every seforim.db query (schema probe, catalog order, notes
books, snippet texts, the line feed, reopen on a DB change) and reads through
the host's `SeforimSqlConnection` (`select` rows as column lists, `execute`,
`close`, and `decodeFrame`: the host's zstd decoding of line content with the
DB's `zstd_dict`). `SeforimDb` is that class over `package:sqlite3`; the
Otzaria app plugs in its own connection and codec. Otzaria's lexical.db reads
the same way: `LexicalDictionary(SqlReadConnection)`; `LexicalDb.open(path)`
is the `package:sqlite3` one.

`SeforimDataSource` members: display reads (`FutureOr`, caller's isolate)
`lineTexts`, `snippetTexts` (short rows: +-2 non-empty same-book neighbours),
`lineLocations`, `heRefs`, `bookTitles`, `sectionsOf`; build reads
(synchronous, on the build isolate) `catalogBookOrder`, `bookLineCount`,
`bookLineCounts`, `bookLines`, `hasNotes`, `checkNoteIds`, `fingerprint`,
`bookContentHashes`; `close`. A build gets a `SeforimDataSourceOpener` (a
sendable function that opens the source on the build isolate, e.g.
`SeforimDb.opener(path)`).

```dart
// typed state: missing / building (searchable so far, resumable) / ready
// (skippedBooks: books the build could not read) / outdated (incl. a format bump) / unreadable
final st = SeforimLibrary.indexStatus(indexDir);
if (st.state == IndexState.unreadable) throw st.error!; // IO error / lock: never rebuilt for it
if (SeforimLibrary.needsBuild(indexDir)) { // missing, building (stopped) or outdated
  await for (final p in SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), indexDir)) {
    print(p); // stage (indexing / merging / fmSidecar / updating / done), done / total lines
  }
}
final lib = await SeforimLibrary.open(indexDir, source: myDataSource);
// or: await openSeforimLibrary(indexDir, dbPath: dbPath) (package:otzaria)
await for (final page in lib.search(SearchOptions(query))) {
  // page.results: SearchHit = book title, line index, ref, text, snippet + highlights,
  // short-row context; page.hitCount (total once page.complete)
}
// a results page: load more with offset, stop texts at limit, exact counts
// (total + per book) on the last page, all from ONE search
lib.search(SearchOptions(query), offset: 50, limit: 50, withCounts: true);
// every occurrence marked (user regex), Otzaria's grouping on the host,
// the matched index terms per page (highlight an opened book with findInText)
lib.search(options, matchMode: SnippetMatchMode.allMatches, grouping: Grouping.sameSection);
await lib.resort(appBookOrder); // the host's own catalog order (one merge)
final counts = await lib.counts(SearchOptions(query)); // exact total + per book
final inBook = await lib.findInBook(bookId, words);     // every occurrence, by line
await lib.close();
```

- `buildOrUpdateIndex`: a fresh build (catalog order, notes books, sections,
  no-cross flags, one merged segment, FM sidecar) when the index is missing
  or unreadable, else the per-book update (`book.contentHash`, issue #29);
  runs on its own isolate, cancellable (`cancel:` future). A cancelled or
  failed build removes the half-built directory.
- `optional: true` (hook user-define): when no native library can be had
  (no file, no pinned prebuilt, no cargo) the build bundles nothing instead of
  failing; the app then must not load the engine.
- Below it, public for hosts that need them: `SnippetTextCache`, the note id
  scheme, `updateChangedBooks`, `buildIndexFromDb` (all over
  `SeforimDataSource`); `SeforimDb` (schema probe, zstd) in
  `otzaria`, which the demo re-exports.

### User documents (issue #44)

A user index beside the library holds host documents (text files, PDFs):

```dart
await lib.openUserIndex(userDir, create: true);    // or SeforimLibrary.open(..., userIndexDir:)
final txt = await UserDocuments.fromTextFile(path); // key = path, stamp = fileStamp
var pdf = UserDocuments.fromPdfPages(pdfPath, UserDocuments.fileStamp(pdfPath), pagesFromApp);
if (pdf.isEmpty) {                                  // scanned: Otzaria's OCR sidecar
  pdf = UserDocuments.fromPdfPages(pdfPath, pdf.stamp, await UserDocuments.pdfSidecarPages(pdfPath));
}
await lib.updateUserDocuments(put: [txt, pdf], delete: removedPaths); // one commit, merge, FM sidecar (threads: / lowPriority: = economy indexing)
final docs = await lib.documents();                 // key, stamp, book id, lines (indexed paths + stamps)
// searches read both (SearchOptions.sources: all / library / user);
// a user hit has userSource (key, locator = PDF page, line), its text and
// snippet from the user index, short-row context from the same document
```

- `UserDocuments.textLines` (Otzaria add_text_book): split on `\n` (a final
  `\r` dropped), text kept as is; a `<h` line opens the next section and is
  no-cross; locator = line number.
- `fromPdfPages` (Otzaria add_pdf_book): each page split on `\n`, every line
  `normalizePdfTextForIndexing` (port: HTML strip with Otzaria's sup/sub rule,
  invisibles, presentation forms, marks, whitespace) and dropped when
  `isProbablyGarbagePdfText` (port; needs the native library for the
  paired-readings step); locator = page index, section = page index + 1 (our
  sections start at 1); a dropped line keeps its slot as an empty line, so no
  phrase crosses it while its neighbours still join their other side
  (Otzaria's rule). No kept line:
  `pdfSidecarPages` (`<pdf>.txt` or `.txt` for the extension, split on form
  feed), else the host records the empty book (Otzaria's marker is app
  bookkeeping).
- Stamps: `contentFingerprint` / `contentFingerprintBytes` = Otzaria's
  `textHash` (FNV-1a 64 over the raw UTF-8, never 0; `fingerprintHex`);
  `fileStamp` = FNV-1a of path, size and mtime. The stamp is the host's
  string; compare it with `documents()` to find changed files.
- Worker level (`SearchWorker`): `openUserIndex`, `closeUserIndex`,
  `hasUserIndex`, `documents`, `lineSources`, `lineTexts`, `openUserWriter`
  (`AsyncIndexWriter.putDocument` / `deleteDocuments`, commit,
  `mergeAndClose`), `buildUserFmSidecar`, `reloadUser`, `info`.
- sameSection grouping keys a user line by document + locator (one PDF page).
- A grouped hit's siblings carry their `userSource` too (a sibling in a user PDF opens at its page).

## Otzaria → engine mapping

The current Otzaria app is [github.com/Otzaria/otzaria](https://github.com/Otzaria/otzaria). Its query building is in the Rust package `otzaria_search_engine`. Its Dart model is in `lib/search/models/search_configuration.dart` and `lib/search/search_query_builder.dart`. The mapping is in `otzaria/lib/src/query/otzaria_query.dart`.

| Otzaria | Engine |
|---|---|
| `SearchMode.exact` | Only the 5 exact-mode options are kept: grammatical prefixes/suffixes, prefixes, suffixes, ktiv. |
| `SearchMode.advanced` | All options, plus alternatives. |
| global options / `wordOptions` | The global options become `SearchOptions`' own fields; a word whose options differ gets only the differing fields in `SearchOptions.words[i]` (`WordOptions`, null = inherit). The query goes as one string; the engine parses it with FtsLib's rules. |
| `SearchMode.fuzzy` | Each word sent as `word~N` (N 1..2) in the query string. |
| `negativeQuery` / `negativeScope` | `SearchOptions.exclude` (`ExcludeOptions`): the negative words as their own all-words query with the positive distance and order (as Otzaria passes `negativeDistance: distance`, `negativeScope: proximityScope`); scope paragraph = whole line without limits, scope section is the engine's (`ExcludeOptions.sameSection`: the index keeps each line's section id, `line_toc.tocEntryId` at build; a section holding every negative word is dropped whole; a line without a section is its own). Options are per negative word (`ExcludeOptions.words`): `OtzariaSearch.negativeWordOptions` takes Otzaria's negativeSearchOptions as the app sends them (each word its full option set, absent = none; null = the global options), `negativeAlternativeWords` joins a word's slot, the Aramaic-translation option adds its translations there, and the acronym option sends the negative query's acronym phrases as `ExcludeOptions.phraseAlternatives`. Demo: `--exclude "a,b c" [--exclude-options grammar-prefixes,ktiv,...] [--exclude-scope distance|paragraph|section]`. |
| `wordMatchMode` / `wordMatchCount` | `SearchOptions.wordMatch` (`WordMatch.anyWord()` ...), passed as the user set it: the engine computes Otzaria's `min_words` (anyWord 1, mostWords n/2+1, atLeast N) over the slots it searches; distance, order and spacing are then not applied, as in Otzaria. Advanced mode only. |
| קידומות דקדוקיות / סיומות דקדוקיות | `grammarPrefixes` / `grammarSuffixes`. Prefixes are Otzaria's three slots (ו מ דא כש כ ב ש ל ה ד, then כש כ ב ש ל ה ד, then ה). As in Otzaria, a root under 3 letters takes none unless it is an acronym (has `"`): the engine's walk rule, per form. Suffixes are Otzaria's table, with final letter → base form (מלך → מלכים) and final ה → ת/ות (תורה → תורתו). |
| קידומות / סיומות | `advancedPrefixes` / `advancedSuffixes`, plus `prefixMaxLetters` / `suffixMaxLetters`. |
| כתיב מלא/חסר | `ktivMaleHaser` (Otzaria's י/ו rules: אותו ↛ אות, שבת ↛ שבות, מצות ↔ מצוות) |
| חלק ממילה | `partOfWord`, plus `partOfWordMaxLetters` |
| שגיאות כתיב | `spellingErrors` + `typoMode`: `TypoMode.otzaria` (default) = exactly Otzaria (edit distance 1 for a lone 4+-letter word with typo only; else its sampled list; 3 letters confusions only); `TypoMode.fullEdit1` = edit distance 1 in every combination. |
| קידומות / סיומות ארמיות | `aramaicPrefixes` / `aramaicSuffixes` |
| התעלם מגרשיים | `ignoreQuotes`. Without it a word typed with no quote still finds the quoted form (רמבם → רמב"ם), as Otzaria's quote-free twin, done in the walk; `exactQuotes` turns that off. |
| `grouping` sameSection / identicalText | Host-side (`lib/grouping.dart`), as Otzaria's `GroupCollector`: groups over the raw hits, section = `line_toc.tocEntryId` read from SQLite by line id (`SeforimDb.sectionsOf`; none = alone), identical text = Otzaria's `line_dedup_hash` (letters and digits, at least 12 Hebrew letters, else alone); groups in order of their first member, a page counts groups, up to 10 siblings per card; the representative is the first member whose snippet passes. Identical text reads up to `--group-scan` hits (default 20000) and marks counts as a lower bound past that. Demo: `--group section\|identical`. |
| facets, results tree, `searchAndCount*` / SearchPageResult, count status | Host-side (`lib/facets.dart`, issue #11). `facetCounts` = Otzaria's `FacetHelper.buildFacetCountsFromBookCounts` over `HitCounts.byBook` and the category tree read from seforim.db (`Catalog.read`; keys `/`, category title paths, book facet = category path + `/` + book id). `navigationRows` = Otzaria's `SearchNavigationTree` rows (zero-count rows hidden unless selected or on the way to a selection, fixed top-category order then `normalizeOrder`, a category's books after its subcategories (the filter list: own books first, as Otzaria), filter mode from 2 chars with `normalizeBookTitle`). `SearchPage.take` = one snapshot: completes the count when it needs texts (`completeCounts`), then totals + category counts + one page grouped by book then section (`groupPage`, sections from `line_toc`). `countStatus`: truncated (expansion cap hit) > partial (not every hit counted yet) > exact. Deviations: book key = book id, no dimension facets (base / era / author) or external-library roots, sort ties broken by id. |
| ראשי תיבות | Host-side port of Otzaria's `AcronymLexicon` (`lib/acronym_lexicon.dart`) over `assets/Acronyms.json`, with its rule from `acronym_alternatives`: only when the whole query is one acronym (→ its multi-word expansions) or one known expansion (→ its acronyms). Sent as `SearchOptions.phraseAlternatives` (`PhraseOptions`). A decoded acronym gets ignore-gershayim (Otzaria's index has a quote-free twin token; ours keeps the quote). Demo: `--acronym --acronyms path`. Measured: רבי משה בן נחמן 557 → 16,781 lines. |
| תרגום ארמי | Host-side port of Otzaria's `TranslationLexicon` (package `TranslationLexicon`) over the app's `assets/dictionary.json`: both directions, single-word glosses only, cap 16, appended to the word's `WordOptions.alternatives`, as Otzaria's `translation_alternatives`. Demo: `--translation --dictionary path`. |
| ניקוד / טעמים (match the typed marks) | `matchNikud` / `matchTeamim` (global or per word): Otzaria's rule (typed marks of the class required, untyped free) and its vocalized mode (only lines that carry a mark). Needs an index built with `--keep-marks`; without the options such an index searches exactly like the mark-stripped one. |
| `distance` (gap), default scope "in order" | `SearchOptions.proximity = Proximity.ordered([distance, ...])`: the engine's own Otzaria proximity (each pair at most `distance` words apart, in order); positions index = span query, no-positions index = validated on the text by the locator, same lines. |
| `customSpacing` | `Proximity.ordered(gaps)`, gap i = `customSpacing[i]`, a missing pair = the largest custom value (Otzaria's `resolve_gaps`); any order is ignored with it, as in Otzaria. |
| word indexes, dropped words | Index i = the i-th word as typed (the demo's split words joined by spaces), so `wordOptions`, `alternativeWords` and the gaps are sent as the user set them. The engine maps an override to every part of a word its separators split, and cuts the words it cannot search (one letter, 30+ letters, no letters) out of the proximity, merging their gaps (`g0 + g1`; any order: window minus one per dropped word). |
| `anyOrder` | `Proximity.anyOrder(distance)`: all words inside one window of (k-1)(distance+1) positions, each at its own word (Otzaria's `Proximity::any_order`). |
| `alternativeWords[i]` | `SearchOptions.words[i].alternatives`. In the CLI, write `a,b`. |
| scope `sameParagraph` | Leave out `--distance` limits. A line is the paragraph unit. |
| `sortBy` (`ResultsOrder`) | `SearchOptions.order`: `ResultsOrder.catalog` (default; positions come from the catalog-tree walk at build time), `.relevance` (Otzaria's score, computed by the engine; phrase / proximity / multi-word fuzzy need a positions index), `.generation` with `SearchOptions.bookGenerations` (book id to Otzaria's per-book `generationOrder`, which the app computes; the demo does not port that, so its `--order` takes `catalog` or `relevance`). |
| book/category facets | `--book TEXT`: the book ids whose title or an ancestor category title (`category_closure`) matches go to the engine as `SearchOptions.books` (filtered search on the indexed `book_id`). |
| `limit` / `offset` | Counted over results that pass the snippet filters, as Otzaria's pages are. |
| query sanitizing | Same rules: ״→", ׳→', maqaf and `-` → space, an edge `"` is dropped, `''`→". Any numeric entity (decimal or hex, `;` optional) decodes to its char first; a named entity is a separator (as the engine scanner treats every entity); every char the engine's scanner does not keep in a word (comma, period, ...) becomes a space; presentation forms U+FB1D..FB4F fold to letters + marks. Exact mode keeps only Otzaria's exactWordOptionKeys (grammatical prefixes / suffixes, full/defective, partial word, typo tolerance). |
| result `title` / `reference` / snippet | Book title, `line.heRef`, and the snippet with `⟦marks⟧`. A short window (`isShort`, KitveiHakodesh's `SnippetFlagShort`) keeps the window located over its line and is shown with its same-book ±2 neighbour lines as plain context (`SeforimDb.snippetTexts`, one SQL statement per page; rendered as KitveiHakodesh's `withContext`; seforim.db knowledge stays out of the engine). |

### Gaps: what Otzaria does that the engine/demo can't (yet)

- Scope `sameSection` (demo `--scope section`) and cross-line matching (demo `--cross-line`; hits with
  `nextLineId` are located with `locatePairs`) are built in the engine, not yet tested.
- **Regex queries** (`/…/`), the semantic and smart query modes.
- **Totals.** `hitCount` counts lines *before* the distance/order filter. The exact total and per-book counts
  come from `counts()`: exact at once when no text-level check applies (`countNeedsText` false), else after
  feeding every hit's text with `countBatch` (the demo's `--count`).
- **Nikud / te'amim matching** works only on a `--keep-marks` index (the engine returns an error otherwise). The default index strips marks.

## Demo specifics and simplifications

- **Catalog order.** Categories are sorted by `(orderIndex<0, orderIndex)`. Within a folder, books with `isBaseBook` come first, then subfolders, then the remaining books by `orderIndex`. The C# demo also matches base texts by normalized title (`SeforimDbBookTreeOrder` + `CatalogTextNormalizer`), which is not ported, so order can differ slightly for folders whose base book lacks `isBaseBook`.
- **Content decoding.** This follows CLAUDE.md:
  - The decision is made on the runtime type: `Uint8List` is a zstd frame, and a `String` starting with `KLUv` is tried as a base64 frame.
  - The dictionary is chosen by the ID embedded in the frame and dictionary headers.
  - Output is capped at 16 MB.
  - There is no viable pub.dev zstd package with dictionary support, so `lib/zstd.dart` binds `ZSTD_decompress_usingDDict` from the system libzstd.
  - Plain-text DBs, both schema < 6 and split-but-uncompressed, need no libzstd.
- **Index payload and lifecycle.** The build stores `{"lines":N,"db":"size|mtime",...}` as the final commit payload
  (`ready`). Its intermediate commits (every `linesPerCommit` lines, at a book boundary) carry
  `{"building":true,"lines":N,"books":B,"db":...,"positions":..,"keep_marks":..,"max_books":..,"skipped":[...]}`:
  the committed lines are searchable while it runs, and `SeforimIndexBuilder.status` /
  `SeforimLibrary.indexStatus` read `IndexState.building` (not "not built"). An error, crash or cancel
  never deletes the directory (a cancel commits the finished books); the next build of the same DB,
  options and `maxBooks` resumes after the last committed book (anything else is deleted and rebuilt).
  A book whose lines cannot be read is skipped with its positions reserved, recorded in the final
  payload (`skipped` with the error, `pending`) and in `IndexStatus.skippedBooks`; the next per-book
  update (`ensure` / `buildOrUpdateIndex`) writes it. Both payloads carry `"format"` (`indexSchemaVersion`):
  a different stamp, or an index the engine refuses for its format / schema ("rebuild" errors), is
  `IndexState.outdated` (reason `format`) and rebuilt; an index without the stamp (built before it) is
  judged by its other fields. An index that cannot be opened for another reason (IO error, lock,
  permission, damaged file) is `IndexState.unreadable`: `needsBuild` is false for it and `ensure` fails with
  `IndexUnreadable` instead of rebuilding.

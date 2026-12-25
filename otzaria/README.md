# Dart side

| Folder | What |
|---|---|
| `otzaria/lib/` (package `otzaria_search`) | `dart:ffi` binding to `seforim_search_native` (the C ABI in `engine/src/ffi.rs`; `lib/native.dart`), the API over it (mirrors the C# `kitveihakodesh/lib`), the host layer (`seforim_db.dart`) over a pluggable `SeforimDataSource`, and `seforim_db_sqlite.dart`: the ready-made sqlite side (`SeforimDb` = `SeforimSqlDb` over a `package:sqlite3` connection + zstd (the engine's own by default, or the host's), `defaultDbPath`, `openSeforimLibrary`, `LexicalDb`) and Otzaria's text / query helpers. |
| `otzaria/demo/` (`otzaria_demo`) | A console app that does what Otzaria's full-text search does, on this engine. It reads seforim.db with `package:sqlite3` and decodes zstd through the engine (`se_zstd_*`), or a libzstd given with `--zstd` / `ZSTD_LIB`. Its `test/` folder holds the tests of `otzaria/lib`. |

## Build and run

```
cargo build --release -p seforim-engine            # repo root → target/release/seforim_search_native.dll

cd otzaria/demo
dart pub get
dart test                                      # finds ../../target/release automatically
dart run bin/otzaria_demo.dart build  --native <path to dll> [--db seforim.db] [--index dir] [--max-lines N] [--keep-marks] [--no-positions]
dart run bin/otzaria_demo.dart search --native <path to dll> [--index dir] [options] <query>
```

Library lookup:
- **Native engine:** the `--native` path, else the `SEFORIM_SEARCH_NATIVE` env var, else the OS loader search path. The file is `seforim_search_native.dll`, `libseforim_search_native.so` or `libseforim_search_native.dylib`. On iOS it is taken from the process.
- **zstd:** none to install: seforim.db's frames decode through the engine's own zstd (`se_zstd_*`, ABI 81). A libzstd file is used only when given (`--zstd` path or the `ZSTD_LIB` env var).
- **DB:** `--db`, else `%APPDATA%\otzaria\books\seforim.db`, else Zayit's DB.
- **SQLite:** `package:sqlite3` 3.x bundles SQLite through build hooks, so no DLL is needed.

Run `search` with no options to see the full option list.

## API (`package:otzaria_search`)

```dart
SeforimNative.load(path);                       // optional; otherwise loaded on first use
final index = SeforimIndex.create(dir, const IndexOptions(positions: true, keepMarks: false));
final w = index.openWriter(heapBytes: 50000000, threads: 0);
w.add(LineDocument(lineId:, position:, bookId:, text:));   // bare minimum: placement comes from SQLite
w.delete(lineId); w.commit('payload'); w.rollback(); w.mergeAndClose(); w.close();   // mergeAndClose(cancel: token), buildFmSidecar(cancel: token) can be stopped
index.buildFmSidecar();  // after mergeAndClose: FM-index for leading-* words (index.hasFmSidecar)
index.info();                                   // IndexInfo(numLines, positions, keepMarks, payload)
SeforimIndex.exists(dir); SeforimIndex.open(dir); SeforimIndex.nativeVersion;
SeforimIndex.reducePairedReadings(query);        // (X) [Y] -> Y, the engine's own rule, before numbering words

// The public API: the query string (FtsLib syntax * ? % ~N | stays in it),
// options for every word, and per-word overrides (null = inherit).
final s = index.search(SearchOptions('תורה שלו* שבת~1 משה | אהרן',
    grammarPrefixes: true, prefixMaxLetters: 4,
    words: {0: WordOptions(ktivMaleHaser: true, alternatives: ['אורייתא'])},
    maxWordDistance: 5, requireOrdered: false, contextWords: 8));
// low-level form (slots built by hand): index.searchRequest(SearchRequest(groups: [...]))
s.hitCount; s.hits(offset, count); s.allHits();          // PlacedHit(position, lineId, bookId), in SearchOptions.order (catalog by default)
// hits: negative offset / count throw ArgumentError; allHits(pageSize:) must be > 0 (checked at the call)
s.locateBatch(texts); s.locate(text);                    // Snippet? (null = filtered out)
s.countNeedsText; s.countBatch(texts); s.counts();       // exact totals: HitCounts(total, byBook, validated, exact)
index.search(options, cancel: t);                       // t = SearchCancelToken(); t.cancel() -> SearchCancelledException
s.takeNewTerms();                                        // term table, indexed by SnippetMark.termId
s.close(); index.close();
```

- **Lexical search expansion** (Otzaria's lexical.db / MagicDictionary, `LexicalDictionary` over the
  host's `SqlReadConnection`; `LexicalDb` in `seforim_db_sqlite.dart` = `package:sqlite3`; never in the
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
- **Freeing.** Every handle (index, writer, search) has a `NativeFinalizer`. `close()` frees the handle and detaches the finalizer, so a handle is never freed twice, and calling `close()` again does nothing.
- **Lifetimes.** A writer or session keeps a reference to its index, so the index cannot be garbage-collected first. An explicit `index.close()` must still come last.
- **Before deleting or replacing an index folder** use the waiting close: `index.closeAndWait()` (blocking: off the UI isolate) or `SearchWorker.close()` / `closeShared()`, which call it on the worker's isolate. The plain `close()` and the finalizer never wait, so a background sidecar repair may still write to the folder for a moment after them.
- **Errors.** Native failures throw `SeforimEngineException`, carrying the message from `se_last_error`.

## Host API (`package:otzaria_search/seforim_db.dart`)

The ready-made layer a screen calls directly; seforim.db is read by line id
through a `SeforimDataSource` (the engine itself stays free of SQLite, and so
does this package). A host with its own database layer implements the
interface over it (one connection, its own sqlite library); otherwise
`package:otzaria_search/seforim_db_sqlite.dart` gives `SeforimDb` and `openSeforimLibrary`.

A host whose layer is SQLite only plugs in its CONNECTION: `SeforimSqlDb(path,
opener)` holds every seforim.db query (schema probe, catalog order, notes
books, snippet texts, the line feed, reopen on a DB change) and reads through
the host's `SeforimSqlConnection` (`select` rows as column lists, `execute`,
`close`, and `decodeFrame`: the host's zstd decoding of line content with the
DB's `zstd_dict`). `SeforimDb` is that class over `package:sqlite3`; the
Otzaria app plugs in its own connection and codec, or keeps `SeforimDb` and plugs in only
its own sqlite open and zstd (roadmap G11; no system library needed):

```dart
// zstd: the engine's own by default (ZstdDecoders.engine()); the host's library with
// zstd's C API (Otzaria: openZstandardLib of package:zstandard_native), a libzstd
// file (ZstdDecoders.system), or any ZstdFrameDecoder factory. openDatabase: the
// host's own package:sqlite3 open. Top-level functions: they go to the build isolate.
SeforimDb.open(path, zstd: ZstdDecoders.library(openZstandardLib), openDatabase: openUntrustedReadOnlyDatabase);
SeforimDb.opener(path, zstd: ZstdDecoders.library(openZstandardLib));
```

Several databases as one library (roadmap G5: Otzaria's seforim.db, its attached
databases and user_books.db, same schema): `CompositeSeforimDataSource` over parts,
each with a STABLE slot (0..63) the host keeps for that database across runs. A part's
ids (each below 2^30) become `(slot << 30) + id` (`compositeLineId` / `compositeBookId`
/ `compositeSectionId`, footnotes re-encoded around them; slot 0 keeps its own ids, so
an index of the main DB alone stays valid); every read goes to the part of each id and
comes back with composite ids; the catalog order is the parts' orders one after the
other. One index holds every part; the per-book update follows each part's
`book.contentHash`.

```dart
final open = CompositeSeforimDataSource.opener([
  (slot: 0, open: SeforimDb.opener(seforimDb)),
  (slot: 1, open: SeforimDb.opener(attachedDb)),   // the host's slot for this database
  (slot: 63, open: SeforimDb.opener(userBooksDb)),
]);
await SeforimLibrary.buildOrUpdateIndex(open, indexDir).drain();
final lib = await SeforimLibrary.open(indexDir, source: open(), opener: open, closeSource: true);
final (:slot, :localId) = splitCompositeLineId(hit.lineId); // which database, its own line id
``` Otzaria's lexical.db reads
the same way: `LexicalDictionary(SqlReadConnection)`; `LexicalDb.open(path)`
is the `package:sqlite3` one.

`SeforimDataSource` members: display reads (`FutureOr`, caller's isolate)
`lineTexts`, `snippetTexts` (short rows: +-2 non-empty same-book neighbours),
`lineLocations`, `heRefs`, `bookTitles`, `sectionsOf`; build reads
(synchronous, on the build isolate) `catalogBookOrder`, `bookLineCount`,
`bookLineCounts`, `bookLines`, `hasNotes`, `checkNoteIds`, `fingerprint`,
`bookContentHashes`; `close`. A build gets a `SeforimDataSourceOpener` (a
sendable function that opens the source on the build isolate, e.g.
`SeforimDb.opener(path)`). `SeforimLibrary.open` takes the same opener: `Grouping.identicalText` reads
the hits' `lineTexts` on background isolates, each through a source of its own (at most four), closed
when the grouping ends and before `close()` completes.

```dart
if (SeforimLibrary.needsBuild(indexDir)) {
  await for (final p in SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(dbPath), indexDir)) {
    print(p); // stage (indexing / merging / fmSidecar / updating / done), done / total lines
  }
}
final lib = await SeforimLibrary.open(indexDir, source: myDataSource, opener: SeforimDb.opener(dbPath));
// or: await openSeforimLibrary(indexDir, dbPath: dbPath) (seforim_db_sqlite.dart)
await for (final list in lib.search(options)) {     // runs once, to its end
  // list: ResultList = length (rows), hitCount, complete; usable at once, longer each time
}
// the rows on the screen, in any order (scroll, load more): SearchHit = book title,
// line index, ref, text, snippet + highlights, short-row context. No search runs.
final hits = await lib.rows(list, 50, 50);
// the last list: list.counts (exact total + per book), list.terms (matched index
// terms, for findInText), list.truncated
// every occurrence marked (user regex); rows = groups (Otzaria's grouping, on the host)
lib.search(options, matchMode: SnippetMatchMode.allMatches, grouping: Grouping.sameSection);
final counts = await lib.counts(SearchOptions(query)); // exact total + per book
final inBook = await lib.findInBook(bookId, words);     // every occurrence, by line
await lib.close();
```

- `buildOrUpdateIndex`: a fresh build (catalog order, notes books, sections,
  no-cross flags, one merged segment, FM sidecar) when the index is missing
  or unreadable, else the per-book update (`book.contentHash`, issue #29);
  runs on its own isolate, cancellable (`cancel:` future). Nothing changed
  (`bookUpdateNeeded`): done at once, without the update lock. The stream
  ends when the update is committed; its background merge runs on behind it
  (searches switch to the merged segment). `bookOrder:` the host's book
  order for the build, the update and its repack (`indexBookOrder`): an
  index in another order (built before it was given, or the catalog order
  changed with no content change) counts as work and is repacked into it, so
  the host never re-sorts (`SeforimLibrary.resort` is gone); `threads:` / `lowPriority:` the writers'
  resources (economy mode). The build is stamped with the database as of its
  start (fingerprint, per-book hashes, order), commits whole books and
  resumes after the last committed one when cancelled or killed (a failed
  build removes what it built); a row it cannot decode is indexed empty and
  reported (`SkippedLine`, `onSkip:`, `BookUpdateReport.skipped`). An error
  of the source itself (its reads throw: seforim.db is gone, or was replaced
  by another database, `SeforimDbReplacedException`) ends the build or update
  with that error (this type reaches the stream's listener as itself, any
  other error as its text): no book it could not finish is recorded as done, and no
  index holds lines of two databases. The host runs it again. A commit in the
  same seforim.db meanwhile is read on; the next update redoes the changed
  books. (A file overwritten in place, not replaced, looks like a commit; so
  does a replacement of the same schema, size and ids when `book` has no
  `contentHash`: it is read on, and the next update rebuilds the index, the
  file's size and write time being others than at the build's start.)
  `needsBuild` says true for a damaged index (the engine's rebuild error,
  e.g. a segment without its positions file) but false for a passing open
  error (busy, locked, not accessible now), decided by the error's kind
  (`SeforimEngineException.errorKind`, `EngineErrorKind`, C ABI 94
  `se_last_error_kind`), never its text. The search worker opens the index
  with `noMerge` (`SearchWorker.spawn(noMerge: true)`), still warming the pages a first
  search reads (`warm`, `SE_OPEN_WARM`).
- `OtzariaSearch` (otzaria_query.dart) carries everything a search needs, the
  host sets nothing after `toOptions`: `scope:` (`ProximityScope.wordDistance` /
  `sameParagraph` / `sameSection`), `crossLine:` (on; off for fuzzy, any order,
  vocalized and paragraph / section scope), `negativeCustomSpacing:`,
  `lineRanges:` (an in-book search: `(bookId, firstLineIndex, lastLineIndex)`,
  `SearchOptions.lineRanges`), `hitReference:` (`HitReference.tocPath`, the
  TOC path as Otzaria 7.6.2's result title; a user text document's line: its
  heading trail, `headingTrailReference`; a PDF page: the reference the host
  puts with it, `PdfPageText(reference:)` / `UserDocumentLine.reference`, kept in
  the documents registry, as 7.6.2's `title, bookmark, עמוד N`; `SearchOptions.hitReference`, default `heRef`); a user regex of words takes the distance / order; a
  several-word alternative goes as a phrase (`alternativesAsPhrases`) where
  the engine takes it.
- User documents: `normalizeUserPath` keeps a POSIX path's root; keys stored
  without it are found under both forms (`userKeyView`), no rebuild.
- Footnotes as parts of their line (roadmap G13, opt-in): `buildOrUpdateIndex(...,
  options: IndexOptions(textParts: true))` lays each line out as Otzaria 7.6.2
  indexes it (`note_layout.dart`, read in its source:
  `inline_notes::rehydrate_inline_notes`, `note_spans`, `note_positions`): the
  `line_note` bodies go back at their `charPos` (`rehydrateLineNotes`; a line
  that already holds a footnote body inline is left alone), then every footnote
  marker (`<sup class="footnote-marker">`) and body is cut out of the line,
  whose words keep consecutive positions across the cut (a phrase runs over a
  marker), and each run of adjacent markers / bodies is one part
  (`otzariaNoteParts`, `bookLineDocuments`; a marker's number stays a word of
  its line, beside its note). Lines without notes lose their markers too. The
  line and its notes are one document and no notes-book lines are written (the
  per-book update likewise). Every text the library gives back for such an
  index is the laid-out line (`otzariaNoteLayout`: `SeforimLibrary.withNotes` /
  `snippetTexts`, the fetch for a `SnippetTextCache`; synchronous:
  `SeforimSqlDb.lineTextsWithNotes`, `completeCounts(textParts: true)`); the
  source must implement `LineNotesSource` (`lineNoteRows`: `charPos` /
  `hasMarker` / body; `SeforimSqlDb` and `CompositeSeforimDataSource` do;
  `open` refuses one that holds notes without it). The layout is recorded in
  the index payload (`"note_layout":"otzaria"`, `noteLayoutPayload`). It is the
  only layout (ballot V12): the earlier appended layout (each note's body as a
  part after the line, markers kept) is removed, and an index of lines of parts
  built with it (no `note_layout` in its payload, `IndexInfo.oldNoteLayout`)
  needs a rebuild: `needsBuild` says so, `buildOrUpdateIndex` rebuilds it, the
  per-book update and `SeforimLibrary.open` refuse it. Default off: notes stay
  virtual notes books. Demo: `build --text-parts`.
- `optional: true` (hook user-define): when no native library can be had
  (no file, no pinned prebuilt, no cargo) the build bundles nothing instead of
  failing; the app then must not load the engine.
- Below it, public for hosts that need them: `SnippetTextCache`, the note id
  scheme, `updateChangedBooks`, `buildIndexFromDb` (all over
  `SeforimDataSource`); `SeforimDb` (schema probe, zstd) in
  `seforim_db_sqlite.dart`, which the demo re-exports.

### Results: one search, rows read when shown

- A search runs once, to its end. Its `ResultList` holds only line ids (4 bytes a hit,
  8 in a run of 4,096 hits that has an id past 2^31: footnotes, user documents), next-line ids of cross-line
  hits, the groups (first hit, size, the next 10 hits), the counts, the matched words and
  the search's saved matcher. `rows` reads the texts, titles, references and places of the
  rows asked for and locates only them (while the search runs: in its session).
- The last searches stay in memory (`maxHeldSearches` 100, `maxHeldBytes` 32 MB
  together; nothing on disk; least recently used out first). The same request again gives its list
  without a search, also with another `grouping`, `maxRows`, `matchMode`, `contextWords` or
  `hitReference`; another grouping reads only the hits' sections or texts, once (the texts off the
  caller's isolate, a screen of hits first, then ever more at once in the order they are stored). An entry
  belongs to the index's order stamp (user index included), so after any index change the
  search runs again. `releaseMemory()` and `close()` drop them all.
- The same request while it still runs (another `grouping`, `maxRows` or `hitReference`) joins
  the running search: its first list has the hits found so far, at once. To change the grouping
  mid-run, listen to the new stream first and cancel the old one after. (Another `matchMode` or
  `contextWords` starts its own search while the first runs.)
- Cancelling a subscription (or its `cancel` token, on this isolate) ends that listener alone; the
  search stops when its last listener leaves. `close()` and `closeUserIndex()` end a
  running one with `SearchEndedError`. A list of a search stopped before its end gives no more
  rows (`rows` throws `SearchEndedError`): keep the subscription until `complete`.

#### What the app must change (the paged API is gone)

| Before | Now |
|---|---|
| `Stream<ResultPage> search(options, {cancel, pageSize, offset, limit, withCounts, matchMode, grouping})` | `Stream<ResultList> search(options, {grouping, maxRows, cancel, matchMode})` |
| `page.results` | `Future<List<SearchHit>> rows(ResultList list, int from, int count)` |
| load more: `search(options, offset: n, limit: 50)` | `rows(list, n, 50)` on the list already held |
| `limit: n` | `rows(list, 0, n)`; `maxRows: n` caps the list's `length` |
| `withCounts: true`, `page.counts` | `list.counts` (always there on the last list) |
| `page.hitCount`, `complete`, `truncated` | the same names on the list |
| `page.terms` (new ones per page) | `list.terms` (all, on the last list; none for a line regex: take `SearchHit.highlights`) |
| `page.groupCount` (null until known) | `list.groupCount` (so far; final when `complete`) |
| `hit.position` (the index's position) | `hit.hitIndex` (the hit's place in the results) |
| cancel after the first page | keep listening until `complete`; the search never waits for the host |
| `open(source:)` | also `opener:`, the function given to `buildOrUpdateIndex` (identical-text grouping reads through it on other isolates) |
| `lib.worker.releaseMemory()` | `lib.releaseMemory()` (drops the held searches too) |
| `worker.firstValues('position', ids)`, then `positionRanges` | `SearchOptions.lineRanges`: `(bookId, firstLineIndex, lastLineIndex)`, a single line `(bookId, line, line)`; no position needed |
| a session's `groupTerms()` | `list.wordTerms` (a list per word, on the last list) |
| a session's `locateBatch(texts)` | `lib.marks(list, texts)`, the marks as in `rows`; every occurrence: the list of `search(..., matchMode: SnippetMatchMode.allMatches)` |
| `lib.worker.reloadIfChanged()`, `lib.worker.info()` | `lib.reloadIfChanged()` (the book titles are read again too), `lib.info()` |

A `Snippet` mark's `termId` has no meaning on a row (rows of one list may be located by
different term tables): use `start` and `length`.

```dart
StreamSubscription<ResultList>? _search;
ResultList? _list;

void run(SearchOptions options, Grouping? grouping) {
  final old = _search;
  _list = null;                                       // a stopped search's list gives no more rows
  _search = lib.search(options, grouping: grouping).listen(
      (list) => setState(() => _list = list),         // itemCount: _list!.length, total: _list!.hitCount
      onError: showError);
  old?.cancel();                                      // after: the same request joins the running search
}

// the list view builds rows from .. from + count: only these are read
Future<List<SearchHit>> visible(int from, int count) => lib.rows(_list!, from, count);
```

Changing the grouping is `run(options, other)`: nothing is searched again, also while the search runs.

### Semantic and combined search (on the worker)

```dart
await lib.openSemantic(vectorsDir);                  // the host's folder; onnxRuntime: optional
final r = await lib.semanticSearch(query, k: 20);    // lines by meaning (book id, line index)
final like = await lib.similarLines(bookId, lineIndex);
final session = await lib.hybridSession(HybridSearchRequest(fullText: SearchOptions(terms: [WordSpec(word)]), query: query));
final page = await session.page(0, 20);              // next pages: page(20, 20) ... (nothing re-runs)
await session.close();                               // when the list closes
```

- All of it runs on the library's worker isolate (`AsyncSemanticEngine`, `AsyncHybridSession`,
  `async_semantic.dart`; the same calls as the synchronous `SemanticEngine` / `HybridSession`).
- The library index stores no line text: a combined page asks for its window's full-text lines'
  texts (`needTexts`) and `SeforimLibrary` reads them from its `SeforimDataSource`
  (`lineTexts`); only the window's lines are read. Other hosts pass `texts:` themselves.
- A result card: `AsyncSemanticEngine.windowPassages(worker, lines)` takes each hit's stored row, its
  `line_note` rows and its `window` and gives the passage the hit was found in (footnotes in place,
  no tags, points kept); show it, and pass it to `highlights`. The host never cuts a line itself.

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
// searches read both (SearchOptions.sources: all / own / peers);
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
- The user index is host usage (`db/user_index.dart`, `UserIndex` on a
  `SearchWorker`): the library's schema + a stored `doc_text` + a `path`
  facet, ids 2^62 + (hash of the path << 22) + line, the documents registry
  in the commit payload, `booksUnder(paths)` for a path filter
  (`SearchOptions.books`). It runs on the engine's generic worker calls:
  `openShared` / `attachPeers` / `closeShared` / `sharedInfo` /
  `reloadShared` / `buildSharedFmSidecar` / `sharedStoredTexts` /
  `openSharedWriter` (`AsyncIndexWriter.addLinesWithValues`, `deleteBook`,
  `commit(payload)`). Synchronously: `SeforimIndex.createShared` /
  `openShared`, `attachPeers`, `setRules`, `storedTexts`,
  `IndexWriter.addLinesWithValues`, `IndexOptions.extraFields`.
- sameSection grouping keys a user line by document + locator (one PDF page).
- A grouped hit's siblings carry their `userSource` too (a sibling in a user PDF opens at its page).

## Otzaria → engine mapping

The current Otzaria app is [github.com/Otzaria/otzaria](https://github.com/Otzaria/otzaria). Its query building is in the Rust package `otzaria_search_engine`. Its Dart model is in `lib/search/models/search_configuration.dart` and `lib/search/search_query_builder.dart`. The mapping is in `otzaria/lib/otzaria_query.dart`.

| Otzaria | Engine |
|---|---|
| `SearchMode.exact` | Only the 5 exact-mode options are kept: grammatical prefixes/suffixes, prefixes, suffixes, ktiv. |
| `SearchMode.advanced` | All options, plus alternatives. |
| global options / `wordOptions` | The global options become `SearchOptions`' own fields; a word whose options differ gets only the differing fields in `SearchOptions.words[i]` (`WordOptions`, null = inherit). The query goes as one string; the engine parses it with FtsLib's rules. |
| `SearchMode.fuzzy` | Each word sent as `word~N` (N 1..2) in the query string. |
| `negativeQuery` / `negativeScope` | `SearchOptions.exclude` (`ExcludeOptions`): the negative words as their own all-words query; `OtzariaSearch` sends their rule itself (the engine takes nothing from the positive query): `negativeDistance ?? distance` with the positive order for the distance scope (as Otzaria passes `negativeDistance`, `negativeScope: proximityScope`); scope paragraph = whole line without limits (no rule sent), scope section is the engine's (`ExcludeOptions.sameSection`: the index keeps each line's section id, `line_toc.tocEntryId` at build; a section holding every negative word is dropped whole; a line without a section is its own). Options are per negative word (`ExcludeOptions.words`): `OtzariaSearch.negativeWordOptions` takes Otzaria's negativeSearchOptions as the app sends them (each word its full option set, absent = none; null = the global options), `negativeAlternativeWords` joins a word's slot, the Aramaic-translation option adds its translations there, and the acronym option sends the negative query's acronym phrases as `ExcludeOptions.phraseAlternatives`. Demo: `--exclude "a,b c" [--exclude-options grammar-prefixes,ktiv,...] [--exclude-scope distance|paragraph|section]`. |
| `wordMatchMode` / `wordMatchCount` | `SearchOptions.wordMatch` (`WordMatch.anyWord()` ...), passed as the user set it: the engine computes Otzaria's `min_words` (anyWord 1, mostWords n/2+1, atLeast N) over the slots it searches; distance, order and spacing are then not applied, as in Otzaria. Advanced mode only. |
| קידומות דקדוקיות / סיומות דקדוקיות | `grammarPrefixes` / `grammarSuffixes`. Prefixes are Otzaria's three slots (ו מ דא כש כ ב ש ל ה ד, then כש כ ב ש ל ה ד, then ה). As in Otzaria, a root under 3 letters takes none unless it is an acronym (has `"`): the engine's walk rule, per form. Suffixes are Otzaria's table, with final letter → base form (מלך → מלכים) and final ה → ת/ות (תורה → תורתו). |
| קידומות / סיומות | `advancedPrefixes` / `advancedSuffixes`, plus `prefixMaxLetters` / `suffixMaxLetters`: `OtzariaSearch` sends Otzaria 7.6.2's windows per word (`user_prefix_window` / `user_suffix_window`: 5 / 4 / 3 letters before, 7 / 6 / 5 after a root of 1 / 2 / 3+ chars; `otzariaPrefixWindow` / `otzariaSuffixWindow`) unless its own `prefixMaxLetters` / `suffixMaxLetters` are set; the engine's default is 5 / 7 for a word of up to 3 letters, else 3 / 5. |
| כתיב מלא/חסר | `ktivMaleHaser` (Otzaria's י/ו rules, `KtivRules.vavYod`: אותו ↛ אות, שבת ↛ שבות, מצות ↔ מצוות); at most `ktivMaxVariants` forms (engine default 32; `OtzariaSearch` sends 16 for a word with grammatical prefixes / suffixes or Aramaic prefixes, Otzaria's `spelling_limit`) |
| חלק ממילה | `partOfWord`, plus `partOfWordMaxLetters`; `OtzariaSearch` sets `windowPerForm` (Otzaria's window per root: each ktiv / typo form of up to 3 letters takes 3 a side, longer ones 2) |
| שגיאות כתיב | `spellingErrors` + `typoMode`: `TypoMode.editRoots` (engine default) = edit distance 1 (a lone 4+-letter word with typo only by the edit automaton, else each single edit a root of its own; 3 letters confusions only); `TypoMode.sampledList` = exactly Otzaria 7.0.1 (its sampled list of at most `typoListMax`, then the edits), which `OtzariaSearch` sets, with `typoListMax` 64 for a word of a several-word query (its `PHRASE_BUDGET`; 128 alone); `TypoMode.fullEdit1` = edit distance 1 in every combination. |
| קידומות / סיומות ארמיות | `aramaicPrefixes` / `aramaicSuffixes` |
| התעלם מגרשיים | `ignoreQuotes`. Without it a word typed with no quote still finds the quoted form (רמבם → רמב"ם), as Otzaria's quote-free twin, done in the walk; `exactQuotes` turns that off. |
| `grouping` sameSection | Host-side (`lib/grouping.dart`), as Otzaria's `GroupCollector`: groups over the raw hits, section = `line_toc.tocEntryId` read from SQLite by line id (`SeforimDb.sectionsOf`; none = alone); groups in order of their first member, a row is a group, up to 10 siblings per card; the representative is the first member (a line regex: the first that passes). Demo: `--group section`. The hits are grouped as they arrive, their sections read in chunks of at most 4096, also for a line regex (`maxHits`, 100,000 in `OtzariaSearch`'s line regex as Otzaria's `MAX_LINE_HITS`, ends the search there): while the search runs a group's size and `groupCount` are those so far, exact once `complete`. |
| `grouping` identicalText | `Grouping.identicalText`, Otzaria 7.6.2's `ResultGrouping.IdenticalText`: lines with the same text merge across books into one card ("appears in N places"), same rows, siblings and `groupCount` as sameSection. The key is 7.6.2's line hash (`lineDedupHash`: FNV-1a over the letters and digits after HTML, presentation forms and points; 0 under 12 Hebrew letters = never merged), computed by the host from the hits' texts (seforim.db, the user index's stored text), read and hashed on background isolates (`open`'s `opener`) for the hits only; only the groups are held. 7.6.2 kept it as an index column; here the index stays unchanged, so the cost follows the hit count. |
| facets, results tree, `searchAndCount*` / SearchPageResult, count status | Host-side (`lib/facets.dart`, issue #11). `facetCounts` = Otzaria's `FacetHelper.buildFacetCountsFromBookCounts` over `HitCounts.byBook` and the category tree read from seforim.db (`Catalog.read`: a bad row, e.g. a title that is not valid UTF-8, never fails it and is told in `Catalog.problems`; keys `/`, category title paths, book facet = category path + `/` + book id). `navigationRows` = Otzaria's `SearchNavigationTree` rows (zero-count rows hidden unless selected or on the way to a selection, fixed top-category order then `normalizeOrder`, a category's books after its subcategories (the filter list: own books first, as Otzaria), filter mode from 2 chars with `normalizeBookTitle`). `SearchPage.take` = one snapshot: completes the count when it needs texts (`completeCounts`), then totals + category counts + one page grouped by book then section (`groupPage`, sections from `line_toc`). `countStatus`: truncated (expansion cap hit) > partial (not every hit counted yet) > exact. Deviations: book key = book id, no dimension facets (base / era / author) or external-library roots, sort ties broken by id. |
| ראשי תיבות | Host-side port of Otzaria's `AcronymLexicon` (`lib/acronym_lexicon.dart`) over `assets/Acronyms.json`, with its rule from `acronym_alternatives`: only when the whole query is one acronym (→ its multi-word expansions) or one known expansion (→ its acronyms). Sent as `SearchOptions.phraseAlternatives` (`PhraseOptions`). A decoded acronym gets ignore-gershayim (Otzaria's index has a quote-free twin token; ours keeps the quote). Demo: `--acronym --acronyms path`. Measured: רבי משה בן נחמן 557 → 16,781 lines. |
| תרגום ארמי | Host-side port of Otzaria's `TranslationLexicon` (package `TranslationLexicon`) over the app's `assets/dictionary.json`: both directions, single-word glosses only, cap 16, appended to the word's `WordOptions.alternatives`, as Otzaria's `translation_alternatives`. Demo: `--translation --dictionary path`. |
| ניקוד / טעמים (match the typed marks) | `matchNikud` / `matchTeamim` (global or per word): Otzaria's rule (typed marks of the class required, untyped free) and its vocalized mode (only lines that carry a mark). Needs an index built with `--keep-marks`; without the options such an index searches exactly like the mark-stripped one. |
| `distance` (gap), default scope "in order" | `SearchOptions.proximity = Proximity.ordered([distance, ...])`: the engine's own Otzaria proximity (each pair at most `distance` words apart, in order); positions index = span query, no-positions index = validated on the text by the locator, same lines. |
| `customSpacing` | `Proximity.ordered(gaps)`, gap i = `customSpacing[i]`, a missing pair = `distance` (Otzaria 7.6.2's `resolve_gaps`); any order is ignored with it, as in Otzaria. |
| word indexes, dropped words | Index i = the i-th word as typed (the demo's split words joined by spaces), so `wordOptions`, `alternativeWords` and the gaps are sent as the user set them. The engine maps an override to every part of a word its separators split, and cuts the words it cannot search (one letter, 30+ letters, no letters) out of the proximity, merging their gaps (`g0 + g1`; any order: window minus one per dropped word). |
| `anyOrder` | `Proximity.anyOrder(distance)`: all words inside one window of (k-1)(distance+1) positions, each at its own word (Otzaria's `Proximity::any_order`). |
| `alternativeWords[i]` | `SearchOptions.words[i].alternatives`. In the CLI, write `a,b`. |
| scope `sameParagraph` | Leave out `--distance` limits. A line is the paragraph unit. |
| `sortBy` (`ResultsOrder`) | `SearchOptions.order`: `ResultsOrder.catalog` (default; positions come from the catalog-tree walk at build time), `.relevance` (Otzaria's score, computed by the engine; phrase / proximity / multi-word fuzzy need a positions index), `.generation` with `SearchOptions.bookGenerations` (book id to Otzaria's per-book `generationOrder`, which the app computes; the demo does not port that, so its `--order` takes `catalog` or `relevance`). |
| book/category facets | `--book TEXT`: the book ids whose title or an ancestor category title (`category_closure`) matches go to the engine as `SearchOptions.books` (filtered search on the indexed `book_id`). |
| `limit` / `offset` | `rows(list, offset, limit)`: rows are results that passed the texts' checks, as Otzaria's pages are. |
| query sanitizing | Same rules (Otzaria 7.6.2 `sanitize_query`): ״ “ ” → ", ׳ ‘ ’ → ', maqaf and `-` → space, the transparent chars `*[]^$\+.~` ` and bidi / zero-width chars are dropped without breaking the word (`א.ב`, `וי[א]מר` are one word, as the index has them), an edge `"` is dropped, `''`→". Any numeric entity (decimal or hex, `;` optional) decodes to its char first; a named entity is a separator (as the engine scanner treats every entity); every char the engine's scanner does not keep in a word (comma, period, ...) becomes a space; presentation forms U+FB1D..FB4F fold to letters + marks. Exact mode keeps only Otzaria's exactWordOptionKeys (grammatical prefixes / suffixes, full/defective, partial word, typo tolerance). |
| result `title` / `reference` / snippet | Book title, `line.heRef`, and the snippet with `⟦marks⟧`. A short window (`isShort`, KitveiHakodesh's `SnippetFlagShort`) keeps the window located over its line and is shown with its same-book ±2 neighbour lines as plain context (`SeforimDb.snippetTexts`, one SQL statement per page; rendered as KitveiHakodesh's `withContext`; seforim.db knowledge stays out of the engine). |

### Gaps: what Otzaria does that the engine/demo can't (yet)

- Scope `sameSection` (demo `--scope section`) and cross-line matching (demo `--cross-line`; hits with
  `nextLineId` are located with `locatePairs`) are built in the engine, not yet tested.
- **Regex queries** (`/…/`), the semantic and smart query modes (semantic: SeforimSemanticSearch, `semantic_search.dart`, opt-in).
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
  - The engine links zstd already, so `lib/zstd.dart` decodes through its C ABI (`se_zstd_*`, `EngineZstdDecoder`): no system libzstd. `ZstdDictDecoder` binds `ZSTD_decompress_usingDDict` of any library with zstd's C API (a libzstd file, or the host's own such as zstandard_native).
  - Plain-text DBs, both schema < 6 and split-but-uncompressed, need no zstd at all.
- **Index payload.** The build stores `{"lines":N,"db":"size|mtime"}` as the commit payload. Resuming an interrupted build is not implemented.

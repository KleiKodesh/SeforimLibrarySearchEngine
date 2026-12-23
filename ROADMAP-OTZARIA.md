# Roadmap: Otzaria on this engine

How the Otzaria app moves from its own engine (`otzaria_search_engine` 7.6.2, flutter_rust_bridge) to this
one (Dart package `otzaria_search`, `otzaria/lib`). Read-only survey of 2026-12-22; marks: ✅ ready here,
⬜ to do, ❔ not checked.

Sources read: Otzaria/otzaria `dev` f4a5074 (`O/` = its root; `pubspec.yaml:122` pins 7.6.2),
Otzaria/otzaria_search_engine e5b040a (7.6.2), this repo 8b4fcfc (`E/` = `otzaria/lib/`),
Otzaria/SeforimSemanticSearch 00a255e, KleiKodesh/otzaria `dev` e5202de (the fork).
USE-CASES.md lists the same use cases at Otzaria 79cc0fc.

## Where things stand

- Every Otzaria call goes through one import, `package:otzaria_search_engine/otzaria_search_engine.dart`:
  59 files in `O/lib`, 171 in `O/test`. Chokepoints: `O/lib/search/search_engine_gateway.dart` (search,
  counts, facets, highlights), `O/lib/data/data_providers/tantivy_data_provider.dart` (open, lexicons,
  economy), `O/lib/indexing/repository/indexing_repository.dart` (build, update, user books),
  `O/lib/semantic_search/engine/onnx_semantic_engine_adapter.dart` (semantic).
- The fork (KleiKodesh/otzaria `dev`) already replaced the old engine (0 imports left; 26 files on this
  engine, `lib/search/seforim/`, `lib/semantic_search/engine/seforim_*`). But it pins engine 58de2e5
  (ABI 62, path `dart/seforim_search`, which no longer exists; master is ABI 79, 238 commits later), and its
  Otzaria base is mid-November (merge-base with upstream `dev`: 2026-08-08, history rewritten). Use it as a
  reference; redo the work on current upstream. Its CI results: ❔ (no API access to the fork's runs).
- No engine release since `v0.2.0` (2026-12-07, before semantic was compiled in). `otzaria/pubspec.yaml`
  is 0.3.0 with no release, so the build hook falls back to cargo. The last `release.yml` dry run
  (workflow_dispatch) is 2026-12-02: mobile builds with FAISS inside ❔.

## Call map (old -> new)

Full-text search (screen, modes, options):

| Otzaria today | Old call | This engine |
|---|---|---|
| exact / advanced / fuzzy / smart search, paged (`O/lib/search/search_engine_gateway.dart:546`, `:564`, `:595`, `:611`) | `searchExact` / `searchAdvanced` / `searchFuzzy` / `searchSmartLexical` | `OtzariaSearch.toOptions` (`E/otzaria_query.dart:176`, `:456`) -> `SeforimLibrary.search` (`E/library.dart:381`) |
| streamed results with counts first (`search_engine_gateway.dart:1021`, `:1035`, `:1063`) | `search*StreamWithCounts` | `SeforimLibrary.search` stream (`E/library.dart:381`), counts `SeforimLibrary.counts` (`E/library.dart:864`) |
| totals and per-book counts (`search_engine_gateway.dart:361-367`, `O/lib/search/bloc/search_bloc.dart:806`) | `count*`, `countByBook*` | `SeforimLibrary.counts` (`E/library.dart:864`) |
| category tree counts (`search_engine_gateway.dart:369-377`, `:1495`) | `getFacetCounts*` | `facetCounts` / `navigationRows` / `countStatus` (`E/facets.dart:164`, `:287`, `:380`) over `HitCounts.byBook` |
| one-snapshot page (`search_engine_gateway.dart:327`, `:459`) | `searchSnapshot` | `SearchPage.take` (`E/facets.dart:449`) |
| cancel (`search_engine_gateway.dart:384`, `:466`; export `O/lib/search/bloc/search_results_export_cubit.dart:267`) | `cancelLexicalSearch`, `lexicalCancellationHandle` | `SearchCancelToken` (`E/index.dart:33`), stream cancel |
| regex per word and across spaces (`search_engine_gateway.dart:387`, `:1090`; `O/lib/search/bloc/search_bloc.dart:386`) | `searchUserRegexStream`, `countUserRegex`, `getFacetCountsUserRegex` | `userRegexOptions` (`E/otzaria_query.dart:166`) -> search option `line_regex` |
| grouping same section | `ResultGrouping` | `E/grouping.dart:12` (identical-text: see gap G6) |
| acronyms, Aramaic, lexical.db (`O/lib/data/data_providers/tantivy_data_provider.dart:493`, `:546`, `:551`) | `setMagicDictionaryPath`, `prepareSearchLexicons`, `installSearchLexicons` | `LexicalDb.open` (`E/lexical_db.dart:11`), `AcronymLexicon` (`E/acronym_lexicon.dart:15`), `TranslationLexicon` (`E/translation_lexicon.dart:14`), passed to `OtzariaSearch` |
| book filter / scope / in-book range (`O/lib/search/in_book_search_settings.dart:253`) | `SearchScope`, `BookLineRange` | `SearchOptions` `books` / `position_ranges`; `SeforimLibrary.findInBook` (`E/library.dart:902`) |
| freshness warning (`O/lib/search/utils/index_freshness_warner.dart:194`) | `getBookTextFingerprint` | `bookContentFingerprint` (`E/otzaria_book_fingerprint.dart:328`): same `textHash`, byte for byte |
| plugins' search (`O/lib/plugins/bridge/plugin_search_api.dart:888`) | the same calls | the same new calls |
| version / diagnostics (`O/lib/search/search_engine_library.dart:21`, `:31`, `:45`; `tantivy_data_provider.dart:218`) | `nativeBuildInfo`, `setEngineTracing`, `takeEngineTraces`, `engineHighlightPatternStats` | `SeforimIndex.nativeVersion` (`E/index.dart:194`); traces: gap G9 |

Text helpers, highlights, in-book find (same names in `E/otzaria_text.dart`; output equal to 7.6.2's, golden-tested):

| Otzaria today | Old call | This engine |
|---|---|---|
| query split / sanitize (`O/lib/search/search_query_builder.dart:154`, `:370`; `O/lib/search/search_word_settings.dart:91`) | `splitQueryWords`, `sanitizeQuery`, `queryWordSpans` | `E/otzaria_text.dart:20`, `:16`, `:32` |
| highlight in book / notes (`O/lib/utils/text/text_manipulation.dart:1285`, `:1289`, `:1517`; `O/lib/text_book/utils/section_search_utils.dart:1042`; `O/lib/personal_notes/search/personal_notes_text_matcher.dart:89`) | `generateHighlightPattern`, `generateSmartHighlightPattern(lexicalMode:)`, `findMatches`, `findWordMatches`, `findMatchesInBold`, `findWordMatchesInBold`, `allowsCrossLine` | the same names in `E/otzaria_text.dart` (`SemanticLexicalMode` too); bold ranges `E/otzaria_text_bold.dart` |
| opened book painted with the index terms (`search_engine_gateway.dart:1197`, `:1206`, `:1262`) | `generateIndex*HighlightPattern` | `E/otzaria_text.dart:185`, `:208`, `:236` + `SearchSession.groupTerms` |
| literal in-book pattern (`O/lib/search/utils/literal_search_pattern.dart:286`; `O/lib/personal_notes/search/personal_notes_search.dart:60`) | `generateLiteralHighlightPattern` | `E/otzaria_text.dart:38` |
| regex in a book (`O/lib/search/utils/user_regex_query.dart:28`, `:42`) | `parseUserRegex`, `prepareUserRegexMatcher` | `E/otzaria_text.dart:55`, `:248`; `LineRegex` (`E/regex_text.dart:64`) |
| PDF word highlight (`O/lib/pdf_book/utils/pdf_word_highlight_pattern.dart:20`) | `findPdfWordMatches` (word match mode, count) | `HighlightMatcher.findPdfWordMatches` (`E/otzaria_text.dart`) |

Index, updates, user books:

| Otzaria today | Old call | This engine |
|---|---|---|
| open + compatibility check (`tantivy_data_provider.dart:415`, `:633`) | `checkIndexCompatibility`, `SearchEngine.newInstance` | `SeforimLibrary.needsBuild` / `open` (`E/library.dart:194`, `:203`), `indexSchemaVersion` (`E/index_format.dart:8`) |
| line source: engine reads seforim.db (`O/lib/search/library_line_source.dart:297-313`) | `configureLineSource`, `sqliteHostEntryAddress`, `suspend/resumeLineSourceOwned` | the host reads: `SeforimDataSource` (`E/data_source.dart:36`) over the app's own SQLite connection (`SeforimSqlConnection`, `E/seforim_sql_db.dart:25`) |
| full build (`O/lib/indexing/repository/indexing_repository.dart:1495`, `:1500`, `:2544`) | `openIndexWriter`, `addLibraryBooks`, `optimize` | `SeforimLibrary.buildOrUpdateIndex` (`E/library.dart:189`) |
| per-book update after a library update (`indexing_repository.dart:3242`) | `getBookStamps` | `updateChangedBooks` (`E/book_updates.dart:93`) |
| book order changed (`indexing_repository.dart:2714`; `O/lib/main.dart:1006`) | `setBookOrder`, `warmBookOrder` | `SeforimLibrary.resort` (`E/library.dart:937`); warm: ❔ not needed |
| economy indexing (`tantivy_data_provider.dart:159`) | `setEconomyIndexing` | user books only (`E/library.dart:279` `lowPriority`); library build: gap G4 |
| own text / PDF books (`indexing_repository.dart:1335`, `:1705`, `:1769`, `:1275`; `:913`) | `addTextBookBytes`, `addPdfBookBytes`, `addDocumentsBatch`, `deleteDocumentsByFilePaths`, `getIndexedFilePaths` | `UserDocument.fromBytes` / `fromPdfPages` (`E/user_documents.dart:167`, `:187`), `SeforimLibrary.updateUserDocuments` (`E/library.dart:279`), `UserIndex.documents` (`E/user_index.dart:323`) |
| attached libraries (`O/lib/attached_libraries/repository/attached_library_registry.dart:74`) | `configureAttachedLineSource` | `CompositeSeforimDataSource` (`E/composite_source.dart`): seforim.db, attached DBs and user_books.db as one source, a stable slot per DB (G5) |
| free memory (`tantivy_data_provider.dart:831`) | `releaseMemory` | `SearchWorker.releaseMemory` (`E/async_search.dart:188`) |
| release index for the full package (`O/lib/main.dart:1638`, `O/lib/indexing/services/release_index_builder_cli.dart:221`) | `setBulkIndexing`, `optimize` | `SeforimLibrary.buildOrUpdateIndex` |

Semantic and combined:

| Otzaria today | Old call | This engine |
|---|---|---|
| open set + identity check (`onnx_semantic_engine_adapter.dart:129`) | `openSemanticArtifact` | `SemanticEngine.open(vectorsDir, onnxRuntime:)` (`E/semantic_search.dart:659`) |
| search by meaning (`search_engine_gateway.dart:636`, `:1326`) | `searchSemantic` | `SemanticEngine.search` (`E/semantic_search.dart:742`) |
| meaning + words, counts, grouping, order (`onnx_semantic_engine_adapter.dart:181`; `O/lib/semantic_search/repository/semantic_results_source.dart:129`) | `searchSemanticWithLexicalCount` | `hybridSearch` / `HybridSession.page` (`E/semantic_search.dart:1025`, `:1064`) |
| votes (`O/lib/semantic_search/bloc/semantic_results_bloc.dart:657`) | `SemanticVote` | `HybridVote`, `HybridSession.setVotes` (`E/semantic_search.dart:810`, `:1074`) |
| clause highlight (`onnx_semantic_engine_adapter.dart:215`) | `semanticPassageHighlights` | `highlights` / `highlightsNow` (`E/semantic_search.dart:766`, `:772`) |
| result text (`semantic_results_source.dart:300`) | `getDocumentById` | the app reads seforim.db by (book, lineIndex) |
| plugins: nearest, embed, tokens (`onnx_semantic_engine_adapter.dart:229`, `:244`, `:234`) | `semanticNearest`, `semanticEmbed`, `semanticQueryTokens` | `E/semantic_search.dart:753`, `:756`, `:763` |
| coverage, verify, compact, retire (`onnx_semantic_engine_adapter.dart:83`, `:115`, `:72`, `:146`, `:159`) | `semanticCoverage`, `semanticCoveredBooks`, `verifySemanticVectors`, `compactSemanticVectors`, `retirePrevious*` | `E/semantic_search.dart:687`, `:693`, `:780`, `:776`, `:783` |
| download / install (`onnx_semantic_engine_adapter.dart:46`; `O/lib/semantic_search/repository/semantic_download_client.dart:7`, `semantic_mirror_vectors.dart:10`, `semantic_staged_import.dart:28`) | `installSemanticVectors` (the app downloads) | `SemanticUpdate.start` (`E/semantic_search.dart:504`): engine downloads, or `hostHttp` + `serveHttp` (`:595`), or `mirrorDir`; `checkOnly` for consent |
| on-device semantic indexing (`O/lib/search/search_repository.dart:93-116`) | `semanticIndexBooks`, `semanticIndexDiff`, `removeSemanticBooks`, `resetSemanticIndex` | none; no screen calls these today (checked: no caller outside the repository/gateway): drop |

## Gaps

| # | Gap | Folder | Needs |
|---|---|---|---|
| G1 | ✅ Closed. The helpers already matched 7.6.2 (their output on the golden inputs is identical in 7.2.0 and 7.6.2, checked); three 7.6.2 calls were never ported and are now: `findMatchesInBold`, `findWordMatchesInBold` (with optional `sourceRanges`), `findPdfWordMatches(wordMatchMode, wordMatchCount)`; `generateSmartHighlightPattern` takes Otzaria's `lexicalMode` (or `exact`). Tested against 7.6.2's own output (`dev/otzaria-text/golden-762.json`, generator `golden-762/golden_762.rs`). Dart only: display rules are Otzaria's usage (CONTRIBUTING folder layout), no engine capability needed | `otzaria/` | - |
| G2 | No release: package 0.3.0 has no `v0.3.0` (hook builds with cargo); Otzaria's CI gate (`O/.github/workflows/search_engine_binaries.yml`) expects published binaries; pub.dev or git dependency undecided | release | tag a release (all desktop + mobile targets, hashes pinned); decide the distribution |
| G3 | Speed rule not met for every type (BENCHMARK-RESULTS.md, run 51019830170): fuzzy2-common 111 ms, relevance-common 107, relevance-words-common 108; line regex over the library: `^` / `$` now bound the candidates by word positions (the first position, `line_last`; daac2f4 and after): regex-line-common (Otzaria's 1.2 s pattern) 19 ms warm through Dart, 12 ms through the C ABI, vs 829 ms with the fixed words alone (run 51066862443 at 42a26a7); still over: regex-line-end 168 ms, regex-line-words 404 ms | `engine/` | fix in the engine (no index format change) or report the measured floor |
| G4 | Economy indexing of the library build (Otzaria toggles it while building) | `otzaria/` (`E/index_builder.dart`) | a priority / threads option on `buildOrUpdateIndex` |
| G5 | ✅ Closed. `CompositeSeforimDataSource` (`E/composite_source.dart`): the main seforim.db, attached databases and user_books.db as ONE source; each a part with a stable slot (0..63) the host keeps for it; ids `(slot << 30) + id` (footnotes re-encoded, slot 0 unchanged), every read sent to its part, catalog order part after part, one index, per-book update per part (`otzaria/demo/test/composite_source_test.dart`). Otzaria: one `SeforimDb` (or its own source) per DB | `otzaria/` | - |
| G6 | ✅ Combined search: the library index stores no line text; the host now gives the window's full-text lines' texts (`host_texts` / `need_texts`, ABI 82; no index change), so the phrase / rare-word bonuses and identical-text grouping read them. Ranking beside 7.6.2: `otzaria-hybrid-reference.yml` (dev/otzaria-hybrid-reference) | `engine/` | |
| G7 | ✅ Semantic and combined calls run on the worker isolate (`AsyncSemanticEngine`, `AsyncHybridSession`); `SeforimLibrary.openSemantic` / `semanticSearch` / `similarLines` / `hybridSearch` / `hybridSession` | `otzaria/` | |
| G8 | Results vs Otzaria 7.6.2 (e5b040a): compared on the full library (counts, per-book counts, first page; `otzaria-parity.yml` run 51077810977, BENCHMARK-RESULTS.md). 139 of 157 cases equal or differ only by footnotes (separate notes book, issue #13); open: relevance page order (ours tiers + base books, Otzaria BM25), 4 line-regex cases with 1-5 unexplained lines, one first-page order row (rules:12) | `dev/` / `engine/` | decide relevance; line-level check of the regex rows |
| G9 | Engine traces / highlight stats used by Otzaria's diagnostics report | `otzaria/` / `engine/` | add, or drop from Otzaria's report |
| G10 | `setVocalizedSnippets`: snippets are drawn on the host's text, so the app picks the vocalized text ❔ | Otzaria app | check with a vocalized result page |
| G11 | ✅ Closed. No system library: zstd frames decode through the engine's own zstd by default (C ABI `se_zstd_*`, ABI 81, `EngineZstdDecoder`); the host plugs in its own zstd (`ZstdDecoders.library(openZstandardLib)`: Otzaria's `zstandard_native`, `O/pubspec.yaml:112`) and its own sqlite open (`openDatabase:`) on `SeforimDb.open` / `opener` / `openSeforimLibrary`, on the build isolate too (`otzaria/demo/test/zstd_engine_test.dart`, Linux / Windows / macOS) | `otzaria/` | - |
| G12 | Mobile builds with FAISS compiled in: `mobile-builds.yml` (run 51074951007) builds Android arm64-v8a / armeabi-v7a / x86_64 and iOS device / simulator arm64 / x64, and smoke-tests each on an API 30 emulator and the iOS simulator (dlopen, documents index create + search, the semantic test set's info and open): all load and search. Sizes (bytes, gzip -9): android-arm64 23.9 M (9.2 M), android-arm 16.9 M (8.2 M), android-x64 37.8 M (12.7 M), ios-arm64 20.7 M (8.0 M), ios_sim-arm64 20.8 M (7.9 M), ios_sim-x64 33.3 M (11.5 M). Open: (a) Android must link with the NDK FAISS was built with (the runner's latest; r27's libc++ lacks `__cxa_init_primary_exception`, `std::__hash_memory`, so `release.yml`'s mobile job, on the default NDK, ships a .so dlopen refuses); (b) semantic cannot open on any mobile target: ONNX Runtime is declared for desktop targets only (BackendUnavailable); (c) armeabi-v7a: FAISS reads no IVF file written on 64-bit (`Index type 0x00000040 not recognized`: its format has size_t fields). Otzaria keeps semantic off there (`O/lib/semantic_search/repository/semantic_platform_support.dart:8`) | release | (a) in `release.yml`; (b) an ONNX Runtime for Android / iOS, or semantic off on mobile; (c) semantic off on 32-bit ARM |
| G13 | ✅ NE-003 / NE-006: lines built of parts, opt-in per schema (`IndexOptions(textParts: true)`, C ABI 83): `LineDocument.parts` (e.g. a line's notes) are indexed with the line as ONE document, so all / any / most words, the negative query and the counts take them together (once); each part's words 1024 positions after the previous part's (no phrase across parts); cross-line edges from the line itself. The host gives back `joinLineParts(text, parts)` for snippets. Default off: existing indexes unchanged. Otzaria: build with `textParts`: the Dart index builder (`buildOrUpdateIndex`, the per-book update, the demo's `build --text-parts`) lays each line out as Otzaria 7.6.2 indexes it (bodies back at `charPos`, markers and bodies cut out of the line, one part per run of adjacent ones; `note_layout.dart`; no notes-book lines) and the library reads back the laid-out text (`LineNotesSource`); the only layout since ballot V12 (the earlier appended layout removed: an index built with it needs a rebuild, `needsBuild`): parity run 51166749415, 128 of 163 cases equal, the rest classed line by line (BENCHMARK-RESULTS.md) | `otzaria/` | ✅ |

## Index compatibility and migration

- No index format change (CONTRIBUTING). This engine does not open the old engine's index (another schema; no
  reader for it here), so Otzaria moves to the engine's existing format (`indexSchemaVersion`, today
  `tantivy23`): one build per installation, or a prebuilt index from Otzaria's `build-release-index`
  command built with this engine.
- Keep the old index until the new one is complete (`needsBuild` false), then delete it. The host picks the
  folder (`AppPaths.getIndexPath`, `O/lib/core/app_paths.dart:684`).
- Book stamps carry over: `textHash` is byte-identical, so per-book updates work right after the switch.
- Options are fixed at creation: positions (distance, phrases), text parts (a line and its notes as one
  document, `IndexOptions.textParts`, opt-in, C ABI 83) and keep marks (nikud / te'amim matching,
  `O/lib/search/view/advanced_search_controls.dart:19`). Choose them once for the release index. Full-library build
  time and size on `tantivy23`: ❔ (BENCHMARK-RESULTS.md "Index builds" is empty).

## Lock between apps

Otzaria and Kitvei HaKodesh may share one index folder (tandem). Writers, the background merge and the FM
sidecar repair take the folder's update lock themselves; another app's writer fails with an error starting
`busy: `. Otzaria must:
- show who holds it (`UpdateLock.ownerOf`, `E/update_lock.dart:59`) and retry later; pass `owner: 'Otzaria'`;
- follow the other app's update with `reloadIfChanged` (`E/index.dart:327`) / `SeforimLibrary.reload`;
- close the library while it swaps `seforim.db` (replaces today's `suspendLineSource`).
A live test with both apps at once: ⬜.

## Semantic vectors: OXV to keyed

- Today Otzaria installs OXV sets it downloads itself (`assets/semantic/catalog.json`: models from
  Otzaria/otzaria-semantic-search, vectors from Otzaria/SeforimLibrary releases, prefix `vectors-daas-p256-windows-`).
  This engine opens only keyed sets; `SemanticEngine.vectorsFormat` reports `oxv` without an error.
- Keyed publishing exists in SeforimLibrary's vector build behind `LIBRARY_VECTORS_KEYED`, off until Otzaria
  switches (SeforimSemanticSearch README). Order:
  1. Publish keyed beside OXV (old app versions keep OXV) ❔ whether both can be published side by side.
  2. The new app sees `oxv`, asks consent with `checkOnly` (plan: bytes), runs `SemanticUpdate.start` into a
     new folder, opens the keyed set, then deletes the OXV set and the old model folder.
  3. Mirror / Drive users: `mirrorDir` (an `otzaria-mirror-api.json` folder); a bare folder of release
     files is not supported.
  4. Turn OXV publishing off when no supported Otzaria version reads it.
- Folders come from the app (CONTRIBUTING "The host chooses every folder"): `vectorsDir`
  (`O/lib/semantic_search/models/semantic_paths.dart:89`), ONNX Runtime path
  (`O/lib/semantic_search/onnx_runtime_locator.dart:18`); the engine keeps the model inside `vectorsDir`.
  Whether the bundled `assets/semantic/*` model folders (`O/pubspec.yaml:402-408`) are still needed: ❔.

## Build and packaging

- One native library, `seforim_search_native`, through the package's build hook (`otzaria/hook/build.dart`):
  prebuilt (SHA-256 pinned), cargo, or a file. Replaces flutter_rust_bridge 2.13.0 and the old package (`O/pubspec.yaml:121-122`).
- Windows: ship `vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`, `vcomp140.dll` beside the app
  (per-commit release `native-<sha>` carries them).
- Targets: Windows / Linux / macOS x64 + arm64, Android arm64 / x64 / arm and iOS (device, simulator), all
  required in a release (issue #50; G12); mobile without FAISS is a release option (`mobile_faiss`). Semantic needs ONNX Runtime from the app (Windows, Linux, macOS arm64 14+).

## Testing

- Engine CI (`push-checks.yml`): `otzaria-text` runs `dart analyze` + every test in `otzaria/demo/test`
  (goldens from the old engine); `sss-bindings` the semantic binding; full library in
  `search-speed-vs-otzaria.yml` and `hybrid-full-library.yml`.
- Otzaria CI: port the 171 test files off the old API (`O/test/support/search_engine_test_init.dart` first);
  `flutter_tests.yml` green.
- Live, in GitHub Actions, the release app on Windows x64, Linux x64, macOS arm64: build or open the index,
  search every mode with asserted hits, regex, in-book find, facets, user books, a per-book update; semantic and
  combined search on a real keyed set (the fork's `semantic_engine_live.yml` / `seforim_live_test.yml` as a
  start); Android / iOS: build + one search.
- Comparison runs: hit counts old vs new (G8) and first-page speed through the Dart host (G3).

## Phases

1. ⬜ **Engine ready for Otzaria.** G1 (✅), G2, G3, G4, G7, G8, G12 closed. Done: a tagged release with every
   target's hash pinned; `otzaria/demo` tests green with 7.6.2 goldens; BENCHMARK-RESULTS.md with no
   over-budget row (or a measured floor) and the hit-count comparison filled in.
2. ⬜ **Full-text switch in Otzaria.** Data source over Otzaria's own DB layer (G5, G11 ✅ in the package), gateway and
   indexing on `SeforimLibrary` / `OtzariaSearch`, helpers from `otzaria_search`, tests ported. Done: zero
   imports of `otzaria_search_engine`; `flutter_tests.yml` green; the live test passes on the three desktops.
3. ⬜ **Index migration and lock.** First run builds (or downloads) the new index, then removes the old one;
   per-book update after a library update; busy / reload with Kitvei HaKodesh. Done: live tests of a fresh
   install, an upgrade from an old index, a library update, and both apps on one folder.
4. ⬜ **Semantic and combined.** G6 closed; `SemanticEngine` / `SemanticUpdate` / `HybridSession` replace the
   adapter; keyed publishing on; OXV -> keyed upgrade. Done: live test installs the keyed set from the real
   releases (and from a mirror folder), runs semantic + combined searches with votes on Windows x64,
   Linux x64, macOS arm64.
5. ⬜ **Release.** flutter_rust_bridge and the old engine removed from Otzaria; its release pipeline builds
   the release index with this engine; Kitvei HaKodesh tandem checked against the released Otzaria. Done: an
   Otzaria release on this engine; OXV publishing scheduled off.

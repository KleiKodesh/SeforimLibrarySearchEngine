# Use cases

Every search-related thing a user does in each app, and what serves it: an engine capability
([CAPABILITIES.md](CAPABILITIES.md)) or the app's own code. Ends with the gaps.

Sources read: Otzaria/otzaria `79cc0fc` (paths from its root) and KleiKodesh/KleiKodeshProject `92827ec7b`
(`V/` = `KitveiHakodesh/vue-frontend/src/`, `C/` = `KitveiHakodesh/CSharpBackend/`).

## Otzaria

Otzaria runs today on its own engine, `otzaria_search_engine` 7.6.2 (`pubspec.yaml:121`); every call goes through
`lib/search/search_engine_gateway.dart`. The right side names what serves the same use case here, through the Dart
package `otzaria/lib`.

Library search:

- Search the library for words (exact mode) (`lib/search/search_engine_gateway.dart:546`) -> words + flags (`options.rs`), `otzaria/lib/otzaria_query.dart:456`.
- Pick exact / advanced / fuzzy mode (`lib/search/view/search_dialog.dart:191`) -> word flags; fuzzy `_fuzzy.rs` (`lexical_fuzzy`).
- Per-word options: prefixes, suffixes, grammar, ktiv male / haser, part of word, typos (`lib/search/search_query_builder.dart:42`) -> word flags, `term_expansion.rs`.
- Word distance (`lib/search/view/full_text_settings_widgets.dart:99`) -> `max_word_distance`.
- Keep the typed word order (`lib/search/view/search_dialog.dart:640`) -> `require_ordered`.
- Spacing per word pair (`lib/search/view/full_text_settings_widgets.dart:504`) -> `proximity`.
- Alternative words per word, saved alternatives (`lib/search/view/advanced_search_controls.dart:552`) -> `alternatives`.
- How many words must match: all / one / most / at least N (`lib/search/view/full_text_settings_widgets.dart:76`) -> `word_match`.
- Words in the same paragraph / same section (`lib/search/view/full_text_settings_widgets.dart:73`) -> line hits / `_same_section.rs`.
- Exclude words, with their own distance and scope (`lib/search/view/search_dialog.dart:2051`) -> `exclude`.
- Match nikud / te'amim as typed (`lib/search/view/advanced_search_controls.dart:19`) -> `match_nikud` / `match_teamim` (keep-marks index).
- Regex per word `/.../` (`lib/search/utils/user_regex_query.dart:24`) -> `_regex.rs`, `otzaria/lib/regex_text.dart`.
- Regex across spaces or anchored (`^`, `$`) over the library (`lib/search/bloc/search_bloc.dart:386`) -> search option `line_regex` (ABI 71; gap 3 closed).
- Acronyms expanded (`lib/data/data_providers/tantivy_data_provider.dart:545`) -> `phrase_alternatives`, `otzaria/lib/acronym_lexicon.dart`.
- Smart search: dictionary forms and Aramaic translations (`lib/search/search_repository.dart:206`, `lib/data/data_providers/tantivy_data_provider.dart:493`) -> `lexical_forms`, `otzaria/lib/lexical_dictionary.dart`, `translation_lexicon.dart`.
- Sort by relevance / catalogue / generation (`lib/search/view/full_text_settings_widgets.dart:788`) -> `order.rs` (`base_books`, `book_generations`).
- Merge results of one section / identical texts (`lib/search/view/full_text_settings_widgets.dart:863`) -> app usage `otzaria/lib/grouping.dart` over the hits.
- Category tree with counts, filter by it (`lib/search/view/full_text_facet_filtering.dart:248`) -> per-book counts (`searcher.rs`) + `books` filter, `otzaria/lib/facets.dart`.
- Scope menu: books, categories, authors, periods, base books, saved scopes (`lib/search/view/search_scope_menu.dart:1227`) -> `books` filter (the app resolves the set).
- Results stream with the total and per-book counts first (`lib/search/bloc/search_bloc.dart:424`) -> streamed hits, exact counts (`searcher.rs`).
- Load the next page (`lib/search/bloc/search_bloc.dart:1468`) -> `after_position`.
- Page only from the index generation shown (`lib/search/search_repository.dart:185`) -> `resume_stamp` (stale resume error).
- Cancel a running search (`lib/search/bloc/search_bloc.dart:703`) -> cancel tokens.
- Highlighted snippets in the results (`lib/search/view/tantivy_search_results.dart:118`) -> matched terms + `snippets.rs`; display patterns `otzaria/lib/otzaria_text_display.dart`.
- Export / print / copy all results (`lib/search/bloc/search_results_export_cubit.dart:151`) -> the same search, paged.
- Own books' results with the library's (`lib/search/library_line_source.dart:223`) -> peers (`se_index_attach_peers`), `otzaria/lib/user_index.dart`.
- Warn that a book changed since indexing (`lib/search/utils/index_freshness_warner.dart:194`) -> `otzaria/lib/otzaria_book_fingerprint.dart`.
- Plugins run a search (`lib/plugins/bridge/plugin_bridge_adapter.dart:3189`) -> the same search.
- Search history (`lib/search/view/search_history_menu.dart:26`) -> app.
- Keyboard-layout fix suggestion (`lib/search/view/layout_fix_suggestion_banner.dart:15`) -> app.
- External source results, e.g. a HebrewBooks plugin (`lib/search/view/external_search_results_section.dart:1`) -> app (plugin).
- Personal notes results (`lib/personal_notes/search/personal_notes_search.dart:60`) -> app over its notes DB, text helpers `otzaria/lib/otzaria_text.dart`.

In a book:

- Search inside the open book (`lib/search/in_book_search_settings.dart:266`) -> `position_ranges` / `books`.
- Smart search inside the book (`lib/search/in_book_search_settings.dart:253`) -> as smart search above, with a range.
- Regex across spaces in the open book (`lib/text_book/view/text_book_search_screen.dart:469`) -> `se_line_regex_*`, `otzaria/lib/regex_text.dart`.
- Query words highlighted in the book view (`lib/search/search_engine_gateway.dart:1243`) -> `otzaria/lib/otzaria_text.dart` (index highlight patterns).
- Search a PDF book, words highlighted (`lib/pdf_book/view/pdf_search_screen.dart:778`) -> book fingerprint + index highlight pattern, `otzaria/lib/otzaria_text.dart` (Otzaria's one-call `preparePdfWordHighlightPattern` is not ported by that name).

Index:

- Build / rebuild the index with progress (`lib/search/view/search_dialog.dart:554`, `lib/indexing/repository/indexing_repository.dart:525`) -> writer (`lines.rs`), `otzaria/lib/index_builder.dart`.
- Economy indexing (`lib/indexing/repository/indexing_repository.dart:208`) -> `throttle.rs`, low-priority writer.
- Update changed books after a library update (`lib/indexing/repository/indexing_repository.dart:3242`) -> `merge_updates.rs`, `otzaria/lib/book_updates.dart`.
- Book order changed (`lib/indexing/repository/indexing_repository.dart:2714`) -> `sort.rs`.
- Add / remove own text and PDF books (`lib/indexing/repository/indexing_repository.dart:1335`, `:1705`, `:1275`) -> shared index, `otzaria/lib/user_documents.dart` (the app extracts PDF text).

Find and navigate (app's own, no full-text index):

- Find a source by reference / title (`lib/find_ref/repository/find_ref_repository.dart:1374`) -> app (seforim.db + its book index).
- Find a heading in the open book (`lib/navigation/view/tab_search_menu.dart:37`) -> app.
- Filter the library by title (`lib/library/view/library_browser.dart:712`) -> app.

Semantic:

- Search by meaning (`lib/semantic_search/repository/semantic_results_source.dart:120`) -> `se_sss_search`.
- Meaning + words in one list, exact or fuzzy words, counts, grouping, order (`lib/semantic_search/repository/semantic_results_source.dart:133`, `lib/semantic_search/engine/onnx_semantic_engine_adapter.dart:181`) -> **gap 1**.
- Mark results good / bad to re-rank the rest (`lib/semantic_search/bloc/semantic_results_bloc.dart:657`) -> **gap 2**.
- Highlight the matching clause (`lib/semantic_search/bloc/semantic_results_bloc.dart:443`) -> `se_sss_highlights`.
- Category counts of semantic results (`lib/semantic_search/view/semantic_search_results_screen.dart:283`) -> app.
- Download / update the model and vectors (`lib/semantic_search/repository/semantic_search_repository.dart:447`) -> `se_sss_update_*` (the engine downloads); the app's own download, mirror or Drive import, then install of the local files (`:1805`) -> `se_sss_update_start` with `mirror_dir` (or `host_http` + `local_source`).
- Verify, compact, retire the old generation (`lib/semantic_search/repository/semantic_search_repository.dart:804`, `:1866`, `:1875`) -> `se_sss_verify` / `_compact` / `_retire_previous`.
- Coverage and covered books (`lib/semantic_search/repository/semantic_search_repository.dart:812`, `:849`) -> `se_sss_coverage` / `_covered_books`.
- Plugins: nearest lines, embed, query tokens (`lib/plugins/bridge/plugin_semantic_bridge.dart:249`, `:106`, `:90`) -> `se_sss_nearest` / `_embed` / `_query_tokens`.

## Kitvei HaKodesh

Runs on this engine at an older pin (namespace `SeforimSearch.Engine`, `C/KitveiHakodesh.Core/KitveiHakodesh.Core.csproj:80`)
under its C# FtsLib (`C/FtsLib-Csharp/FtsLib/Index/FtsSeforimIndex.cs:17`: the engine finds hits and matched terms; parsing,
scopes and snippet windows are FtsLib's).

Library search:

- Search the library, results streamed (`V/features/full-text-search/useFullTextSearch.ts:512`) -> `searcher.rs` (`C/FtsLib-Csharp/FtsLib/Index/FtsSeforimIndex.cs:268`).
- Word signs `*` `%` `~` `^` and the options panel toggles (`V/features/full-text-search/queryWordSyntax.ts:5`) -> app parses (`C/FtsLib-Csharp/FtsLib/Index/FtsQuerySyntax.cs:39`) into `wildcard` / `ftslib_grammar` / `fuzzy_distance` / `ktiv_male_haser`.
- Inflections `+` and synonyms `=` (`V/features/full-text-search/queryWordSyntax.ts:8`) -> app dictionaries (`C/KitveiHakodesh.Core/SeforimDbFullTextSearch/SeforimDbFtsRelatedFormExpander.cs:70`) -> `alternatives`.
- Word distance and word order (`V/features/full-text-search/FullTextSearchOptionsPanel.vue:236`, `:264`) -> `max_word_distance` / `require_ordered`.
- Snippet length in words (`V/features/full-text-search/FullTextSearchOptionsPanel.vue:250`) -> FtsLib's C# snippet window (`snippets.rs` is its port, not used here).
- Snippet texts of the visible rows (`V/webview-host/seforimApi.ts:180`) -> app reads seforim.db.
- Category / book filter tree and `@book` tokens (`V/features/full-text-search/useCatalogFilter.ts:39`, `useAtBookSuggestions.ts:35`) -> app filters the hits by book; `@` suggestions from the documents index.
- Sort the shown hits by relevance (`V/features/full-text-search/fullTextSearchRelevance.ts:1`) -> app (the engine's `relevance` order is not used).
- Footnotes found with their books (`V/features/full-text-search/noteIds.ts:10`) -> notes lines indexed under host note ids.
- Extra libraries searched with the main one (`C/KitveiHakodesh.Core/SeforimDbFullTextSearch/SeforimDbFtsLibrarySet.cs:17`) -> one line index over the joined corpus.
- Index build, progress, reset, index folder (`V/features/full-text-search/useFullTextSearchIndexingStatus.ts:92`, `V/webview-host/bridge.ts:628`, `:607`) -> writer, `throttle.rs`.
- Default book order of results (`V/features/full-text-search/useFullTextSearch.ts:185`) -> app rebuilds the index (`C/KitveiHakodeshService/Ipc/Dispatcher.cs:1973`); `sort.rs` not used.
- Commentary list search (`V/webview-host/seforimApi.ts:635`) -> the full-text index (`C/KitveiHakodeshService/Ipc/Dispatcher.cs:1593`).

Search by meaning:

- Search by meaning tab (`V/features/full-text-search/useFullTextSearch.ts:398`) -> Otzaria sets: `se_sss_search`; Pardes / Zayit packs: **gap 4** (`C/KitveiHakodesh.Core/SemanticSearch/SemanticSearcher.cs:169`).
- Install / update / remove a pack (`V/webview-host/semanticApi.ts:82`, `:83`) -> `se_sss_update_*` (Otzaria sets; vectors the user downloaded: `mirror_dir`); Pardes pack list: app.
- Grade results (`V/webview-host/semanticApi.ts:98`) -> app.

Typing and finding in texts:

- Autocomplete while writing a notebook (`V/features/fast-doc-view/useFastDocViewInlineCompletion.ts:210`) -> `inline_suggest.rs` (`C/FtsLib-Csharp/FtsLib/Index/FtsSeforimCompletion.cs:44`).
- Find in the open book, plain text (`V/features/book-view/useBookViewSearch.ts:172`) -> `substring` (`C/FtsLib-Csharp/FtsLib/Index/FtsSeforimIndex.cs:682`).
- Find in the open book with signs, distance, order (`V/features/book-view/useBookViewSearch.ts:157`) -> `se_find_in_texts`, C# `TextFinder.Find` (ABI 71; gap 5 closed; the app still uses its FtsTextQuery).
- Find in a PDF (`V/features/pdf-reader/pdfDocumentSearch.ts:26`) -> `se_find_in_texts` for signs (ABI 71); plain text: app.
- Find in a FastDocView document / its notes (`V/webview-host/fastDocViewApi.ts:352`, `:358`) -> app.
- Find / replace in a notebook (`V/webview-host/notebooksApi.ts:388`, `:413`) -> app.
- Spelling suggestions (`V/webview-host/notebooksApi.ts:491`) -> Windows spell checker.
- Word add-in: the same pages in a task pane (`KleiKodeshVsto/ProgramInPane`); Word's own regex find (`KleiKodeshVsto/RegexInWord`) -> no engine.

User space and files:

- Index a folder, search it, snippets (`V/webview-host/bridge.ts:1016`, `:1064`) -> shared index + peers, `LocateLines` (`C/KitveiHakodesh.Core/UserSpace/UserSpaceFolderIndexSearch.cs:57`, `:267`).
- Search a folder's text with no index (`V/webview-host/bridge.ts:899`) -> `se_find_in_texts` (ABI 71).
- Find files by name (`V/webview-host/bridge.ts:865`) -> documents index (`C/KitveiHakodesh.Core/LocalFiles/LocalFileIndex.EngineSearch.cs:72`).

Catalog and lookups:

- Quick search (home / address bar): catalog, HebrewBooks, files, add-ins (`V/webview-host/bridge.ts:809`) -> documents index (catalog, files) + app SQLite FTS5 (HebrewBooks).
- Catalog page search (`V/webview-host/bridge.ts:817`) -> documents index (`C/KitveiHakodesh.Core/SeforimDbCatalog/SeforimDbCatalogSearcher.cs:454`).
- Catalog TOC path search (`V/webview-host/bridge.ts:762`) -> documents index.
- Book title search (`V/webview-host/bridge.ts:1121`) -> documents index.
- HebrewBooks catalog search (`V/webview-host/bridge.ts:1215`) -> app SQLite FTS5 (`C/KitveiHakodesh.Core/HebrewBooks/HebrewBooksCatalogDbQueries.cs:54`).
- Find books by name, catalog lookups (`V/webview-host/seforimApi.ts:915`, `:952`) -> app SQL.
- Find a TOC line by title (`V/webview-host/seforimApi.ts:538`) -> app SQL.
- Biographies and bibliography (`V/webview-host/biographiesApi.ts:90`, `:112`) -> app SQL.
- Dictionary lookup (`V/webview-host/dictionaryDb.ts:65`) -> app (Dictionary.db).

## Gaps

| # | Use case | App | Missing in the engine | Size |
|---|---|---|---|---|
| 1 | Meaning + words in one ranked list (exact / fuzzy words, counts, grouping, order, paging) | Otzaria | ✅ Closed (ABI 72): `se_hybrid_search`, C# `SeforimIndex.HybridSearch`, Dart `SeforimIndex.hybridSearch` (words via the full-text options; counts `fulltext_total` / `total` / `group_count`; grouping; order relevance or books in the host's catalogue / generation order; paging in order through `HybridSession`, ABI 74) | - |
| 2 | Mark results good / bad to re-rank the rest | Otzaria | ✅ Closed (ABI 72): the combined search's `votes` (marked lines' texts; Otzaria's Rocchio move, relevant 1.0 / not 0.3); in a `HybridSession` new votes rank the lines not yet shown again, ABI 74) | - |
| 3 | Regex across spaces or anchored over the whole library | Otzaria | Closed in ABI 71: search option `line_regex` (candidates from the pattern's fixed words, the host's texts decide them) | - |
| 4 | Search by meaning on Pardes's own pack (tandem Pardes / Zayit) | Kitvei HaKodesh | A reader of Pardes's Lucene vector pack (old `se_knn_*`, ABI 67); SeforimSemanticSearch reads only its own IVF sets | M |
| 5 | Find with word signs, distance and order in a text with no index (book view, PDF, folder text) | Kitvei HaKodesh | Closed in ABI 71: `se_find_in_texts` (C# `TextFinder.Find`, Dart `findInTexts`) runs the library search's request on given texts | - |
| 6 | Install semantic vectors the app downloaded itself (mirror, Drive import) | both | ✅ Closed (ABI 73): update option `mirror_dir` (a folder with Otzaria's mirror index `otzaria-mirror-api.json`: never the network), or `host_http` + `local_source` (the host answers from its own source); C# `SemanticUpdateRequest.MirrorDir` / `HostHttp`, Dart `SemanticUpdate.start(mirrorDir:, hostHttp:)`; `check_only` shows what it would install. A bare folder of release assets with no mirror index: not supported | - |
| 7 | Both apps on the same data at once: Kitvei HaKodesh reads another app's installed pack in place (`C/KitveiHakodesh.Core/SemanticSearch/SemanticSearchLibrary.cs:69`) | both | The index folder's lock shared by the apps is done (ABI 70, `index/locks.rs`; README roadmap ✅); the vector set's own files belong to SeforimSemanticSearch (its locking not checked here) | - |

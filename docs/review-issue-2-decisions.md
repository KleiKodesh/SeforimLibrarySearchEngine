# Decisions on review issue Otzaria/SeforimLibrarySearchEngine#2

Answers to the "Fix list before Otzaria moves to the engine" review (NE-001..NE-072),
decided with the project owner item by item. Kept here so the issue can be answered later.

| Item | Decision | Why / what was done |
|---|---|---|
| NE-001 library-wide line regex | Not built, not wanted | Otzaria doesn't need it. A line regex (spaces, `^`, `$`, `\b`) runs only in an open book: the engine gives candidate lines, the full regex runs in the host. A library search with a line regex stays rejected. |
| NE-002 several regex words must be ordered + adjacent | Rejected as an engine rule | A regex word is a flag + an FST walk; several are AND-ed like plain words. Order / distance come only from the search's proximity options, which the app sets if it wants (Otzaria: ordered, gap 0). Nothing hardcoded. Slashes are app syntax: the engine takes the bare pattern (92a7b25, ABI 66). |
| NE-003 footnote labels | Already there | The demo labels footnote hits. |
| NE-004 book filter drops notes | Fixed in the demo (3ef0edd) | The demo's `--book` filter adds the notes book. The engine knows no notes rule (no engine flag). Merging a note hit into its source line: not wanted. |
| NE-005 facets miss notes | Fixed in the demo (496348e) | Notes hits count under their real book. |
| NE-007 Otzaria query facade in the package | Rejected | No query syntax in the engine or packages: each app parses its own syntax into words + flags. |
| NE-008 demo bugs Q071 / Q078b / Q063 / Q076b | Need details | These ids are unknown to us; please give the queries. |
| NE-010 query splitters in the engine | Removed | `split_query_words` / `query_word_spans` leave otzaria-compat, the C ABI and the Dart package (syntax parsing is the app's). |
| NE-011 update Otzaria text helpers 7.2.0 -> 7.6.1 | Skipped | Otzaria will highlight the KitveiHakodesh way: from the engine's own highlight marks (returned with each snippet), not by building regex patterns on the screen. Otzaria's highlight-pattern helpers were removed from the engine, C ABI and Dart package (ABI 70). |
| Safe index lifecycle (build, errors, status) | Done (4cc0fbe, ABI 67; C# 094e9e1) | The index stays searchable during a build. A build never deletes on error, resumes at a book boundary and skips an unreadable book. Typed status: missing / building / ready / outdated / unreadable. Typed error code `NeedsRebuild`. |
| NE-051 index version stamp | Done | `index_stamp.json` checked on open: older -> needs rebuild, newer -> `NewerEngine` error, never rebuilt over. Indexes built before the stamp open as current. |
| Default-view speed | Done in part | Goal: unnoticeable (~100 ms), from ONE pass, no second index query, no count that later shrinks. Generation sort by book runs (34c2094); lazy word windows (d544cbb); exact counts early in the same pass (7537631); generation order streams from the scan (1f76e6d, first batch 190 -> 13 ms on a 3M-line bench). |
| SearchPool of isolates / a second Dart worker | Not needed | A user runs one search at a time; a new search cancels the previous one. |
| NE-022 / NE-024 counts + first page first | Done | Covered by the speed fixes: counts and first batch from the same pass (~10 ms). |
| NE-025 cancellation everywhere | Doing | Rule: every search is cancellable; a new search cancels the previous one; any search can be cancelled on demand. |
| NE-026 SearchPool / parallel searches | Not needed | One search at a time; a new search cancels the previous one. |
| NE-027 grouping without fetching all hits | Skipped | Grouping hits (same section / identical text) is the app's display job, and collapsing hits into groups is not what users want anyway. The library_test:154 part was fixed (2320608). |
| NE-028 startup memory + lexicon load | Done (load); memory n/a | Engine memory is ~65 MB. Lexicons now parse on first use: startup 690-1,080 -> ~3.5 ms (first acronym search ~340 ms, first translation search ~150 ms). The Dart process itself is ~270 MB before any lexicon (VM + native lib), outside the lexicon code. |
| NE-029 memory cap per search session | Skipped | A new search cancels the previous one, so only one session is alive: nothing piles up. |
| NE-030 results cache in Dart | App's job | Useful for scroll persistence, but that is app logic, not the search engine. |
| NE-031 orderStamp getter | Done (ABI 72) | `se_index_order_stamp` / Dart `orderStamp`: same stamp a search reports. |
| NE-032 row ranges -> position ranges | Done (ABI 73) | Mapping the host's own line ids to the engine's is engine logic: the search takes a filter on the host's ids, no host translation. |
| NE-033 per-hit text status / renumbering detection | App's job | The window is short (an update in progress). The app knows which books are mid-update and filters those hits by line id. |
| NE-034 index info in Dart | Done | `IndexBuildRecord`: typed view of the build record (indexed books, text hashes, pending / skipped). No engine change: the record is our Dart builder's. |
| NE-036 / NE-037 snippet tags | Done (NE-036 fixed; NE-037 n/a: no HTML renderer in our code) | Rule: snippets carry no tags except the highlight marks; marks end at word bounds. |
| NE-039 findPdfWordMatches | App's job | The engine returns data: each hit's matched word positions (`se_search_hit_positions`). Turning positions into boxes on the page is the app's, with PDFium, as KitveiHakodesh does (word numbering of the page text + PDFium drawing). |
| Code layout (from NE-046 discussion) | Doing | No Dart / C# packages: a generic engine-API folder per language, plus app folders (Dart `otzaria`, C# KitveiHakodesh) imported as source and split by concern. |
| NE-046 book map at full build | Decided (after the layout move) | The full build records each book's text fingerprint, so a new seforim.db re-indexes only changed books. |
| NE-066 Dart tests in CI | Done (2320608) | Dart test + analyze for all three packages; non-blocking clippy. |
| C# PRAGMA under a non-English locale | Fixed (6e719bc) | Numbers formatted with the invariant culture. |

Open items continue from NE-046 in the issue's order.

# Search timing report (2026-11-30 07:42)

Engine: FtsLib (KitveiHakodesh Core searcher). Runs per query: 3 (median, after one warm-up). Index: `C:/bench/indexes/ftslib` (817.0 MB). Runner: `D:/a/SeforimLibrarySearchEngine/SeforimLibrarySearchEngine/tools/parity/FtsLibDump/bin/Release/net10.0-windows10.0.19041/FtsLibDump.exe`.

| # | query | dist | exit | engine hits | shown hits | weight ms | walks + collect ms | host ms | first batch ms | total ms | process ms |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 | ה' אלהים | - | 0 | - | 45,667 | - | - | 3,678 | 242 | 3,678 | 3,786 |
| 1 | ר' עקיבא | 0 | 0 | - | 10,753 | - | - | 2,464 | 246 | 2,464 | 2,567 |
| 2 | אמר ר | 0 | 0 | - | 40,438 | - | - | 9,927 | 241 | 9,927 | 10,037 |
| 3 | ב ג | - | 0 | - | 135,669 | - | - | 9,488 | 231 | 9,488 | 9,610 |
| 4 | משה אהרן | 1 | 0 | - | 3,739 | - | - | 2,437 | 214 | 2,437 | 2,543 |
| 5 | משה ו אהרן | 0 | 0 | - | 1 | - | - | 915 | 723 | 915 | 1,006 |
| 6 | פרק 1 | - | 0 | - | 6,390 | - | - | 500 | 245 | 500 | 594 |
| 7 | סימן 12 | - | 0 | - | 124 | - | - | 252 | 251 | 252 | 342 |
| 8 | דף 2 עמוד | 1 | 0 | - | 0 | - | - | 218 | - | 218 | 308 |
| 9 | ב5 | - | 0 | - | 8 | - | - | 212 | 211 | 212 | 300 |
| 10 | 12* | - | 0 | - | 13,307 | - | - | 1,072 | 243 | 1,072 | 1,171 |
| 11 | א~1 | - | 0 | - | 5,475,472 | - | - | 128,071 | 237 | 128,071 | 128,214 |
| 12 | אמר ה | 2 | 0 | - | 24,428 | - | - | 11,064 | 231 | 11,064 | 11,176 |
| 13 | ס"ק 3 | 0 | 0 | - | 1 | - | - | 364 | 364 | 364 | 454 |

14 queries, 0 failed.

Stages: weight = query weight build (engine); walks + collect = FST walks / FM lookups + caps and postings to hits (engine); host = text fetch from seforim.db + snippet locate + neighbour widening; process = whole process incl. start-up and index open.
Full logs: search-<n>.log next to this report.

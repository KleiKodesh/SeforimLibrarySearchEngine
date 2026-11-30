# Search timing report (2026-11-30 07:19)

Engine: tantivy engine (SeforimSearch.Demo). Runs per query: 3 (median, after one warm-up). Index: `C:/bench/indexes/ours-pos` (1,822.4 MB). Runner: `D:/a/SeforimLibrarySearchEngine/SeforimLibrarySearchEngine/csharp/SeforimSearch.Demo/bin/Release/net10.0/SeforimSearch.Demo.exe`.

| # | query | dist | exit | engine hits | shown hits | weight ms | walks + collect ms | host ms | first batch ms | total ms | process ms |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 | ה' אלהים | - | 0 | 0 | 45,667 | 0.0 | 6.6 | 772 | 210 | 778 | 910 |
| 1 | ר' עקיבא | 0 | 0 | 0 | 10,753 | 0.0 | 5.1 | 371 | 191 | 376 | 504 |
| 2 | אמר ר | 0 | 0 | 0 | 40,438 | 0.0 | 7.1 | 780 | 267 | 787 | 928 |
| 3 | ב ג | - | 0 | 0 | 135,669 | 0.0 | 7.1 | 1,622 | 254 | 1,629 | 1,786 |
| 4 | משה אהרן | 1 | 0 | 0 | 3,739 | 0.0 | 5.0 | 262 | 203 | 267 | 396 |
| 5 | משה ו אהרן | 0 | 0 | 0 | 1 | 0.0 | 6.7 | 166 | 166 | 173 | 303 |
| 6 | פרק 1 | - | 0 | 0 | 6,390 | 0.0 | 5.4 | 264 | 189 | 269 | 377 |
| 7 | סימן 12 | - | 0 | 0 | 124 | 0.0 | 5.0 | 192 | 187 | 197 | 303 |
| 8 | דף 2 עמוד | 1 | 0 | 0 | 0 | 0.0 | 6.0 | 94 | - | 100 | 204 |
| 9 | ב5 | - | 0 | 0 | 8 | 0.0 | 4.1 | 158 | 147 | 162 | 263 |
| 10 | 12* | - | 0 | 0 | 13,307 | 0.0 | 5.6 | 380 | 178 | 385 | 499 |
| 11 | א~1 | - | 0 | 0 | 5,475,472 | 0.1 | 43.4 | 35,148 | 4,898 | 35,191 | 35,441 |
| 12 | אמר ה | 2 | 0 | 0 | 24,428 | 0.1 | 7.6 | 628 | 271 | 636 | 765 |
| 13 | ס"ק 3 | 0 | 0 | 0 | 1 | 0.0 | 4.5 | 161 | 158 | 166 | 269 |

14 queries, 0 failed.

Stages: weight = query weight build (engine); walks + collect = FST walks / FM lookups + caps and postings to hits (engine); host = text fetch from seforim.db + snippet locate + neighbour widening; process = whole process incl. start-up and index open.
Full logs: search-<n>.log next to this report.

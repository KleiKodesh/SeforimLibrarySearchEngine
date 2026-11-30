# Search timing report (2026-11-30 07:31)

Engine: tantivy engine (SeforimSearch.Demo). Runs per query: 3 (median, after one warm-up). Index: `C:/bench/indexes/ours-nopos` (872.1 MB). Runner: `D:/a/SeforimLibrarySearchEngine/SeforimLibrarySearchEngine/csharp/SeforimSearch.Demo/bin/Release/net10.0/SeforimSearch.Demo.exe`.

| # | query | dist | exit | engine hits | shown hits | weight ms | walks + collect ms | host ms | first batch ms | total ms | process ms |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 | ה' אלהים | - | 0 | 45,667 | 45,667 | 0.0 | 17.1 | 3,504 | 202 | 3,524 | 3,680 |
| 1 | ר' עקיבא | 0 | 0 | 15,752 | 10,753 | 0.0 | 10.4 | 1,738 | 192 | 1,748 | 1,893 |
| 2 | אמר ר | 0 | 0 | 139,168 | 40,438 | 0.0 | 24.7 | 8,928 | 201 | 8,952 | 9,114 |
| 3 | ב ג | - | 0 | 135,669 | 135,669 | 0.0 | 28.4 | 8,842 | 197 | 8,871 | 9,044 |
| 4 | משה אהרן | 1 | 0 | 15,574 | 3,739 | 0.0 | 10.8 | 1,488 | 169 | 1,499 | 1,634 |
| 5 | משה ו אהרן | 0 | 0 | 2,057 | 1 | 0.0 | 8.6 | 518 | 415 | 527 | 641 |
| 6 | פרק 1 | - | 0 | 6,390 | 6,390 | 0.0 | 7.0 | 437 | 185 | 444 | 564 |
| 7 | סימן 12 | - | 0 | 124 | 124 | 0.0 | 5.9 | 191 | 184 | 197 | 301 |
| 8 | דף 2 עמוד | 1 | 0 | 23 | 0 | 0.0 | 6.4 | 149 | - | 155 | 257 |
| 9 | ב5 | - | 0 | 8 | 8 | 0.0 | 4.1 | 171 | 160 | 175 | 276 |
| 10 | 12* | - | 0 | 13,307 | 13,307 | 0.0 | 7.9 | 942 | 177 | 950 | 1,078 |
| 11 | א~1 | - | 0 | 5,475,472 | 5,475,472 | 0.1 | 330.2 | 130,127 | 753 | 130,457 | 130,805 |
| 12 | אמר ה | 2 | 0 | 156,718 | 24,428 | 0.0 | 28.8 | 9,447 | 194 | 9,478 | 9,632 |
| 13 | ס"ק 3 | 0 | 0 | 4,367 | 1 | 0.0 | 5.8 | 272 | 270 | 278 | 386 |

14 queries, 0 failed.

Stages: weight = query weight build (engine); walks + collect = FST walks / FM lookups + caps and postings to hits (engine); host = text fetch from seforim.db + snippet locate + neighbour widening; process = whole process incl. start-up and index open.
Full logs: search-<n>.log next to this report.

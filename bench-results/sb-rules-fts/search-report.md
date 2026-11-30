# Search timing report (2026-11-30 08:03)

Engine: FtsLib (KitveiHakodesh Core searcher). Runs per query: 3 (median, after one warm-up). Index: `C:/bench/indexes/ftslib` (817.0 MB). Runner: `D:/a/SeforimLibrarySearchEngine/SeforimLibrarySearchEngine/tools/parity/FtsLibDump/bin/Release/net10.0-windows10.0.19041/FtsLibDump.exe`.

| # | query | dist | exit | engine hits | shown hits | weight ms | walks + collect ms | host ms | first batch ms | total ms | process ms |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 | ע.ש | - | 0 | - | 310,526 | - | - | 14,035 | 257 | 14,035 | 14,159 |
| 1 | עש | - | 0 | - | 310,526 | - | - | 14,239 | 256 | 14,239 | 14,356 |
| 2 | א.ב | - | 0 | - | 59,125 | - | - | 4,515 | 239 | 4,515 | 4,629 |
| 3 | וי[א]מר | - | 0 | - | 72,719 | - | - | 4,787 | 215 | 4,787 | 4,908 |
| 4 | ויאמר‏ משה | 0 | 0 | - | 3,731 | - | - | 2,794 | 229 | 2,794 | 2,896 |
| 5 | the | - | 0 | - | 2,815 | - | - | 375 | 226 | 375 | 466 |
| 6 | torah | - | 0 | - | 53 | - | - | 225 | 225 | 225 | 315 |
| 7 | de la | - | 0 | - | 4 | - | - | 209 | 209 | 209 | 297 |
| 8 | בabc | - | 0 | - | 0 | - | - | 107 | - | 107 | 195 |
| 9 | και | - | 0 | - | 0 | - | - | 106 | - | 106 | 193 |
| 10 | תוס' | - | 0 | - | 184,320 | - | - | 8,366 | 239 | 8,366 | 8,478 |
| 11 | תוס' ד״ה | 2 | 0 | - | 51,331 | - | - | 4,787 | 264 | 4,787 | 4,894 |
| 12 | ר' יוחנן | 0 | 0 | - | 44,017 | - | - | 5,038 | 257 | 5,038 | 5,148 |
| 13 | רש”י | - | 0 | - | 367,347 | - | - | 16,585 | 234 | 16,585 | 16,715 |
| 14 | ז’ל | - | 0 | - | 509,528 | - | - | 23,052 | 241 | 23,052 | 23,175 |
| 15 | רמב”ם הלכות | 3 | 0 | - | 1,454 | - | - | 577 | 276 | 577 | 673 |
| 16 | שׂלום | - | 0 | - | 58,628 | - | - | 3,956 | 240 | 3,956 | 4,070 |
| 17 | (הוצא) [היצא] | - | 0 | - | 237 | - | - | 252 | 252 | 252 | 342 |
| 18 | היצא אותם | 1 | 0 | - | 1 | - | - | 217 | 217 | 217 | 313 |
| 19 | משה אאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאא רבנו | 1 | 0 | - | 2,422 | - | - | 879 | 266 | 879 | 978 |
| 20 | משה רבנו | 0 | 0 | - | 2,383 | - | - | 853 | 268 | 853 | 950 |

21 queries, 0 failed.

Stages: weight = query weight build (engine); walks + collect = FST walks / FM lookups + caps and postings to hits (engine); host = text fetch from seforim.db + snippet locate + neighbour widening; process = whole process incl. start-up and index open.
Full logs: search-<n>.log next to this report.

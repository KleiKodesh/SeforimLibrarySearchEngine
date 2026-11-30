# Search timing report (2026-11-30 07:49)

Engine: tantivy engine (SeforimSearch.Demo). Runs per query: 3 (median, after one warm-up). Index: `C:/bench/indexes/ours-pos` (1,822.4 MB). Runner: `D:/a/SeforimLibrarySearchEngine/SeforimLibrarySearchEngine/csharp/SeforimSearch.Demo/bin/Release/net10.0/SeforimSearch.Demo.exe`.

| # | query | dist | exit | engine hits | shown hits | weight ms | walks + collect ms | host ms | first batch ms | total ms | process ms |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 | ע.ש | - | 0 | 0 | 310,526 | 0.0 | 5.0 | 2,721 | 294 | 2,726 | 2,867 |
| 1 | עש | - | 0 | 0 | 310,526 | 0.0 | 4.7 | 2,516 | 297 | 2,520 | 2,663 |
| 2 | א.ב | - | 0 | 0 | 59,125 | 0.0 | 4.3 | 839 | 196 | 843 | 985 |
| 3 | וי[א]מר | - | 0 | 0 | 72,719 | 0.0 | 4.0 | 1,011 | 197 | 1,015 | 1,155 |
| 4 | ויאמר‏ משה | 0 | 0 | 0 | 3,731 | 0.0 | 4.7 | 231 | 187 | 236 | 349 |
| 5 | the | - | 0 | 0 | 2,815 | 0.0 | 4.1 | 204 | 178 | 208 | 314 |
| 6 | torah | - | 0 | 0 | 53 | 0.0 | 3.7 | 173 | 168 | 177 | 280 |
| 7 | de la | - | 0 | 0 | 4 | 0.0 | 4.6 | 164 | 160 | 169 | 272 |
| 8 | בabc | - | 0 | 0 | 0 | 0.0 | 4.2 | 93 | - | 97 | 200 |
| 9 | και | - | 0 | 0 | 0 | 0.0 | 3.9 | 93 | - | 97 | 199 |
| 10 | תוס' | - | 0 | 0 | 184,320 | 0.0 | 4.5 | 1,756 | 239 | 1,761 | 1,900 |
| 11 | תוס' ד״ה | 2 | 0 | 0 | 51,331 | 0.0 | 5.5 | 801 | 228 | 807 | 936 |
| 12 | ר' יוחנן | 0 | 0 | 0 | 44,017 | 0.0 | 5.4 | 799 | 225 | 805 | 938 |
| 13 | רש”י | - | 0 | 0 | 367,347 | 0.0 | 4.8 | 2,865 | 300 | 2,870 | 3,021 |
| 14 | ז’ל | - | 0 | 0 | 509,528 | 0.0 | 5.4 | 3,880 | 385 | 3,885 | 4,037 |
| 15 | רמב”ם הלכות | 3 | 0 | 0 | 1,454 | 0.0 | 4.9 | 210 | 181 | 215 | 326 |
| 16 | שׂלום | - | 0 | 0 | 58,628 | 0.0 | 4.2 | 879 | 194 | 883 | 1,021 |
| 17 | (הוצא) [היצא] | - | 0 | 0 | 237 | 0.0 | 4.3 | 176 | 171 | 180 | 287 |
| 18 | היצא אותם | 1 | 0 | 0 | 1 | 0.0 | 4.3 | 154 | 151 | 159 | 266 |
| 19 | משה אאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאא רבנו | 1 | 0 | 0 | 2,422 | 0.0 | 4.9 | 225 | 191 | 230 | 343 |
| 20 | משה רבנו | 0 | 0 | 0 | 2,383 | 0.0 | 4.8 | 211 | 181 | 216 | 325 |

21 queries, 0 failed.

Stages: weight = query weight build (engine); walks + collect = FST walks / FM lookups + caps and postings to hits (engine); host = text fetch from seforim.db + snippet locate + neighbour widening; process = whole process incl. start-up and index open.
Full logs: search-<n>.log next to this report.

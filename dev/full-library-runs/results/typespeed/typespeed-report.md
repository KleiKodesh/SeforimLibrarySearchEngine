# First-page search speed per search type

Index ours-marks; page 50; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.12-d25c02bd.x86_64), arch: x86_64;CPU: AMD EPYC 7763 64-Core Processor                , cores 4, RAM 16 GB;; commit 71643d4518, run 51124769839.

First page = 50 rows with snippets in the caller's hands (the harness header, dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the warm runs in one process (in brackets the slowest warm run); cold = the process's first search. Budget (CONTRIBUTING.md): 100 ms warm through each host; **bold** = over budget. Units: ms below one second, minutes otherwise.

## Single word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| single-common | 826,951 | 7 ms (7 ms) | 7 ms (8 ms) | 11 ms | 9 ms | 83 ms | 28 ms | 5 ms / 1 ms / 0 ms; 298 ms; 29 ms |
| single-medium | 121,449 | 6 ms (6 ms) | 6 ms (6 ms) | 3 ms | 8 ms | 84 ms | 20 ms | 5 ms / 1 ms / 0 ms; 46 ms; 18 ms |
| single-rare | 284 | 9 ms (10 ms) | 9 ms (14 ms) | 7 ms | 25 ms | 80 ms | 32 ms | 4 ms / 2 ms / 1 ms; 7 ms; 14 ms |

## Several words, same line

Dart: advanced, any order within 30 words; C#: FtsLib words (same line); Otzaria: scope SameParagraph.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| and-common | 126,820 | 17 ms (17 ms) | 14 ms (16 ms) | 13 ms | 23 ms | 85 ms | 37 ms | 12 ms / 1 ms / 1 ms; 170 ms; 66 ms |
| and-medium | 20,661 | 12 ms (13 ms) | 7 ms (8 ms) | 5 ms | 17 ms | 75 ms | 30 ms | 9 ms / 1 ms / 0 ms; 33 ms; 35 ms |
| and-rare | 153 | 13 ms (14 ms) | 10 ms (15 ms) | 10 ms | 24 ms | 77 ms | 36 ms | 8 ms / 2 ms / 1 ms; 12 ms; 30 ms |

## Exact phrase (may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| phrase-common | 67,751 | 30 ms (31 ms) | 30 ms (31 ms) | 30 ms | 34 ms | 109 ms | 58 ms | 27 ms / 1 ms / 1 ms; 326 ms; 288 ms |
| phrase-medium | 5,083 | 27 ms (29 ms) | 25 ms (27 ms) | 15 ms | 59 ms | 96 ms | 43 ms | 19 ms / 1 ms / 1 ms; 51 ms; 48 ms |
| phrase-rare | 65 | 20 ms (20 ms) | 20 ms (25 ms) | 18 ms | 28 ms | 82 ms | 42 ms | 16 ms / 2 ms / 1 ms; 19 ms; 16 ms |

## Word distance 3, in order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | 80,651 | 29 ms (29 ms) | 19 ms (19 ms) | 86 ms | 31 ms | 84 ms | 115 ms | 27 ms / 1 ms / 1 ms; 333 ms; 286 ms |
| dist-ordered-medium | 10,874 | 20 ms (21 ms) | 15 ms (15 ms) | 26 ms | 20 ms | 87 ms | 54 ms | 16 ms / 1 ms / 0 ms; 55 ms; 50 ms |
| dist-ordered-rare | 66 | 19 ms (19 ms) | 17 ms (22 ms) | 17 ms | 21 ms | 83 ms | 46 ms | 15 ms / 2 ms / 1 ms; 18 ms; 15 ms |

## Word distance 3, any order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| dist-any-common | 95,498 | 28 ms (28 ms) | 19 ms (19 ms) | 34 ms | 28 ms | 97 ms | 60 ms | 24 ms / 1 ms / 1 ms; 415 ms; 350 ms |
| dist-any-medium | 13,229 | 21 ms (23 ms) | 15 ms (15 ms) | 9 ms | 21 ms | 92 ms | 34 ms | 17 ms / 1 ms / 0 ms; 64 ms; 57 ms |
| dist-any-rare | 67 | 20 ms (22 ms) | 18 ms (23 ms) | 11 ms | 21 ms | 83 ms | 36 ms | 15 ms / 3 ms / 1 ms; 19 ms; 15 ms |

## Word + any letters after (wildcard word*)

Dart: the Otzaria option suffixes; C#: FtsLib `word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| prefix-common | 1,269,664 | 20 ms (20 ms) | 15 ms (15 ms) | 17 ms | 22 ms | 82 ms | 34 ms | 18 ms / 1 ms / 0 ms; 516 ms; 53 ms |
| prefix-medium | 121,908 | 7 ms (8 ms) | 7 ms (8 ms) | 4 ms | 9 ms | 76 ms | 20 ms | 6 ms / 1 ms / 0 ms; 46 ms; 18 ms |
| prefix-rare | 293 | 9 ms (9 ms) | 9 ms (13 ms) | 7 ms | 10 ms | 77 ms | 31 ms | 5 ms / 2 ms / 1 ms; 8 ms; 13 ms |

## Any letters + word (wildcard *word)

Dart: the Otzaria option prefixes; C#: FtsLib `*word`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| suffix-common | 1,710,553 | 32 ms (36 ms) | 30 ms (31 ms) | 30 ms | 38 ms | 106 ms | 86 ms | 30 ms / 1 ms / 0 ms; 753 ms; 88 ms |
| suffix-medium | 130,057 | 8 ms (8 ms) | 8 ms (9 ms) | 5 ms | 11 ms | 84 ms | 65 ms | 7 ms / 1 ms / 0 ms; 54 ms; 22 ms |
| suffix-rare | 439 | 8 ms (9 ms) | 9 ms (13 ms) | 10 ms | 13 ms | 75 ms | 70 ms | 5 ms / 2 ms / 1 ms; 8 ms; 14 ms |

## Part of a word (wildcard *word*)

Dart: the Otzaria option part of word; C#: FtsLib `*word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| infix-common | 2,207,335 | 58 ms (63 ms) | 61 ms (68 ms) | 52 ms | 60 ms | 141 ms | 118 ms | 54 ms / 1 ms / 0 ms; 0.02 min; 141 ms |
| infix-medium | 130,554 | 9 ms (9 ms) | 10 ms (10 ms) | 6 ms | 12 ms | 81 ms | 35 ms | 7 ms / 1 ms / 0 ms; 58 ms; 22 ms |
| infix-rare | 452 | 9 ms (9 ms) | 10 ms (14 ms) | 9 ms | 11 ms | 75 ms | 45 ms | 5 ms / 2 ms / 1 ms; 8 ms; 14 ms |

## Part of a word, expansion cap 50,000 (Otzaria's)

Dart: part of word with --max-expanded 50000 (Otzaria's cap); C#: none.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| infix-cap50k-common | 2,223,963 | 55 ms (60 ms) | - | 51 ms | 58 ms | - | 124 ms | 50 ms / 1 ms / 0 ms; 0.02 min; 146 ms |
| infix-cap50k-medium | 130,554 | 8 ms (8 ms) | - | 5 ms | 11 ms | - | 42 ms | 7 ms / 1 ms / 0 ms; 57 ms; 22 ms |
| infix-cap50k-rare | 452 | 9 ms (10 ms) | - | 8 ms | 10 ms | - | 45 ms | 5 ms / 2 ms / 1 ms; 8 ms; 14 ms |

## Typos and part of a word together

Dart: --typos --partial; C#: none; Otzaria: both options on the word.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| typo-partial-common | 2,204,294 | 77 ms (80 ms) | - | 66 ms | 79 ms | - | 137 ms | 72 ms / 1 ms / 0 ms; 0.02 min; 177 ms |
| typo-partial-medium | 158,631 | 29 ms (30 ms) | - | 17 ms | 33 ms | - | 110 ms | 27 ms / 1 ms / 0 ms; 95 ms; 60 ms |
| typo-partial-rare | 1,082 | 10 ms (11 ms) | - | 5 ms | 18 ms | - | 108 ms | 8 ms / 1 ms / 0 ms; 10 ms; 19 ms |

## Fuzzy, distance 1

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | 719,928 | 13 ms (15 ms) | 15 ms (20 ms) | 17 ms | 17 ms | 94 ms | 39 ms | 12 ms / 1 ms / 0 ms; 300 ms; 57 ms |
| fuzzy1-medium | 140,823 | 11 ms (11 ms) | 13 ms (13 ms) | 10 ms | 13 ms | 84 ms | 31 ms | 10 ms / 1 ms / 0 ms; 62 ms; 41 ms |
| fuzzy1-rare | 561 | 11 ms (11 ms) | 10 ms (11 ms) | 10 ms | 17 ms | 83 ms | 39 ms | 7 ms / 1 ms / 0 ms; 9 ms; 29 ms |

## Fuzzy, distance 2

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | 3,137,149 | **107 ms** (117 ms) | **117 ms** (130 ms) | 82 ms | 125 ms | 208 ms | 117 ms | 99 ms / 1 ms / 0 ms; 0.03 min; 473 ms |
| fuzzy2-medium | 811,626 | 52 ms (55 ms) | 61 ms (63 ms) | 73 ms | 59 ms | 135 ms | 101 ms | 51 ms / 1 ms / 0 ms; 414 ms; 253 ms |
| fuzzy2-rare | 163,637 | 30 ms (36 ms) | 31 ms (41 ms) | 59 ms | 34 ms | 101 ms | 91 ms | 28 ms / 1 ms / 0 ms; 94 ms; 179 ms |

## Vocalized query, nikud ignored

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| nikud-free-common | 826,951 | 6 ms (7 ms) | 8 ms (9 ms) | 10 ms | 8 ms | 78 ms | 29 ms | 5 ms / 1 ms / 0 ms; 283 ms; 29 ms |
| nikud-free-medium | 121,449 | 6 ms (6 ms) | 6 ms (7 ms) | 3 ms | 8 ms | 74 ms | 19 ms | 5 ms / 1 ms / 0 ms; 44 ms; 17 ms |
| nikud-free-rare | 284 | 8 ms (9 ms) | 8 ms (12 ms) | 6 ms | 10 ms | 76 ms | 31 ms | 4 ms / 2 ms / 1 ms; 7 ms; 14 ms |

## Vocalized query, nikud required

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| nikud-req-common | 826,951 | 7 ms (8 ms) | 6 ms (7 ms) | 3 ms | 9 ms | 74 ms | 19 ms | 5 ms / 1 ms / 0 ms; 284 ms; 29 ms |
| nikud-req-medium | 121,449 | 6 ms (6 ms) | 8 ms (9 ms) | 2 ms | 8 ms | 69 ms | 18 ms | 5 ms / 1 ms / 0 ms; 44 ms; 18 ms |
| nikud-req-rare | 284 | 8 ms (8 ms) | 6 ms (6 ms) | 5 ms | 10 ms | 69 ms | 29 ms | 5 ms / 2 ms / 1 ms; 7 ms; 13 ms |

## Grammatical prefixes + suffixes

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| grammar-common | 648,523 | 36 ms (43 ms) | 43 ms (49 ms) | 12 ms | 40 ms | 114 ms | 35 ms | 35 ms / 1 ms / 0 ms; 294 ms; 148 ms |
| grammar-medium | 130,492 | 35 ms (36 ms) | 39 ms (41 ms) | 5 ms | 38 ms | 112 ms | 26 ms | 34 ms / 1 ms / 0 ms; 82 ms; 141 ms |
| grammar-rare | 446 | 31 ms (32 ms) | 35 ms (38 ms) | 8 ms | 32 ms | 99 ms | 38 ms | 27 ms / 2 ms / 1 ms; 30 ms; 113 ms |

## Full / defective spelling

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| ktiv-common | 258,382 | 9 ms (10 ms) | 9 ms (10 ms) | 7 ms | 13 ms | 79 ms | 32 ms | 5 ms / 1 ms / 1 ms; 86 ms; 21 ms |
| ktiv-medium | 121,485 | 7 ms (7 ms) | 7 ms (8 ms) | 4 ms | 9 ms | 76 ms | 20 ms | 5 ms / 1 ms / 0 ms; 46 ms; 19 ms |
| ktiv-rare | 293 | 8 ms (9 ms) | 9 ms (12 ms) | 8 ms | 11 ms | 72 ms | 32 ms | 5 ms / 2 ms / 1 ms; 7 ms; 13 ms |

## Negative word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| negative-common | 671,558 | 6 ms (7 ms) | 9 ms (10 ms) | 14 ms | 9 ms | 74 ms | 32 ms | 5 ms / 1 ms / 0 ms; 236 ms; 32 ms |
| negative-medium | 96,717 | 6 ms (8 ms) | 7 ms (8 ms) | 5 ms | 9 ms | 76 ms | 28 ms | 5 ms / 1 ms / 0 ms; 38 ms; 20 ms |
| negative-rare | 122 | 8 ms (8 ms) | 8 ms (8 ms) | 7 ms | 13 ms | 74 ms | 32 ms | 5 ms / 1 ms / 1 ms; 7 ms; 15 ms |

## User regex (word kind)

Dart only: the C# API has no user regex (Kitvei HaKodesh does not use it); Otzaria 5babbce: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| regex-common | 1,104,497 | 8 ms (8 ms) | - | - | 10 ms | - | - | 7 ms / 1 ms / 0 ms; 438 ms; 37 ms |
| regex-medium | 121,516 | 6 ms (6 ms) | - | - | 7 ms | - | - | 5 ms / 1 ms / 0 ms; 44 ms; 18 ms |
| regex-rare | 394 | 7 ms (7 ms) | - | - | 9 ms | - | - | 4 ms / 1 ms / 0 ms; 6 ms; 14 ms |

## User regex (line kind: across spaces, ^ / $)

Dart only: the C# API carries line_regex but Kitvei HaKodesh does not use it; Otzaria: not run. The hits are candidates the texts decide (the Dart Library pulls until the page is filled); the engine timing log's `candidates` / `matches` give how many lines the index named beside how many match. regex-line-scan has no selective fixed word: every line is a candidate (the worst case); the others: alternation, a bounded gap, one word between, a partial word, `$`, a letter class.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| regex-line-common | 21,001 | 22 ms (24 ms) | - | - | 100 ms | - | - | 13 ms / 1 ms / 0 ms; 74 ms; 74 ms |
| regex-line-medium | 7,660 | 15 ms (15 ms) | - | - | 72 ms | - | - | 13 ms / 1 ms / 0 ms; 22 ms; 22 ms |
| regex-line-rare | 46 | 5 ms (6 ms) | - | - | 64 ms | - | - | 4 ms / 1 ms / 0 ms; 5 ms; 4 ms |
| regex-line-scan | 2,153,949 | 65 ms (68 ms) | - | - | 66 ms | - | - | 6 ms / 1 ms / 0 ms; 129 ms; 169 ms |
| regex-line-alt | 21,589 | 45 ms (47 ms) | - | - | 103 ms | - | - | 32 ms / 1 ms / 0 ms; 101 ms; 102 ms |
| regex-line-gap | 3,995 | 60 ms (67 ms) | - | - | 124 ms | - | - | 48 ms / 2 ms / 2 ms; 119 ms; 118 ms |
| regex-line-words | 298,474 | **482 ms** (488 ms) | - | - | 399 ms | - | - | 31 ms / 1 ms / 0 ms; 364 ms; 370 ms |
| regex-line-partial | 2,150 | 30 ms (33 ms) | - | - | 95 ms | - | - | 23 ms / 1 ms / 0 ms; 37 ms; 36 ms |
| regex-line-end | 1,324 | **206 ms** (212 ms) | - | - | 278 ms | - | - | 141 ms / 1 ms / 0 ms; 193 ms; 194 ms |
| regex-line-class | 5,214 | 56 ms (59 ms) | - | - | 113 ms | - | - | 48 ms / 1 ms / 0 ms; 124 ms; 124 ms |

## Cross-line (adjacent words, may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| cross-line-common | 67,751 | 30 ms (30 ms) | 19 ms (19 ms) | 35 ms | 34 ms | 91 ms | 62 ms | 26 ms / 1 ms / 1 ms; 329 ms; 281 ms |
| cross-line-medium | 5,083 | 24 ms (30 ms) | 16 ms (16 ms) | 15 ms | 24 ms | 88 ms | 44 ms | 19 ms / 1 ms / 1 ms; 51 ms; 49 ms |
| cross-line-rare | 65 | 18 ms (19 ms) | 18 ms (23 ms) | 16 ms | 20 ms | 79 ms | 44 ms | 15 ms / 2 ms / 1 ms; 18 ms; 15 ms |

## Same section

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| same-section-common | 482,400 | 50 ms (52 ms) | 54 ms (61 ms) | 56 ms | 54 ms | 130 ms | 84 ms | 49 ms / 1 ms / 0 ms; 269 ms; 76 ms |
| same-section-medium | 79,387 | 22 ms (22 ms) | 25 ms (28 ms) | 21 ms | 24 ms | 101 ms | 39 ms | 22 ms / 1 ms / 0 ms; 56 ms; 38 ms |
| same-section-rare | 273 | 15 ms (16 ms) | 17 ms (21 ms) | 13 ms | 15 ms | 79 ms | 37 ms | 12 ms / 2 ms / 1 ms; 15 ms; 24 ms |

## Book filter: the 50 books with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| books50-common | 143,004 | 7 ms (8 ms) | 9 ms (9 ms) | 9 ms | 34 ms | 107 ms | 31 ms | 5 ms / 1 ms / 0 ms; 60 ms; 32 ms |
| books50-medium | 30,994 | 7 ms (8 ms) | 6 ms (7 ms) | 6 ms | 36 ms | 96 ms | 29 ms | 5 ms / 1 ms / 0 ms; 16 ms; 17 ms |
| books50-rare | 42 | 6 ms (6 ms) | 7 ms (8 ms) | 9 ms | 42 ms | 97 ms | 31 ms | 4 ms / 1 ms / 1 ms; 6 ms; 14 ms |

## Book filter: the book with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| books1-common | 3,428 | 7 ms (7 ms) | 8 ms (8 ms) | 4 ms | 35 ms | 92 ms | 26 ms | 6 ms / 1 ms / 0 ms; 8 ms; 28 ms |
| books1-medium | 3,565 | 6 ms (6 ms) | 7 ms (7 ms) | - | 58 ms | 95 ms | - | 5 ms / 1 ms / 1 ms; 7 ms; 18 ms |
| books1-rare | 0 | 3 ms (3 ms) | 4 ms (5 ms) | - | 30 ms | 50 ms | - | 4 ms / 0 ms / 0 ms; 4 ms; 13 ms |

## Relevance order

Dart only (C# API: catalog order, Kitvei HaKodesh uses no other); Otzaria: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| relevance-common | 826,951 | 8 ms (8 ms) | - | - | 34 ms | - | - | 7 ms / 1 ms / 0 ms; 294 ms; 29 ms |
| relevance-medium | 121,449 | 7 ms (7 ms) | - | - | 33 ms | - | - | 6 ms / 1 ms / 0 ms; 51 ms; 19 ms |
| relevance-rare | 284 | 10 ms (10 ms) | - | - | 39 ms | - | - | 9 ms / 1 ms / 1 ms; 10 ms; 12 ms |

## Relevance order, two words

Dart only.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| relevance-words-common | 126,820 | 25 ms (27 ms) | - | - | 45 ms | - | - | 17 ms / 1 ms / 1 ms; 231 ms; 66 ms |
| relevance-words-medium | 20,661 | 24 ms (26 ms) | - | - | 57 ms | - | - | 12 ms / 1 ms / 1 ms; 68 ms; 34 ms |
| relevance-words-rare | 153 | 41 ms (48 ms) | - | - | 68 ms | - | - | 44 ms / 2 ms / 1 ms; 46 ms; 28 ms |

## Generation order

Dart only. Generations: the harness gives each book its catalog-order block of 1,000 books (speed depends on the sort, not on the values).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| generation-common | 826,951 | 13 ms (15 ms) | - | - | 41 ms | - | - | 11 ms / 1 ms / 0 ms; 341 ms; 30 ms |
| generation-medium | 121,449 | 13 ms (15 ms) | - | - | 42 ms | - | - | 11 ms / 1 ms / 0 ms; 86 ms; 18 ms |
| generation-rare | 284 | 32 ms (32 ms) | - | - | 49 ms | - | - | 17 ms / 1 ms / 1 ms; 41 ms; 14 ms |

## Over budget (warm first page > 100 ms) or failed

| query | host | warm | cold | engine warm: engine-first / text / locate |
|---|---|---|---|---|
| fuzzy2-common | dart | 107 ms | 125 ms | 99 ms / 1 ms / 0 ms |
| fuzzy2-common | cs | 117 ms | 208 ms | 99 ms / 1 ms / 0 ms |
| regex-line-words | dart | 482 ms | 399 ms | 31 ms / 1 ms / 0 ms |
| regex-line-end | dart | 206 ms | 278 ms | 141 ms / 1 ms / 0 ms |

## Cold (the process's first search)

- Dart: median 28 ms, max 399 ms (regex-line-words).
- C#: median 83 ms, max 208 ms (fuzzy2-common).
- Otzaria: median 37 ms, max 137 ms (typo-partial-common).

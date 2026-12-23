# First-page search speed per search type

Index ours-marks; page 50; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.12-d25c02bd.x86_64), arch: x86_64;CPU: AMD EPYC 7763 64-Core Processor                , cores 4, RAM 16 GB;; commit f190edc063, run 51204168842.

First page = 50 rows with snippets in the caller's hands (the harness header, dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the warm runs in one process (in brackets the slowest warm run); cold = the process's first search. Budget (CONTRIBUTING.md): 100 ms warm through each host; **bold** = over budget. Units: ms below one second, minutes otherwise.

## Single word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| single-common | 826,951 | 6 ms (8 ms) | 8 ms (10 ms) | 15 ms | 9 ms | 94 ms | 36 ms | 5 ms / 1 ms / 0 ms; 306 ms; 30 ms |
| single-medium | 121,449 | 7 ms (8 ms) | 7 ms (8 ms) | 3 ms | 9 ms | 86 ms | 19 ms | 5 ms / 1 ms / 0 ms; 45 ms; 18 ms |
| single-rare | 284 | 9 ms (9 ms) | 11 ms (17 ms) | 8 ms | 23 ms | 83 ms | 36 ms | 5 ms / 2 ms / 1 ms; 8 ms; 15 ms |

## Several words, same line

Dart: advanced, any order within 30 words; C#: FtsLib words (same line); Otzaria: scope SameParagraph.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| and-common | 126,820 | 17 ms (17 ms) | 14 ms (15 ms) | 13 ms | 23 ms | 89 ms | 38 ms | 12 ms / 1 ms / 1 ms; 171 ms; 66 ms |
| and-medium | 20,661 | 11 ms (12 ms) | 8 ms (8 ms) | 5 ms | 18 ms | 79 ms | 28 ms | 9 ms / 1 ms / 0 ms; 33 ms; 36 ms |
| and-rare | 153 | 14 ms (15 ms) | 11 ms (15 ms) | 11 ms | 22 ms | 80 ms | 36 ms | 7 ms / 2 ms / 1 ms; 11 ms; 27 ms |

## Exact phrase (may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| phrase-common | 67,751 | 29 ms (29 ms) | 30 ms (31 ms) | 31 ms | 36 ms | 96 ms | 60 ms | 26 ms / 1 ms / 1 ms; 337 ms; 302 ms |
| phrase-medium | 5,083 | 25 ms (25 ms) | 25 ms (26 ms) | 16 ms | 33 ms | 96 ms | 43 ms | 19 ms / 1 ms / 1 ms; 53 ms; 49 ms |
| phrase-rare | 65 | 19 ms (20 ms) | 20 ms (27 ms) | 16 ms | 33 ms | 82 ms | 43 ms | 14 ms / 3 ms / 1 ms; 18 ms; 15 ms |

## Word distance 3, in order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | 80,651 | 31 ms (32 ms) | 19 ms (21 ms) | 89 ms | 33 ms | 94 ms | 127 ms | 24 ms / 1 ms / 1 ms; 337 ms; 291 ms |
| dist-ordered-medium | 10,874 | 19 ms (19 ms) | 16 ms (16 ms) | 26 ms | 20 ms | 93 ms | 55 ms | 16 ms / 1 ms / 0 ms; 54 ms; 49 ms |
| dist-ordered-rare | 66 | 19 ms (19 ms) | 18 ms (23 ms) | 17 ms | 21 ms | 85 ms | 46 ms | 15 ms / 2 ms / 1 ms; 18 ms; 15 ms |

## Word distance 3, any order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| dist-any-common | 95,498 | 28 ms (29 ms) | 20 ms (20 ms) | 35 ms | 31 ms | 87 ms | 62 ms | 23 ms / 1 ms / 1 ms; 435 ms; 382 ms |
| dist-any-medium | 13,229 | 21 ms (21 ms) | 16 ms (17 ms) | 9 ms | 21 ms | 92 ms | 36 ms | 17 ms / 1 ms / 0 ms; 66 ms; 60 ms |
| dist-any-rare | 67 | 20 ms (20 ms) | 20 ms (25 ms) | 10 ms | 22 ms | 84 ms | 36 ms | 15 ms / 3 ms / 1 ms; 18 ms; 16 ms |

## Word + any letters after (wildcard word*)

Dart: the Otzaria option suffixes; C#: FtsLib `word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| prefix-common | 1,269,654 | 18 ms (20 ms) | 13 ms (16 ms) | 17 ms | 22 ms | 84 ms | 34 ms | 16 ms / 1 ms / 0 ms; 541 ms; 47 ms |
| prefix-medium | 121,908 | 8 ms (8 ms) | 7 ms (7 ms) | 5 ms | 9 ms | 79 ms | 21 ms | 6 ms / 1 ms / 0 ms; 46 ms; 19 ms |
| prefix-rare | 293 | 9 ms (9 ms) | 10 ms (14 ms) | 7 ms | 10 ms | 83 ms | 33 ms | 5 ms / 2 ms / 1 ms; 7 ms; 14 ms |

## Any letters + word (wildcard *word)

Dart: the Otzaria option prefixes; C#: FtsLib `*word`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| suffix-common | 1,708,988 | 29 ms (29 ms) | 27 ms (29 ms) | 36 ms | 33 ms | 105 ms | 91 ms | 26 ms / 1 ms / 0 ms; 780 ms; 71 ms |
| suffix-medium | 130,057 | 8 ms (9 ms) | 9 ms (10 ms) | 6 ms | 11 ms | 83 ms | 68 ms | 7 ms / 1 ms / 0 ms; 57 ms; 22 ms |
| suffix-rare | 439 | 9 ms (9 ms) | 9 ms (13 ms) | 9 ms | 13 ms | 75 ms | 78 ms | 5 ms / 2 ms / 1 ms; 8 ms; 15 ms |

## Part of a word (wildcard *word*)

Dart: the Otzaria option part of word; C#: FtsLib `*word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| infix-common | 2,207,335 | 51 ms (59 ms) | 52 ms (62 ms) | 56 ms | 53 ms | 143 ms | 111 ms | 46 ms / 1 ms / 0 ms; 0.02 min; 106 ms |
| infix-medium | 130,554 | 8 ms (8 ms) | 9 ms (9 ms) | 6 ms | 11 ms | 82 ms | 36 ms | 7 ms / 1 ms / 0 ms; 55 ms; 21 ms |
| infix-rare | 452 | 10 ms (10 ms) | 10 ms (14 ms) | 9 ms | 11 ms | 76 ms | 47 ms | 5 ms / 2 ms / 1 ms; 8 ms; 17 ms |

## Part of a word, expansion cap 50,000 (Otzaria's)

Dart: part of word with --max-expanded 50000 (Otzaria's cap); C#: none.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| infix-cap50k-common | 2,223,963 | 46 ms (49 ms) | - | 56 ms | 47 ms | - | 118 ms | 42 ms / 1 ms / 0 ms; 0.02 min; 110 ms |
| infix-cap50k-medium | 130,554 | 8 ms (9 ms) | - | 6 ms | 11 ms | - | 36 ms | 7 ms / 1 ms / 0 ms; 55 ms; 21 ms |
| infix-cap50k-rare | 452 | 11 ms (12 ms) | - | 9 ms | 12 ms | - | 46 ms | 5 ms / 2 ms / 1 ms; 8 ms; 14 ms |

## Typos and part of a word together

Dart: --typos --partial; C#: none; Otzaria: both options on the word.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| typo-partial-common | 2,204,294 | 71 ms (79 ms) | - | 68 ms | 75 ms | - | 147 ms | 64 ms / 1 ms / 0 ms; 0.02 min; 129 ms |
| typo-partial-medium | 158,631 | 27 ms (28 ms) | - | 17 ms | 31 ms | - | 110 ms | 26 ms / 1 ms / 0 ms; 90 ms; 54 ms |
| typo-partial-rare | 1,082 | 9 ms (10 ms) | - | 5 ms | 18 ms | - | 108 ms | 8 ms / 1 ms / 0 ms; 10 ms; 18 ms |

## Fuzzy, distance 1

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | 719,928 | 12 ms (13 ms) | 15 ms (27 ms) | 18 ms | 17 ms | 90 ms | 46 ms | 11 ms / 1 ms / 0 ms; 298 ms; 53 ms |
| fuzzy1-medium | 140,823 | 10 ms (10 ms) | 11 ms (11 ms) | 9 ms | 12 ms | 83 ms | 31 ms | 8 ms / 1 ms / 0 ms; 59 ms; 39 ms |
| fuzzy1-rare | 561 | 10 ms (12 ms) | 10 ms (10 ms) | 10 ms | 17 ms | 78 ms | 38 ms | 7 ms / 1 ms / 0 ms; 9 ms; 30 ms |

## Fuzzy, distance 2

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | 3,137,149 | 78 ms (79 ms) | 87 ms (92 ms) | 84 ms | 79 ms | 174 ms | 128 ms | 70 ms / 1 ms / 0 ms; 0.03 min; 360 ms |
| fuzzy2-medium | 811,626 | 41 ms (50 ms) | 45 ms (50 ms) | 80 ms | 44 ms | 121 ms | 115 ms | 38 ms / 1 ms / 0 ms; 394 ms; 219 ms |
| fuzzy2-rare | 163,637 | 27 ms (27 ms) | 31 ms (33 ms) | 64 ms | 32 ms | 105 ms | 94 ms | 25 ms / 1 ms / 0 ms; 92 ms; 156 ms |

## Vocalized query, nikud ignored

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| nikud-free-common | 826,951 | 7 ms (7 ms) | 7 ms (8 ms) | 10 ms | 9 ms | 78 ms | 33 ms | 5 ms / 1 ms / 0 ms; 284 ms; 31 ms |
| nikud-free-medium | 121,449 | 6 ms (7 ms) | 7 ms (8 ms) | 3 ms | 8 ms | 80 ms | 20 ms | 5 ms / 1 ms / 0 ms; 45 ms; 18 ms |
| nikud-free-rare | 284 | 9 ms (11 ms) | 9 ms (13 ms) | 7 ms | 10 ms | 79 ms | 31 ms | 5 ms / 2 ms / 1 ms; 7 ms; 14 ms |

## Vocalized query, nikud required

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| nikud-req-common | 826,951 | 7 ms (7 ms) | 6 ms (7 ms) | 3 ms | 9 ms | 71 ms | 21 ms | 6 ms / 1 ms / 0 ms; 293 ms; 30 ms |
| nikud-req-medium | 121,449 | 6 ms (7 ms) | 6 ms (7 ms) | 2 ms | 8 ms | 71 ms | 18 ms | 5 ms / 1 ms / 0 ms; 45 ms; 19 ms |
| nikud-req-rare | 284 | 8 ms (8 ms) | 6 ms (7 ms) | 5 ms | 10 ms | 72 ms | 31 ms | 5 ms / 2 ms / 1 ms; 7 ms; 14 ms |

## Grammatical prefixes + suffixes

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| grammar-common | 648,523 | 38 ms (38 ms) | 44 ms (45 ms) | 14 ms | 40 ms | 119 ms | 36 ms | 35 ms / 1 ms / 0 ms; 319 ms; 151 ms |
| grammar-medium | 130,492 | 36 ms (36 ms) | 40 ms (40 ms) | 5 ms | 38 ms | 115 ms | 27 ms | 34 ms / 1 ms / 0 ms; 83 ms; 141 ms |
| grammar-rare | 446 | 32 ms (33 ms) | 36 ms (39 ms) | 8 ms | 35 ms | 105 ms | 37 ms | 28 ms / 2 ms / 1 ms; 31 ms; 116 ms |

## Full / defective spelling

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| ktiv-common | 258,382 | 9 ms (10 ms) | 9 ms (9 ms) | 8 ms | 14 ms | 82 ms | 33 ms | 5 ms / 1 ms / 1 ms; 86 ms; 22 ms |
| ktiv-medium | 121,485 | 7 ms (7 ms) | 7 ms (7 ms) | 4 ms | 9 ms | 75 ms | 20 ms | 5 ms / 1 ms / 0 ms; 44 ms; 20 ms |
| ktiv-rare | 293 | 9 ms (9 ms) | 9 ms (15 ms) | 7 ms | 11 ms | 73 ms | 33 ms | 5 ms / 2 ms / 1 ms; 8 ms; 14 ms |

## Negative word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| negative-common | 671,558 | 7 ms (8 ms) | 8 ms (10 ms) | 16 ms | 9 ms | 73 ms | 34 ms | 6 ms / 1 ms / 0 ms; 236 ms; 34 ms |
| negative-medium | 96,717 | 7 ms (7 ms) | 8 ms (8 ms) | 5 ms | 9 ms | 79 ms | 32 ms | 6 ms / 1 ms / 0 ms; 39 ms; 22 ms |
| negative-rare | 122 | 9 ms (11 ms) | 9 ms (10 ms) | 7 ms | 14 ms | 80 ms | 34 ms | 6 ms / 2 ms / 1 ms; 8 ms; 17 ms |

## User regex (word kind)

Dart only: the C# API has no user regex (Kitvei HaKodesh does not use it); Otzaria 5babbce: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| regex-common | 1,104,497 | 8 ms (8 ms) | - | - | 10 ms | - | - | 6 ms / 1 ms / 0 ms; 441 ms; 37 ms |
| regex-medium | 121,516 | 6 ms (6 ms) | - | - | 8 ms | - | - | 5 ms / 1 ms / 0 ms; 45 ms; 19 ms |
| regex-rare | 394 | 7 ms (7 ms) | - | - | 9 ms | - | - | 5 ms / 1 ms / 0 ms; 6 ms; 15 ms |

## User regex (line kind: across spaces, ^ / $)

Dart only: the C# API carries line_regex but Kitvei HaKodesh does not use it; Otzaria: not run. The hits are candidates the texts decide (the Dart Library pulls until the page is filled); the engine timing log's `candidates` / `matches` give how many lines the index named beside how many match. regex-line-scan has no selective fixed word: every line is a candidate (the worst case); the others: alternation, a bounded gap, one word between, a partial word, `$`, a letter class.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| regex-line-common | 21,001 | 23 ms (25 ms) | - | - | 101 ms | - | - | 13 ms / 1 ms / 0 ms; 73 ms; 74 ms |
| regex-line-medium | 7,660 | 18 ms (18 ms) | - | - | 75 ms | - | - | 15 ms / 1 ms / 0 ms; 24 ms; 24 ms |
| regex-line-rare | 46 | 6 ms (6 ms) | - | - | 65 ms | - | - | 4 ms / 1 ms / 1 ms; 6 ms; 4 ms |
| regex-line-scan | 2,153,949 | 63 ms (71 ms) | - | - | 67 ms | - | - | 5 ms / 1 ms / 0 ms; 128 ms; 171 ms |
| regex-line-alt | 21,589 | 42 ms (46 ms) | - | - | 101 ms | - | - | 32 ms / 1 ms / 0 ms; 101 ms; 101 ms |
| regex-line-gap | 3,995 | 60 ms (65 ms) | - | - | 126 ms | - | - | 47 ms / 2 ms / 2 ms; 115 ms; 115 ms |
| regex-line-words | 298,474 | **499 ms** (499 ms) | - | - | 442 ms | - | - | 30 ms / 1 ms / 0 ms; 364 ms; 371 ms |
| regex-line-partial | 2,150 | 30 ms (31 ms) | - | - | 96 ms | - | - | 22 ms / 1 ms / 0 ms; 35 ms; 35 ms |
| regex-line-end | 1,324 | **203 ms** (206 ms) | - | - | 266 ms | - | - | 140 ms / 1 ms / 0 ms; 193 ms; 192 ms |
| regex-line-class | 5,214 | 51 ms (52 ms) | - | - | 112 ms | - | - | 42 ms / 1 ms / 0 ms; 112 ms; 112 ms |

## Cross-line (adjacent words, may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| cross-line-common | 67,751 | 30 ms (32 ms) | 20 ms (22 ms) | 33 ms | 33 ms | 89 ms | 70 ms | 25 ms / 1 ms / 1 ms; 338 ms; 301 ms |
| cross-line-medium | 5,083 | 25 ms (25 ms) | 18 ms (18 ms) | 16 ms | 25 ms | 94 ms | 44 ms | 20 ms / 1 ms / 1 ms; 52 ms; 50 ms |
| cross-line-rare | 65 | 19 ms (19 ms) | 18 ms (25 ms) | 16 ms | 20 ms | 82 ms | 46 ms | 15 ms / 3 ms / 1 ms; 18 ms; 15 ms |

## Same section

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| same-section-common | 482,400 | 51 ms (52 ms) | 57 ms (63 ms) | 60 ms | 55 ms | 124 ms | 83 ms | 50 ms / 1 ms / 0 ms; 282 ms; 80 ms |
| same-section-medium | 79,387 | 22 ms (25 ms) | 26 ms (26 ms) | 22 ms | 30 ms | 103 ms | 42 ms | 23 ms / 1 ms / 0 ms; 62 ms; 38 ms |
| same-section-rare | 273 | 16 ms (17 ms) | 19 ms (22 ms) | 13 ms | 18 ms | 82 ms | 38 ms | 13 ms / 2 ms / 1 ms; 15 ms; 25 ms |

## Book filter: the 50 books with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| books50-common | 143,004 | 7 ms (8 ms) | 9 ms (9 ms) | 10 ms | 37 ms | 111 ms | 33 ms | 5 ms / 1 ms / 0 ms; 62 ms; 32 ms |
| books50-medium | 30,994 | 7 ms (8 ms) | 7 ms (8 ms) | 6 ms | 39 ms | 103 ms | 31 ms | 5 ms / 1 ms / 0 ms; 16 ms; 18 ms |
| books50-rare | 42 | 6 ms (6 ms) | 8 ms (8 ms) | 7 ms | 45 ms | 103 ms | 33 ms | 4 ms / 1 ms / 1 ms; 6 ms; 15 ms |

## Book filter: the book with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| books1-common | 3,428 | 8 ms (8 ms) | 8 ms (8 ms) | 4 ms | 38 ms | 96 ms | 32 ms | 5 ms / 1 ms / 1 ms; 8 ms; 29 ms |
| books1-medium | 3,565 | 6 ms (6 ms) | 7 ms (7 ms) | - | 38 ms | 101 ms | - | 5 ms / 1 ms / 1 ms; 7 ms; 16 ms |
| books1-rare | 0 | 3 ms (4 ms) | 5 ms (5 ms) | - | 32 ms | 54 ms | - | 5 ms / 0 ms / 0 ms; 5 ms; 14 ms |

## Relevance order

Dart only (C# API: catalog order, Kitvei HaKodesh uses no other); Otzaria: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| relevance-common | 826,951 | 8 ms (8 ms) | - | - | 37 ms | - | - | 6 ms / 1 ms / 0 ms; 300 ms; 29 ms |
| relevance-medium | 121,449 | 7 ms (7 ms) | - | - | 37 ms | - | - | 6 ms / 1 ms / 0 ms; 50 ms; 18 ms |
| relevance-rare | 284 | 11 ms (11 ms) | - | - | 42 ms | - | - | 9 ms / 1 ms / 1 ms; 11 ms; 14 ms |

## Relevance order, two words

Dart only.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| relevance-words-common | 126,820 | 25 ms (26 ms) | - | - | 49 ms | - | - | 17 ms / 1 ms / 0 ms; 235 ms; 66 ms |
| relevance-words-medium | 20,661 | 24 ms (26 ms) | - | - | 57 ms | - | - | 11 ms / 1 ms / 1 ms; 68 ms; 36 ms |
| relevance-words-rare | 153 | 40 ms (43 ms) | - | - | 72 ms | - | - | 42 ms / 2 ms / 1 ms; 44 ms; 26 ms |

## Generation order

Dart only. Generations: the harness gives each book its catalog-order block of 1,000 books (speed depends on the sort, not on the values).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |
|---|---|---|---|---|---|---|---|---|
| generation-common | 826,951 | 14 ms (15 ms) | - | - | 44 ms | - | - | 11 ms / 1 ms / 0 ms; 344 ms; 30 ms |
| generation-medium | 121,449 | 14 ms (17 ms) | - | - | 49 ms | - | - | 10 ms / 1 ms / 0 ms; 87 ms; 19 ms |
| generation-rare | 284 | 32 ms (34 ms) | - | - | 54 ms | - | - | 17 ms / 2 ms / 1 ms; 42 ms; 15 ms |

## Over budget (warm first page > 100 ms) or failed

| query | host | warm | cold | engine warm: engine-first / text / locate |
|---|---|---|---|---|
| regex-line-words | dart | 499 ms | 442 ms | 30 ms / 1 ms / 0 ms |
| regex-line-end | dart | 203 ms | 266 ms | 140 ms / 1 ms / 0 ms |

## Cold (the process's first search)

- Dart: median 31 ms, max 442 ms (regex-line-words).
- C#: median 84 ms, max 174 ms (fuzzy2-common).
- Otzaria: median 36 ms, max 147 ms (typo-partial-common).

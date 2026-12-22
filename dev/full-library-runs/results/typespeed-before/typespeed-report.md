# First-page search speed per search type

Index ours-marks; page 50; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.12-d25c02bd.x86_64), arch: x86_64;CPU: AMD EPYC 9V74 80-Core Processor                , cores 4, RAM 16 GB;; commit 6dde7f479d, run 50930059681.

First page = 50 rows with snippets in the caller's hands (the harness header, dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the warm runs in one process (in brackets the slowest warm run); cold = the process's first search. Budget (CONTRIBUTING.md): 100 ms warm through each host; **bold** = over budget. Units: ms below one second, minutes otherwise.

## Single word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| single-common | 826,951 | 7 ms (10 ms) | 7 ms (8 ms) | 8 ms | 108 ms | 76 ms | 22 ms | 7 ms / 1 ms / 0 ms; 243 ms |
| single-medium | 121,449 | 5 ms (6 ms) | 5 ms (6 ms) | 3 ms | 99 ms | 59 ms | 16 ms | 4 ms / 1 ms / 0 ms; 37 ms |
| single-rare | 284 | 7 ms (8 ms) | 8 ms (10 ms) | 5 ms | 108 ms | 60 ms | 26 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Several words, same line

Dart: advanced, any order within 30 words; C#: FtsLib words (same line); Otzaria: scope SameParagraph.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| and-common | 126,820 | 13 ms (13 ms) | 16 ms (18 ms) | 10 ms | 244 ms | 63 ms | 30 ms | 11 ms / 1 ms / 1 ms; 133 ms |
| and-medium | 20,661 | 9 ms (11 ms) | 7 ms (7 ms) | 4 ms | 105 ms | 57 ms | 24 ms | 8 ms / 1 ms / 0 ms; 27 ms |
| and-rare | 153 | 10 ms (10 ms) | 8 ms (11 ms) | 7 ms | 135 ms | 58 ms | 30 ms | 6 ms / 2 ms / 1 ms; 9 ms |

## Exact phrase (may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| phrase-common | 67,751 | 25 ms (25 ms) | 25 ms (26 ms) | 29 ms | 128 ms | 74 ms | 53 ms | 22 ms / 1 ms / 0 ms; 289 ms |
| phrase-medium | 5,083 | 18 ms (20 ms) | 21 ms (21 ms) | 13 ms | 309 ms | 73 ms | 35 ms | 16 ms / 1 ms / 1 ms; 43 ms |
| phrase-rare | 65 | 15 ms (16 ms) | 17 ms (21 ms) | 12 ms | 109 ms | 64 ms | 35 ms | 13 ms / 2 ms / 1 ms; 15 ms |

## Word distance 3, in order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | 80,651 | 24 ms (25 ms) | 18 ms (18 ms) | 71 ms | 122 ms | 68 ms | 93 ms | 22 ms / 1 ms / 0 ms; 294 ms |
| dist-ordered-medium | 10,874 | 15 ms (16 ms) | 13 ms (14 ms) | 20 ms | 109 ms | 67 ms | 43 ms | 14 ms / 1 ms / 0 ms; 46 ms |
| dist-ordered-rare | 66 | 16 ms (16 ms) | 14 ms (19 ms) | 16 ms | 110 ms | 63 ms | 39 ms | 13 ms / 2 ms / 1 ms; 16 ms |

## Word distance 3, any order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-any-common | 95,498 | 22 ms (24 ms) | 18 ms (21 ms) | 29 ms | 131 ms | 70 ms | 50 ms | 20 ms / 1 ms / 0 ms; 367 ms |
| dist-any-medium | 13,229 | 16 ms (17 ms) | 13 ms (13 ms) | 8 ms | 111 ms | 72 ms | 28 ms | 15 ms / 1 ms / 0 ms; 53 ms |
| dist-any-rare | 67 | 16 ms (17 ms) | 15 ms (19 ms) | 8 ms | 112 ms | 64 ms | 30 ms | 13 ms / 2 ms / 1 ms; 16 ms |

## Word + any letters after (wildcard word*)

Dart: the Otzaria option suffixes; C#: FtsLib `word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| prefix-common | 1,269,664 | 28 ms (32 ms) | 13 ms (14 ms) | 12 ms | 131 ms | 66 ms | 27 ms | 28 ms / 1 ms / 0 ms; 447 ms |
| prefix-medium | 121,908 | 5 ms (7 ms) | 6 ms (6 ms) | 3 ms | 101 ms | 57 ms | 17 ms | 5 ms / 1 ms / 0 ms; 39 ms |
| prefix-rare | 293 | 7 ms (8 ms) | 7 ms (10 ms) | 5 ms | 100 ms | 59 ms | 27 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Any letters + word (wildcard *word)

Dart: the Otzaria option prefixes; C#: FtsLib `*word`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| suffix-common | 1,710,553 | 44 ms (48 ms) | 28 ms (33 ms) | 23 ms | 141 ms | 91 ms | 74 ms | 44 ms / 1 ms / 0 ms; 649 ms |
| suffix-medium | 130,057 | 8 ms (8 ms) | 7 ms (8 ms) | 4 ms | 108 ms | 63 ms | 55 ms | 7 ms / 1 ms / 0 ms; 48 ms |
| suffix-rare | 439 | 7 ms (8 ms) | 7 ms (10 ms) | 6 ms | 104 ms | 56 ms | 58 ms | 4 ms / 1 ms / 1 ms; 7 ms |

## Part of a word (wildcard *word*)

Dart: the Otzaria option part of word; C#: FtsLib `*word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| infix-common | 2,207,335 | 66 ms (67 ms) | 69 ms (71 ms) | 41 ms | 181 ms | 133 ms | 94 ms | 64 ms / 1 ms / 0 ms; 988 ms |
| infix-medium | 130,554 | 6 ms (8 ms) | 7 ms (8 ms) | 4 ms | 104 ms | 61 ms | 30 ms | 7 ms / 1 ms / 0 ms; 49 ms |
| infix-rare | 452 | 7 ms (9 ms) | 7 ms (10 ms) | 6 ms | 99 ms | 56 ms | 38 ms | 4 ms / 1 ms / 1 ms; 7 ms |

## Fuzzy, distance 1

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | 719,928 | 16 ms (19 ms) | 19 ms (20 ms) | 13 ms | 111 ms | 75 ms | 33 ms | 17 ms / 1 ms / 0 ms; 255 ms |
| fuzzy1-medium | 140,823 | 12 ms (15 ms) | 15 ms (16 ms) | 8 ms | 114 ms | 68 ms | 25 ms | 13 ms / 1 ms / 0 ms; 55 ms |
| fuzzy1-rare | 561 | 11 ms (13 ms) | 12 ms (14 ms) | 8 ms | 112 ms | 65 ms | 35 ms | 9 ms / 1 ms / 0 ms; 10 ms |

## Fuzzy, distance 2

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | 3,137,149 | **323 ms** (345 ms) | **360 ms** (370 ms) | 70 ms | 456 ms | 422 ms | 104 ms | 319 ms / 1 ms / 0 ms; 0.03 min |
| fuzzy2-medium | 811,626 | 97 ms (105 ms) | **112 ms** (114 ms) | 65 ms | 196 ms | 170 ms | 92 ms | 92 ms / 1 ms / 0 ms; 379 ms |
| fuzzy2-rare | 163,637 | 70 ms (73 ms) | 87 ms (88 ms) | 56 ms | 165 ms | 142 ms | 84 ms | 71 ms / 1 ms / 0 ms; 129 ms |

## Vocalized query, nikud ignored

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-free-common | 826,951 | 7 ms (9 ms) | 8 ms (9 ms) | 8 ms | 106 ms | 58 ms | 22 ms | 6 ms / 1 ms / 0 ms; 242 ms |
| nikud-free-medium | 121,449 | 5 ms (6 ms) | 6 ms (6 ms) | 2 ms | 102 ms | 58 ms | 16 ms | 4 ms / 1 ms / 0 ms; 37 ms |
| nikud-free-rare | 284 | 7 ms (8 ms) | 7 ms (10 ms) | 5 ms | 101 ms | 64 ms | 26 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Vocalized query, nikud required

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-req-common | 826,951 | 7 ms (9 ms) | 5 ms (6 ms) | 2 ms | 108 ms | 53 ms | 17 ms | 7 ms / 1 ms / 0 ms; 245 ms |
| nikud-req-medium | 121,449 | 5 ms (7 ms) | 5 ms (6 ms) | 2 ms | 101 ms | 54 ms | 16 ms | 4 ms / 1 ms / 0 ms; 39 ms |
| nikud-req-rare | 284 | 8 ms (8 ms) | 5 ms (6 ms) | 4 ms | 100 ms | 52 ms | 26 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Grammatical prefixes + suffixes

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| grammar-common | 648,523 | 30 ms (36 ms) | 37 ms (37 ms) | 10 ms | 131 ms | 95 ms | 31 ms | 31 ms / 1 ms / 0 ms; 253 ms |
| grammar-medium | 130,492 | 28 ms (30 ms) | 32 ms (33 ms) | 4 ms | 129 ms | 92 ms | 22 ms | 28 ms / 1 ms / 0 ms; 68 ms |
| grammar-rare | 446 | 25 ms (26 ms) | 30 ms (31 ms) | 6 ms | 115 ms | 77 ms | 33 ms | 22 ms / 1 ms / 1 ms; 24 ms |

## Full / defective spelling

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| ktiv-common | 258,382 | 7 ms (8 ms) | 8 ms (11 ms) | 5 ms | 109 ms | 65 ms | 26 ms | 5 ms / 1 ms / 1 ms; 74 ms |
| ktiv-medium | 121,485 | 5 ms (7 ms) | 6 ms (6 ms) | 3 ms | 111 ms | 59 ms | 17 ms | 5 ms / 1 ms / 0 ms; 38 ms |
| ktiv-rare | 293 | 8 ms (9 ms) | 8 ms (11 ms) | 5 ms | 101 ms | 55 ms | 27 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Negative word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| negative-common | 671,558 | 8 ms (10 ms) | 9 ms (10 ms) | 14 ms | 103 ms | 67 ms | 24 ms | 8 ms / 1 ms / 0 ms; 201 ms |
| negative-medium | 96,717 | 6 ms (7 ms) | 7 ms (7 ms) | 4 ms | 102 ms | 62 ms | 24 ms | 6 ms / 1 ms / 0 ms; 32 ms |
| negative-rare | 122 | 7 ms (8 ms) | 7 ms (7 ms) | 5 ms | 101 ms | 57 ms | 31 ms | 4 ms / 2 ms / 0 ms; 6 ms |

## User regex (word kind)

Dart only: the C# API has no user regex (Kitvei HaKodesh does not use it); Otzaria 5babbce: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| regex-common | 1,104,497 | 8 ms (11 ms) | - | - | 112 ms | - | - | 9 ms / 1 ms / 0 ms; 368 ms |
| regex-medium | 121,516 | 6 ms (6 ms) | - | - | 100 ms | - | - | 5 ms / 1 ms / 0 ms; 38 ms |
| regex-rare | 394 | 6 ms (7 ms) | - | - | 98 ms | - | - | 4 ms / 1 ms / 0 ms; 5 ms |

## Cross-line (adjacent words, may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| cross-line-common | 67,751 | 25 ms (26 ms) | 18 ms (18 ms) | 30 ms | 120 ms | 67 ms | 55 ms | 23 ms / 1 ms / 0 ms; 297 ms |
| cross-line-medium | 5,083 | 19 ms (19 ms) | 14 ms (14 ms) | 15 ms | 115 ms | 73 ms | 38 ms | 17 ms / 1 ms / 1 ms; 44 ms |
| cross-line-rare | 65 | 16 ms (17 ms) | 16 ms (19 ms) | 16 ms | 109 ms | 67 ms | 39 ms | 13 ms / 2 ms / 1 ms; 15 ms |

## Same section

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| same-section-common | 482,400 | **101 ms** (106 ms) | **104 ms** (114 ms) | **110 ms** | 194 ms | 175 ms | 138 ms | 99 ms / 1 ms / 0 ms; 308 ms |
| same-section-medium | 79,387 | 27 ms (29 ms) | 30 ms (33 ms) | 32 ms | 132 ms | 84 ms | 47 ms | 27 ms / 1 ms / 0 ms; 57 ms |
| same-section-rare | 273 | 10 ms (11 ms) | 11 ms (13 ms) | 10 ms | 104 ms | 59 ms | 31 ms | 7 ms / 1 ms / 1 ms; 9 ms |

## Book filter: the 50 books with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books50-common | 143,004 | 8 ms (9 ms) | 9 ms (9 ms) | 8 ms | 119 ms | 86 ms | 28 ms | 7 ms / 1 ms / 0 ms; 52 ms |
| books50-medium | 30,994 | 5 ms (7 ms) | 6 ms (6 ms) | 5 ms | 123 ms | 79 ms | 24 ms | 4 ms / 1 ms / 0 ms; 13 ms |
| books50-rare | 42 | 5 ms (6 ms) | 6 ms (6 ms) | 6 ms | 136 ms | 77 ms | 27 ms | 4 ms / 1 ms / 0 ms; 5 ms |

## Book filter: the book with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books1-common | 3,428 | 7 ms (8 ms) | 8 ms (11 ms) | 3 ms | 127 ms | 77 ms | 23 ms | 6 ms / 1 ms / 0 ms; 8 ms |
| books1-medium | 3,565 | 5 ms (6 ms) | 6 ms (6 ms) | - | 141 ms | 78 ms | - | 4 ms / 1 ms / 0 ms; 5 ms |
| books1-rare | 0 | 4 ms (4 ms) | 4 ms (4 ms) | - | 38 ms | 40 ms | - | 3 ms / 0 ms / 0 ms; 3 ms |

## Relevance order

Dart only (C# API: catalog order, Kitvei HaKodesh uses no other); Otzaria: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-common | 826,951 | **246 ms** (266 ms) | - | - | 350 ms | - | - | 245 ms / 1 ms / 0 ms; 473 ms |
| relevance-medium | 121,449 | 33 ms (34 ms) | - | - | 130 ms | - | - | 32 ms / 1 ms / 0 ms; 62 ms |
| relevance-rare | 284 | 6 ms (8 ms) | - | - | 102 ms | - | - | 4 ms / 1 ms / 0 ms; 5 ms |

## Relevance order, two words

Dart only.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-words-common | 126,820 | **310 ms** (318 ms) | - | - | 395 ms | - | - | 298 ms / 1 ms / 0 ms; 379 ms |
| relevance-words-medium | 20,661 | 53 ms (55 ms) | - | - | 342 ms | - | - | 50 ms / 1 ms / 0 ms; 61 ms |
| relevance-words-rare | 153 | 10 ms (11 ms) | - | - | 103 ms | - | - | 7 ms / 1 ms / 1 ms; 9 ms |

## Generation order

Dart only. Generations: the harness gives each book its catalog-order block of 1,000 books (speed depends on the sort, not on the values).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| generation-common | 826,951 | **351 ms** (370 ms) | - | - | 440 ms | - | - | 346 ms / 1 ms / 0 ms; 581 ms |
| generation-medium | 121,449 | 55 ms (56 ms) | - | - | 153 ms | - | - | 52 ms / 1 ms / 0 ms; 83 ms |
| generation-rare | 284 | 8 ms (10 ms) | - | - | 104 ms | - | - | 4 ms / 1 ms / 0 ms; 6 ms |

## Over budget (warm first page > 100 ms) or failed

| query | host | warm | cold | engine warm: engine-first / text / locate |
|---|---|---|---|---|
| fuzzy2-common | dart | 323 ms | 456 ms | 319 ms / 1 ms / 0 ms |
| fuzzy2-common | cs | 360 ms | 422 ms | 319 ms / 1 ms / 0 ms |
| fuzzy2-medium | cs | 112 ms | 170 ms | 92 ms / 1 ms / 0 ms |
| same-section-common | dart | 101 ms | 194 ms | 99 ms / 1 ms / 0 ms |
| same-section-common | cs | 104 ms | 175 ms | 99 ms / 1 ms / 0 ms |
| relevance-common | dart | 246 ms | 350 ms | 245 ms / 1 ms / 0 ms |
| relevance-words-common | dart | 310 ms | 395 ms | 298 ms / 1 ms / 0 ms |
| generation-common | dart | 351 ms | 440 ms | 346 ms / 1 ms / 0 ms |

## Cold (the process's first search)

- Dart: median 111 ms, max 456 ms (fuzzy2-common).
- C#: median 66 ms, max 422 ms (fuzzy2-common).
- Otzaria: median 30 ms, max 138 ms (same-section-common).

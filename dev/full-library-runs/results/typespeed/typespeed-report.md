# First-page search speed per search type

Index ours-marks; page 50; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.12-d25c02bd.x86_64), arch: x86_64;CPU: AMD EPYC 7763 64-Core Processor                , cores 4, RAM 16 GB;; commit cc62a0fc65, run 51019830170.

First page = 50 rows with snippets in the caller's hands (the harness header, dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the warm runs in one process (in brackets the slowest warm run); cold = the process's first search. Budget (CONTRIBUTING.md): 100 ms warm through each host; **bold** = over budget. Units: ms below one second, minutes otherwise.

## Single word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| single-common | 826,951 | 7 ms (8 ms) | 7 ms (8 ms) | 9 ms | 13 ms | 81 ms | 26 ms | 6 ms / 1 ms / 0 ms; 289 ms |
| single-medium | 121,449 | 7 ms (8 ms) | 6 ms (6 ms) | 3 ms | 9 ms | 80 ms | 19 ms | 6 ms / 1 ms / 0 ms; 46 ms |
| single-rare | 284 | 8 ms (9 ms) | 11 ms (13 ms) | 6 ms | 19 ms | 78 ms | 32 ms | 5 ms / 2 ms / 1 ms; 7 ms |

## Several words, same line

Dart: advanced, any order within 30 words; C#: FtsLib words (same line); Otzaria: scope SameParagraph.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| and-common | 126,820 | 16 ms (16 ms) | 15 ms (20 ms) | 12 ms | 21 ms | 82 ms | 36 ms | 13 ms / 1 ms / 1 ms; 167 ms |
| and-medium | 20,661 | 11 ms (12 ms) | 7 ms (8 ms) | 5 ms | 17 ms | 73 ms | 29 ms | 9 ms / 1 ms / 0 ms; 33 ms |
| and-rare | 153 | 12 ms (16 ms) | 9 ms (13 ms) | 9 ms | 20 ms | 75 ms | 35 ms | 8 ms / 2 ms / 1 ms; 11 ms |

## Exact phrase (may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| phrase-common | 67,751 | 29 ms (30 ms) | 30 ms (35 ms) | 38 ms | 35 ms | 97 ms | 66 ms | 27 ms / 1 ms / 1 ms; 328 ms |
| phrase-medium | 5,083 | 24 ms (24 ms) | 25 ms (25 ms) | 16 ms | 32 ms | 93 ms | 43 ms | 20 ms / 1 ms / 1 ms; 52 ms |
| phrase-rare | 65 | 18 ms (20 ms) | 20 ms (25 ms) | 16 ms | 27 ms | 81 ms | 41 ms | 16 ms / 2 ms / 1 ms; 19 ms |

## Word distance 3, in order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | 80,651 | 29 ms (30 ms) | 19 ms (20 ms) | 88 ms | 33 ms | 89 ms | 115 ms | 26 ms / 1 ms / 1 ms; 335 ms |
| dist-ordered-medium | 10,874 | 19 ms (20 ms) | 14 ms (15 ms) | 24 ms | 21 ms | 87 ms | 52 ms | 17 ms / 1 ms / 0 ms; 54 ms |
| dist-ordered-rare | 66 | 18 ms (19 ms) | 17 ms (22 ms) | 20 ms | 21 ms | 79 ms | 47 ms | 16 ms / 2 ms / 1 ms; 19 ms |

## Word distance 3, any order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-any-common | 95,498 | 27 ms (28 ms) | 18 ms (19 ms) | 37 ms | 28 ms | 89 ms | 63 ms | 25 ms / 1 ms / 1 ms; 417 ms |
| dist-any-medium | 13,229 | 20 ms (21 ms) | 15 ms (16 ms) | 10 ms | 21 ms | 92 ms | 34 ms | 17 ms / 1 ms / 0 ms; 65 ms |
| dist-any-rare | 67 | 20 ms (20 ms) | 18 ms (23 ms) | 10 ms | 22 ms | 84 ms | 37 ms | 16 ms / 2 ms / 1 ms; 19 ms |

## Word + any letters after (wildcard word*)

Dart: the Otzaria option suffixes; C#: FtsLib `word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| prefix-common | 1,269,664 | 34 ms (34 ms) | 14 ms (15 ms) | 15 ms | 36 ms | 81 ms | 34 ms | 32 ms / 1 ms / 0 ms; 532 ms |
| prefix-medium | 121,908 | 7 ms (7 ms) | 7 ms (7 ms) | 3 ms | 9 ms | 75 ms | 19 ms | 6 ms / 1 ms / 0 ms; 46 ms |
| prefix-rare | 293 | 11 ms (12 ms) | 9 ms (13 ms) | 6 ms | 13 ms | 78 ms | 32 ms | 4 ms / 2 ms / 1 ms; 7 ms |

## Any letters + word (wildcard *word)

Dart: the Otzaria option prefixes; C#: FtsLib `*word`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| suffix-common | 1,710,553 | 49 ms (51 ms) | 27 ms (30 ms) | 27 ms | 64 ms | 122 ms | 86 ms | 50 ms / 1 ms / 0 ms; 786 ms |
| suffix-medium | 130,057 | 8 ms (9 ms) | 8 ms (9 ms) | 5 ms | 11 ms | 85 ms | 65 ms | 7 ms / 1 ms / 0 ms; 56 ms |
| suffix-rare | 439 | 9 ms (9 ms) | 9 ms (13 ms) | 8 ms | 12 ms | 71 ms | 69 ms | 5 ms / 2 ms / 1 ms; 7 ms |

## Part of a word (wildcard *word*)

Dart: the Otzaria option part of word; C#: FtsLib `*word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| infix-common | 2,207,335 | 74 ms (75 ms) | 79 ms (80 ms) | 48 ms | 80 ms | 163 ms | 111 ms | 74 ms / 1 ms / 0 ms; 0.02 min |
| infix-medium | 130,554 | 8 ms (9 ms) | 9 ms (9 ms) | 6 ms | 11 ms | 79 ms | 34 ms | 7 ms / 1 ms / 0 ms; 58 ms |
| infix-rare | 452 | 9 ms (10 ms) | 9 ms (13 ms) | 9 ms | 10 ms | 76 ms | 45 ms | 5 ms / 2 ms / 1 ms; 7 ms |

## Fuzzy, distance 1

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | 719,928 | 13 ms (14 ms) | 15 ms (19 ms) | 16 ms | 20 ms | 90 ms | 39 ms | 13 ms / 1 ms / 0 ms; 291 ms |
| fuzzy1-medium | 140,823 | 10 ms (10 ms) | 12 ms (13 ms) | 9 ms | 14 ms | 83 ms | 30 ms | 10 ms / 1 ms / 0 ms; 63 ms |
| fuzzy1-rare | 561 | 9 ms (10 ms) | 9 ms (11 ms) | 9 ms | 16 ms | 77 ms | 38 ms | 7 ms / 1 ms / 0 ms; 9 ms |

## Fuzzy, distance 2

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | 3,137,149 | **111 ms** (112 ms) | **119 ms** (131 ms) | 81 ms | 116 ms | 206 ms | 120 ms | 108 ms / 1 ms / 0 ms; 0.03 min |
| fuzzy2-medium | 811,626 | 53 ms (53 ms) | 60 ms (68 ms) | 74 ms | 62 ms | 138 ms | 102 ms | 52 ms / 1 ms / 0 ms; 426 ms |
| fuzzy2-rare | 163,637 | 29 ms (39 ms) | 34 ms (40 ms) | 59 ms | 35 ms | 109 ms | 93 ms | 31 ms / 1 ms / 0 ms; 98 ms |

## Vocalized query, nikud ignored

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-free-common | 826,951 | 6 ms (7 ms) | 8 ms (8 ms) | 9 ms | 9 ms | 78 ms | 26 ms | 6 ms / 1 ms / 0 ms; 288 ms |
| nikud-free-medium | 121,449 | 6 ms (6 ms) | 6 ms (7 ms) | 3 ms | 8 ms | 75 ms | 19 ms | 5 ms / 1 ms / 0 ms; 45 ms |
| nikud-free-rare | 284 | 10 ms (11 ms) | 9 ms (13 ms) | 6 ms | 10 ms | 77 ms | 32 ms | 5 ms / 2 ms / 1 ms; 8 ms |

## Vocalized query, nikud required

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-req-common | 826,951 | 7 ms (7 ms) | 6 ms (6 ms) | 3 ms | 9 ms | 70 ms | 20 ms | 6 ms / 1 ms / 0 ms; 292 ms |
| nikud-req-medium | 121,449 | 6 ms (6 ms) | 7 ms (7 ms) | 3 ms | 8 ms | 71 ms | 18 ms | 5 ms / 1 ms / 0 ms; 46 ms |
| nikud-req-rare | 284 | 8 ms (8 ms) | 6 ms (7 ms) | 5 ms | 10 ms | 70 ms | 30 ms | 4 ms / 2 ms / 1 ms; 7 ms |

## Grammatical prefixes + suffixes

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| grammar-common | 648,523 | 36 ms (44 ms) | 42 ms (58 ms) | 12 ms | 42 ms | 117 ms | 36 ms | 37 ms / 1 ms / 0 ms; 303 ms |
| grammar-medium | 130,492 | 34 ms (42 ms) | 39 ms (42 ms) | 5 ms | 38 ms | 112 ms | 29 ms | 34 ms / 1 ms / 0 ms; 83 ms |
| grammar-rare | 446 | 31 ms (31 ms) | 35 ms (38 ms) | 8 ms | 33 ms | 98 ms | 39 ms | 27 ms / 2 ms / 1 ms; 30 ms |

## Full / defective spelling

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| ktiv-common | 258,382 | 9 ms (10 ms) | 11 ms (13 ms) | 7 ms | 13 ms | 86 ms | 35 ms | 6 ms / 1 ms / 1 ms; 88 ms |
| ktiv-medium | 121,485 | 7 ms (7 ms) | 7 ms (7 ms) | 4 ms | 9 ms | 86 ms | 20 ms | 6 ms / 1 ms / 0 ms; 47 ms |
| ktiv-rare | 293 | 9 ms (9 ms) | 9 ms (13 ms) | 7 ms | 11 ms | 74 ms | 33 ms | 5 ms / 2 ms / 1 ms; 8 ms |

## Negative word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| negative-common | 671,558 | 7 ms (8 ms) | 8 ms (8 ms) | 12 ms | 9 ms | 77 ms | 30 ms | 6 ms / 1 ms / 0 ms; 240 ms |
| negative-medium | 96,717 | 7 ms (7 ms) | 7 ms (7 ms) | 5 ms | 9 ms | 77 ms | 28 ms | 6 ms / 1 ms / 0 ms; 38 ms |
| negative-rare | 122 | 8 ms (8 ms) | 8 ms (8 ms) | 8 ms | 12 ms | 76 ms | 32 ms | 5 ms / 1 ms / 1 ms; 7 ms |

## User regex (word kind)

Dart only: the C# API has no user regex (Kitvei HaKodesh does not use it); Otzaria 5babbce: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| regex-common | 1,104,497 | 8 ms (9 ms) | - | - | 10 ms | - | - | 7 ms / 1 ms / 0 ms; 443 ms |
| regex-medium | 121,516 | 6 ms (6 ms) | - | - | 10 ms | - | - | 6 ms / 1 ms / 0 ms; 46 ms |
| regex-rare | 394 | 7 ms (8 ms) | - | - | 9 ms | - | - | 6 ms / 1 ms / 0 ms; 7 ms |

## User regex (line kind: across spaces, ^ / $)

Dart only: the C# API carries line_regex but Kitvei HaKodesh does not use it; Otzaria: not run. The hits are candidates the texts decide (the Dart Library pulls until the page is filled). regex-line-scan has no selective fixed word: every line is a candidate (the worst case).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| regex-line-common | 244,479 | **0.02 min** (0.02 min) | - | - | 0.03 min | - | - | 7 ms / 2 ms / 1 ms; 32 ms |
| regex-line-medium | 9,616 | 14 ms (15 ms) | - | - | 71 ms | - | - | 12 ms / 1 ms / 0 ms; 15 ms |
| regex-line-rare | 294 | 25 ms (26 ms) | - | - | 90 ms | - | - | 4 ms / 2 ms / 1 ms; 6 ms |
| regex-line-scan | 7,920,835 | **541 ms** (547 ms) | - | - | 558 ms | - | - | 17 ms / 1 ms / 0 ms; 323 ms |

## Cross-line (adjacent words, may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| cross-line-common | 67,751 | 30 ms (30 ms) | 18 ms (19 ms) | 39 ms | 32 ms | 89 ms | 66 ms | 28 ms / 1 ms / 1 ms; 334 ms |
| cross-line-medium | 5,083 | 24 ms (26 ms) | 16 ms (17 ms) | 16 ms | 26 ms | 93 ms | 47 ms | 21 ms / 1 ms / 1 ms; 54 ms |
| cross-line-rare | 65 | 19 ms (19 ms) | 17 ms (22 ms) | 19 ms | 22 ms | 79 ms | 48 ms | 15 ms / 2 ms / 1 ms; 18 ms |

## Same section

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| same-section-common | 482,400 | 56 ms (58 ms) | 65 ms (69 ms) | **129 ms** | 59 ms | 132 ms | 151 ms | 56 ms / 1 ms / 0 ms; 291 ms |
| same-section-medium | 79,387 | 25 ms (27 ms) | 29 ms (35 ms) | 37 ms | 28 ms | 96 ms | 56 ms | 26 ms / 1 ms / 0 ms; 61 ms |
| same-section-rare | 273 | 14 ms (14 ms) | 17 ms (20 ms) | 12 ms | 16 ms | 81 ms | 38 ms | 11 ms / 2 ms / 1 ms; 14 ms |

## Book filter: the 50 books with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books50-common | 143,004 | 8 ms (9 ms) | 8 ms (9 ms) | 11 ms | 36 ms | 111 ms | 32 ms | 6 ms / 1 ms / 1 ms; 60 ms |
| books50-medium | 30,994 | 6 ms (7 ms) | 8 ms (9 ms) | 6 ms | 36 ms | 101 ms | 33 ms | 5 ms / 1 ms / 0 ms; 16 ms |
| books50-rare | 42 | 6 ms (7 ms) | 7 ms (8 ms) | 8 ms | 40 ms | 97 ms | 32 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Book filter: the book with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books1-common | 3,428 | 7 ms (8 ms) | 8 ms (8 ms) | 4 ms | 35 ms | 92 ms | 27 ms | 5 ms / 1 ms / 0 ms; 7 ms |
| books1-medium | 3,565 | 6 ms (7 ms) | 7 ms (7 ms) | - | 35 ms | 95 ms | - | 4 ms / 1 ms / 0 ms; 6 ms |
| books1-rare | 0 | 3 ms (3 ms) | 4 ms (5 ms) | - | 30 ms | 49 ms | - | 4 ms / 0 ms / 0 ms; 4 ms |

## Relevance order

Dart only (C# API: catalog order, Kitvei HaKodesh uses no other); Otzaria: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-common | 826,951 | **107 ms** (117 ms) | - | - | 90 ms | - | - | 82 ms / 1 ms / 0 ms; 376 ms |
| relevance-medium | 121,449 | 26 ms (26 ms) | - | - | 27 ms | - | - | 26 ms / 1 ms / 0 ms; 64 ms |
| relevance-rare | 284 | 17 ms (17 ms) | - | - | 18 ms | - | - | 14 ms / 1 ms / 1 ms; 16 ms |

## Relevance order, two words

Dart only.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-words-common | 126,820 | **108 ms** (119 ms) | - | - | 119 ms | - | - | 105 ms / 1 ms / 1 ms; 210 ms |
| relevance-words-medium | 20,661 | 46 ms (46 ms) | - | - | 62 ms | - | - | 46 ms / 1 ms / 1 ms; 60 ms |
| relevance-words-rare | 153 | 28 ms (29 ms) | - | - | 32 ms | - | - | 29 ms / 2 ms / 1 ms; 32 ms |

## Generation order

Dart only. Generations: the harness gives each book its catalog-order block of 1,000 books (speed depends on the sort, not on the values).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| generation-common | 826,951 | 79 ms (91 ms) | - | - | 71 ms | - | - | 61 ms / 1 ms / 0 ms; 352 ms |
| generation-medium | 121,449 | 26 ms (27 ms) | - | - | 28 ms | - | - | 25 ms / 1 ms / 0 ms; 65 ms |
| generation-rare | 284 | 19 ms (19 ms) | - | - | 23 ms | - | - | 15 ms / 1 ms / 1 ms; 17 ms |

## Over budget (warm first page > 100 ms) or failed

| query | host | warm | cold | engine warm: engine-first / text / locate |
|---|---|---|---|---|
| fuzzy2-common | dart | 111 ms | 116 ms | 108 ms / 1 ms / 0 ms |
| fuzzy2-common | cs | 119 ms | 206 ms | 108 ms / 1 ms / 0 ms |
| regex-line-common | dart | 0.02 min | 0.03 min | 7 ms / 2 ms / 1 ms |
| regex-line-scan | dart | 541 ms | 558 ms | 17 ms / 1 ms / 0 ms |
| relevance-common | dart | 107 ms | 90 ms | 82 ms / 1 ms / 0 ms |
| relevance-words-common | dart | 108 ms | 119 ms | 105 ms / 1 ms / 1 ms |

## Cold (the process's first search)

- Dart: median 22 ms, max 0.03 min (regex-line-common).
- C#: median 83 ms, max 206 ms (fuzzy2-common).
- Otzaria: median 35 ms, max 151 ms (same-section-common).

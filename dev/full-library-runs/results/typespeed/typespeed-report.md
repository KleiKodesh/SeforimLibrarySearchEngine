# First-page search speed per search type

Index ours-marks; page 50; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.12-d25c02bd.x86_64), arch: x86_64;CPU: AMD EPYC 9V45 96-Core Processor                , cores 4, RAM 16 GB;; commit 2145320fdc, run 50992981518.

First page = 50 rows with snippets in the caller's hands (the harness header, dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the warm runs in one process (in brackets the slowest warm run); cold = the process's first search. Budget (CONTRIBUTING.md): 100 ms warm through each host; **bold** = over budget. Units: ms below one second, minutes otherwise.

## Single word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| single-common | 826,951 | 6 ms (6 ms) | 6 ms (8 ms) | 6 ms | 11 ms | 50 ms | 22 ms | 5 ms / 1 ms / 0 ms; 202 ms |
| single-medium | 121,449 | 5 ms (5 ms) | 6 ms (6 ms) | 3 ms | 7 ms | 50 ms | 15 ms | 5 ms / 1 ms / 0 ms; 32 ms |
| single-rare | 284 | 7 ms (7 ms) | 8 ms (11 ms) | 4 ms | 15 ms | 51 ms | 22 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Several words, same line

Dart: advanced, any order within 30 words; C#: FtsLib words (same line); Otzaria: scope SameParagraph.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| and-common | 126,820 | 12 ms (13 ms) | 10 ms (12 ms) | 8 ms | 16 ms | 56 ms | 25 ms | 9 ms / 1 ms / 0 ms; 110 ms |
| and-medium | 20,661 | 8 ms (8 ms) | 6 ms (6 ms) | 4 ms | 11 ms | 43 ms | 20 ms | 7 ms / 1 ms / 0 ms; 22 ms |
| and-rare | 153 | 9 ms (10 ms) | 8 ms (11 ms) | 7 ms | 16 ms | 48 ms | 24 ms | 6 ms / 1 ms / 1 ms; 9 ms |

## Exact phrase (may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| phrase-common | 67,751 | 24 ms (26 ms) | 23 ms (24 ms) | 26 ms | 27 ms | 61 ms | 45 ms | 22 ms / 1 ms / 0 ms; 245 ms |
| phrase-medium | 5,083 | 19 ms (19 ms) | 20 ms (20 ms) | 11 ms | 23 ms | 62 ms | 32 ms | 16 ms / 1 ms / 0 ms; 38 ms |
| phrase-rare | 65 | 15 ms (16 ms) | 17 ms (22 ms) | 11 ms | 21 ms | 57 ms | 30 ms | 13 ms / 2 ms / 1 ms; 16 ms |

## Word distance 3, in order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | 80,651 | 24 ms (24 ms) | 17 ms (17 ms) | 64 ms | 24 ms | 62 ms | 79 ms | 21 ms / 1 ms / 0 ms; 246 ms |
| dist-ordered-medium | 10,874 | 15 ms (16 ms) | 14 ms (14 ms) | 16 ms | 17 ms | 62 ms | 39 ms | 15 ms / 1 ms / 0 ms; 41 ms |
| dist-ordered-rare | 66 | 15 ms (17 ms) | 14 ms (18 ms) | 15 ms | 17 ms | 63 ms | 34 ms | 13 ms / 2 ms / 1 ms; 15 ms |

## Word distance 3, any order

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| dist-any-common | 95,498 | 20 ms (21 ms) | 15 ms (18 ms) | 25 ms | 23 ms | 57 ms | 49 ms | 19 ms / 1 ms / 0 ms; 305 ms |
| dist-any-medium | 13,229 | 16 ms (17 ms) | 14 ms (14 ms) | 7 ms | 17 ms | 63 ms | 24 ms | 15 ms / 1 ms / 0 ms; 47 ms |
| dist-any-rare | 67 | 16 ms (16 ms) | 16 ms (20 ms) | 8 ms | 18 ms | 55 ms | 27 ms | 14 ms / 2 ms / 1 ms; 17 ms |

## Word + any letters after (wildcard word*)

Dart: the Otzaria option suffixes; C#: FtsLib `word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| prefix-common | 1,269,664 | 25 ms (26 ms) | 11 ms (13 ms) | 10 ms | 26 ms | 55 ms | 22 ms | 24 ms / 1 ms / 0 ms; 387 ms |
| prefix-medium | 121,908 | 5 ms (6 ms) | 6 ms (6 ms) | 3 ms | 7 ms | 52 ms | 15 ms | 6 ms / 1 ms / 0 ms; 33 ms |
| prefix-rare | 293 | 7 ms (7 ms) | 8 ms (12 ms) | 5 ms | 8 ms | 50 ms | 22 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Any letters + word (wildcard *word)

Dart: the Otzaria option prefixes; C#: FtsLib `*word`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| suffix-common | 1,710,553 | 37 ms (40 ms) | 27 ms (29 ms) | 24 ms | 43 ms | 78 ms | 65 ms | 40 ms / 1 ms / 0 ms; 642 ms |
| suffix-medium | 130,057 | 8 ms (8 ms) | 7 ms (8 ms) | 5 ms | 10 ms | 56 ms | 46 ms | 7 ms / 1 ms / 0 ms; 43 ms |
| suffix-rare | 439 | 8 ms (8 ms) | 8 ms (11 ms) | 6 ms | 10 ms | 48 ms | 54 ms | 5 ms / 1 ms / 1 ms; 7 ms |

## Part of a word (wildcard *word*)

Dart: the Otzaria option part of word; C#: FtsLib `*word*`.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| infix-common | 2,207,335 | 63 ms (65 ms) | 66 ms (86 ms) | 39 ms | 64 ms | 113 ms | 90 ms | 58 ms / 1 ms / 0 ms; 891 ms |
| infix-medium | 130,554 | 8 ms (10 ms) | 8 ms (9 ms) | 5 ms | 9 ms | 54 ms | 28 ms | 7 ms / 1 ms / 0 ms; 41 ms |
| infix-rare | 452 | 10 ms (10 ms) | 8 ms (11 ms) | 6 ms | 9 ms | 50 ms | 33 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Fuzzy, distance 1

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | 719,928 | 12 ms (12 ms) | 12 ms (13 ms) | 12 ms | 14 ms | 58 ms | 30 ms | 10 ms / 1 ms / 0 ms; 223 ms |
| fuzzy1-medium | 140,823 | 7 ms (8 ms) | 8 ms (9 ms) | 9 ms | 11 ms | 54 ms | 25 ms | 8 ms / 1 ms / 0 ms; 47 ms |
| fuzzy1-rare | 561 | 7 ms (8 ms) | 8 ms (8 ms) | 5 ms | 13 ms | 46 ms | 26 ms | 7 ms / 1 ms / 0 ms; 8 ms |

## Fuzzy, distance 2

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | 3,137,149 | 88 ms (92 ms) | 86 ms (86 ms) | 53 ms | 92 ms | 138 ms | 84 ms | 73 ms / 1 ms / 0 ms; 0.02 min |
| fuzzy2-medium | 811,626 | 36 ms (38 ms) | 39 ms (40 ms) | 60 ms | 43 ms | 87 ms | 84 ms | 36 ms / 1 ms / 0 ms; 264 ms |
| fuzzy2-rare | 163,637 | 23 ms (27 ms) | 22 ms (26 ms) | 51 ms | 29 ms | 72 ms | 69 ms | 23 ms / 1 ms / 0 ms; 73 ms |

## Vocalized query, nikud ignored

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-free-common | 826,951 | 6 ms (7 ms) | 6 ms (6 ms) | 6 ms | 7 ms | 49 ms | 19 ms | 5 ms / 1 ms / 0 ms; 202 ms |
| nikud-free-medium | 121,449 | 5 ms (7 ms) | 5 ms (6 ms) | 2 ms | 7 ms | 48 ms | 15 ms | 5 ms / 1 ms / 0 ms; 32 ms |
| nikud-free-rare | 284 | 6 ms (7 ms) | 8 ms (10 ms) | 4 ms | 8 ms | 49 ms | 22 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Vocalized query, nikud required

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| nikud-req-common | 826,951 | 5 ms (5 ms) | 5 ms (6 ms) | 2 ms | 7 ms | 45 ms | 14 ms | 5 ms / 1 ms / 0 ms; 196 ms |
| nikud-req-medium | 121,449 | 5 ms (5 ms) | 5 ms (5 ms) | 2 ms | 6 ms | 41 ms | 15 ms | 4 ms / 0 ms / 0 ms; 29 ms |
| nikud-req-rare | 284 | 7 ms (7 ms) | 6 ms (6 ms) | 4 ms | 8 ms | 47 ms | 22 ms | 4 ms / 1 ms / 1 ms; 6 ms |

## Grammatical prefixes + suffixes

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| grammar-common | 648,523 | 26 ms (27 ms) | 27 ms (28 ms) | 10 ms | 27 ms | 75 ms | 29 ms | 25 ms / 1 ms / 0 ms; 212 ms |
| grammar-medium | 130,492 | 24 ms (25 ms) | 26 ms (27 ms) | 4 ms | 25 ms | 71 ms | 21 ms | 24 ms / 1 ms / 0 ms; 57 ms |
| grammar-rare | 446 | 23 ms (23 ms) | 23 ms (26 ms) | 6 ms | 23 ms | 64 ms | 28 ms | 18 ms / 1 ms / 1 ms; 20 ms |

## Full / defective spelling

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| ktiv-common | 258,382 | 7 ms (8 ms) | 7 ms (8 ms) | 4 ms | 11 ms | 50 ms | 21 ms | 5 ms / 1 ms / 0 ms; 58 ms |
| ktiv-medium | 121,485 | 5 ms (5 ms) | 6 ms (7 ms) | 3 ms | 7 ms | 47 ms | 16 ms | 5 ms / 1 ms / 0 ms; 32 ms |
| ktiv-rare | 293 | 7 ms (7 ms) | 7 ms (10 ms) | 5 ms | 9 ms | 45 ms | 24 ms | 5 ms / 1 ms / 1 ms; 6 ms |

## Negative word

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| negative-common | 671,558 | 7 ms (7 ms) | 6 ms (7 ms) | 9 ms | 9 ms | 45 ms | 22 ms | 5 ms / 1 ms / 0 ms; 162 ms |
| negative-medium | 96,717 | 5 ms (12 ms) | 5 ms (6 ms) | 4 ms | 11 ms | 50 ms | 20 ms | 5 ms / 1 ms / 0 ms; 25 ms |
| negative-rare | 122 | 6 ms (7 ms) | 7 ms (8 ms) | 4 ms | 10 ms | 47 ms | 22 ms | 5 ms / 1 ms / 0 ms; 6 ms |

## User regex (word kind)

Dart only: the C# API has no user regex (Kitvei HaKodesh does not use it); Otzaria 5babbce: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| regex-common | 1,104,497 | 6 ms (7 ms) | - | - | 8 ms | - | - | 6 ms / 1 ms / 0 ms; 309 ms |
| regex-medium | 121,516 | 5 ms (6 ms) | - | - | 7 ms | - | - | 5 ms / 1 ms / 0 ms; 31 ms |
| regex-rare | 394 | 6 ms (6 ms) | - | - | 8 ms | - | - | 4 ms / 1 ms / 0 ms; 6 ms |

## User regex (line kind: across spaces, ^ / $)

Dart only: the C# API carries line_regex but Kitvei HaKodesh does not use it; Otzaria: not run. The hits are candidates the texts decide (the Dart Library pulls until the page is filled). regex-line-scan has no selective fixed word: every line is a candidate (the worst case).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| regex-line-common | 244,479 | **970 ms** (0.02 min) | - | - | 0.02 min | - | - | 7 ms / 1 ms / 0 ms; 28 ms |
| regex-line-medium | 9,616 | 13 ms (13 ms) | - | - | 45 ms | - | - | 12 ms / 1 ms / 0 ms; 15 ms |
| regex-line-rare | 294 | 19 ms (20 ms) | - | - | 54 ms | - | - | 4 ms / 1 ms / 0 ms; 5 ms |
| regex-line-scan | 7,920,835 | **314 ms** (318 ms) | - | - | 300 ms | - | - | 13 ms / 1 ms / 0 ms; 228 ms |

## Cross-line (adjacent words, may continue onto the next line)

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| cross-line-common | 67,751 | 23 ms (23 ms) | 16 ms (16 ms) | 26 ms | 24 ms | 59 ms | 51 ms | 22 ms / 1 ms / 0 ms; 249 ms |
| cross-line-medium | 5,083 | 20 ms (20 ms) | 14 ms (15 ms) | 12 ms | 20 ms | 63 ms | 31 ms | 16 ms / 1 ms / 0 ms; 39 ms |
| cross-line-rare | 65 | 15 ms (16 ms) | 16 ms (21 ms) | 13 ms | 17 ms | 56 ms | 33 ms | 13 ms / 2 ms / 1 ms; 16 ms |

## Same section

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| same-section-common | 482,400 | 41 ms (41 ms) | 42 ms (45 ms) | 100 ms | 41 ms | 84 ms | 137 ms | 39 ms / 1 ms / 0 ms; 196 ms |
| same-section-medium | 79,387 | 19 ms (20 ms) | 22 ms (24 ms) | 29 ms | 20 ms | 69 ms | 43 ms | 20 ms / 1 ms / 0 ms; 47 ms |
| same-section-rare | 273 | 12 ms (13 ms) | 14 ms (17 ms) | 8 ms | 12 ms | 54 ms | 30 ms | 10 ms / 1 ms / 1 ms; 12 ms |

## Book filter: the 50 books with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books50-common | 143,004 | 6 ms (6 ms) | 7 ms (9 ms) | 7 ms | 24 ms | 70 ms | 24 ms | 6 ms / 1 ms / 0 ms; 44 ms |
| books50-medium | 30,994 | 6 ms (7 ms) | 7 ms (7 ms) | 4 ms | 25 ms | 68 ms | 23 ms | 5 ms / 1 ms / 0 ms; 13 ms |
| books50-rare | 42 | 6 ms (6 ms) | 7 ms (7 ms) | 6 ms | 41 ms | 65 ms | 23 ms | 4 ms / 1 ms / 0 ms; 6 ms |

## Book filter: the book with most lines

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| books1-common | 3,428 | 6 ms (7 ms) | 6 ms (7 ms) | 3 ms | 25 ms | 59 ms | 21 ms | 5 ms / 1 ms / 1 ms; 6 ms |
| books1-medium | 3,565 | 5 ms (6 ms) | 6 ms (7 ms) | - | 23 ms | 64 ms | - | 7 ms / 1 ms / 0 ms; 8 ms |
| books1-rare | 0 | 3 ms (5 ms) | 4 ms (5 ms) | - | 20 ms | 32 ms | - | 4 ms / 0 ms / 0 ms; 4 ms |

## Relevance order

Dart only (C# API: catalog order, Kitvei HaKodesh uses no other); Otzaria: not run.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-common | 826,951 | 68 ms (70 ms) | - | - | 63 ms | - | - | 58 ms / 1 ms / 0 ms; 258 ms |
| relevance-medium | 121,449 | 19 ms (19 ms) | - | - | 20 ms | - | - | 20 ms / 1 ms / 0 ms; 46 ms |
| relevance-rare | 284 | 14 ms (16 ms) | - | - | 15 ms | - | - | 11 ms / 1 ms / 0 ms; 13 ms |

## Relevance order, two words

Dart only.

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| relevance-words-common | 126,820 | 73 ms (79 ms) | - | - | 73 ms | - | - | 69 ms / 1 ms / 0 ms; 137 ms |
| relevance-words-medium | 20,661 | 34 ms (35 ms) | - | - | 39 ms | - | - | 32 ms / 1 ms / 0 ms; 41 ms |
| relevance-words-rare | 153 | 22 ms (25 ms) | - | - | 24 ms | - | - | 20 ms / 1 ms / 1 ms; 22 ms |

## Generation order

Dart only. Generations: the harness gives each book its catalog-order block of 1,000 books (speed depends on the sort, not on the values).

| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | Otzaria cold | engine warm: engine-first / text / locate; total |
|---|---|---|---|---|---|---|---|---|
| generation-common | 826,951 | 54 ms (56 ms) | - | - | 45 ms | - | - | 45 ms / 1 ms / 0 ms; 258 ms |
| generation-medium | 121,449 | 20 ms (21 ms) | - | - | 22 ms | - | - | 19 ms / 1 ms / 0 ms; 45 ms |
| generation-rare | 284 | 15 ms (16 ms) | - | - | 17 ms | - | - | 13 ms / 1 ms / 0 ms; 15 ms |

## Over budget (warm first page > 100 ms) or failed

| query | host | warm | cold | engine warm: engine-first / text / locate |
|---|---|---|---|---|
| regex-line-common | dart | 970 ms | 0.02 min | 7 ms / 1 ms / 0 ms |
| regex-line-scan | dart | 314 ms | 300 ms | 13 ms / 1 ms / 0 ms |

## Cold (the process's first search)

- Dart: median 17 ms, max 0.02 min (regex-line-common).
- C#: median 56 ms, max 138 ms (fuzzy2-common).
- Otzaria: median 25 ms, max 137 ms (same-section-common).

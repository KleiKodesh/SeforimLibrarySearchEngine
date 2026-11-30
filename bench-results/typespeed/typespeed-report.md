# Search speed per search type: ours vs Otzaria

Ours: ours-marks (positions + keep marks); Otzaria: search_engine 5babbce; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.10-5a1665c8.x86_64), arch: x86_64;CPU: AMD EPYC 9V45 96-Core Processor                , cores 4, RAM 16 GB;; commit f712ba6f21, run 46339044079.

first = first page (256 hits with snippets) in hand; total = every hit known. Ours: engine-first + text + locate = first, + rest = total. Otzaria: one call returns the page and the exact total, so first = total; page cache cleared before each run (`cached` = repeat served with the cache on). Cold = first search in a fresh process; warm = median of the warm runs. Units: ms below one second, minutes otherwise.

## Single word

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| single-common | common | 826,951 | 823,190 | 8 ms | 8 ms | 30 ms | 8 ms | 12 ms | 26 ms | 6 ms / 2 ms / 1 ms / 23 ms | 3 ms |
| single-medium | medium | 121,449 | 120,855 | 8 ms | 4 ms | 13 ms | 4 ms | 11 ms | 23 ms | 5 ms / 2 ms / 1 ms / 5 ms | 3 ms |
| single-rare | rare | 284 | 284 | 12 ms | 18 ms | 12 ms | 18 ms | 15 ms | 41 ms | 4 ms / 6 ms / 2 ms / 0 ms | 18 ms |

```mermaid
xychart-beta
    title "single: ours stages (warm)"
    x-axis ["single-common", "single-medium", "single-rare"]
    y-axis "ms"
    bar [5.8, 4.9, 4.1]
    bar [1.7, 2.4, 5.9]
    bar [0.5, 0.6, 1.7]
    bar [22.5, 4.9, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "single: first and total (warm)"
    x-axis ["single-common", "single-medium", "single-rare"]
    y-axis "ms"
    bar [8.0, 7.9, 11.7]
    bar [8.2, 4.5, 17.7]
    bar [30.5, 12.6, 11.7]
    bar [8.2, 4.5, 17.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Several words, AND (same line, any order and distance)

Otzaria: advanced, scope SameParagraph (all words in one line, any order / distance).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| and-common | common | 155,393 | 156,173 | 12 ms | 14 ms | 18 ms | 14 ms | 16 ms | 34 ms | 7 ms / 4 ms / 2 ms / 6 ms | 9 ms |
| and-medium | medium | 24,732 | 24,747 | 10 ms | 11 ms | 10 ms | 11 ms | 14 ms | 30 ms | 5 ms / 4 ms / 1 ms / 0 ms | 8 ms |
| and-rare | rare | 162 | 162 | 10 ms | 14 ms | 10 ms | 14 ms | 13 ms | 37 ms | 5 ms / 4 ms / 1 ms / 0 ms | 13 ms |

```mermaid
xychart-beta
    title "and: ours stages (warm)"
    x-axis ["and-common", "and-medium", "and-rare"]
    y-axis "ms"
    bar [6.6, 4.7, 4.7]
    bar [3.8, 3.7, 4.1]
    bar [1.7, 1.1, 1.2]
    bar [6.1, 0.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "and: first and total (warm)"
    x-axis ["and-common", "and-medium", "and-rare"]
    y-axis "ms"
    bar [12.1, 9.6, 10.1]
    bar [13.9, 10.8, 14.2]
    bar [18.3, 10.1, 10.1]
    bar [13.9, 10.8, 14.2]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Exact phrase

Otzaria: exact mode with several words (adjacent, in order; may continue onto the next line), ours: quoted phrase + cross_line.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| phrase-common | common | 67,751 | 67,613 | 29 ms | 39 ms | 288 ms | 39 ms | 34 ms | 58 ms | 22 ms / 4 ms / 1 ms / 260 ms | 16 ms |
| phrase-medium | medium | 5,083 | 5,069 | 28 ms | 41 ms | 66 ms | 41 ms | 32 ms | 63 ms | 20 ms / 7 ms / 2 ms / 37 ms | 34 ms |
| phrase-rare | rare | 65 | 65 | 14 ms | 12 ms | 14 ms | 12 ms | 19 ms | 30 ms | 12 ms / 2 ms / 1 ms / 0 ms | 10 ms |

```mermaid
xychart-beta
    title "phrase: ours stages (warm)"
    x-axis ["phrase-common", "phrase-medium", "phrase-rare"]
    y-axis "ms"
    bar [22.5, 19.5, 12.2]
    bar [4.1, 6.6, 1.5]
    bar [1.5, 1.8, 0.6]
    bar [260.1, 37.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "phrase: first and total (warm)"
    x-axis ["phrase-common", "phrase-medium", "phrase-rare"]
    y-axis "ms"
    bar [28.8, 28.0, 14.4]
    bar [39.1, 41.4, 11.6]
    bar [287.9, 66.1, 14.4]
    bar [39.1, 41.4, 11.6]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Word distance 3, in order

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | common | 80,651 | 80,472 | 27 ms | 69 ms | 285 ms | 69 ms | 33 ms | 93 ms | 21 ms / 4 ms / 1 ms / 258 ms | 14 ms |
| dist-ordered-medium | medium | 10,874 | 10,836 | 20 ms | 34 ms | 58 ms | 34 ms | 24 ms | 52 ms | 14 ms / 4 ms / 1 ms / 38 ms | 18 ms |
| dist-ordered-rare | rare | 66 | 66 | 15 ms | 14 ms | 15 ms | 14 ms | 19 ms | 37 ms | 12 ms / 2 ms / 1 ms / 0 ms | 11 ms |

```mermaid
xychart-beta
    title "dist-ordered: ours stages (warm)"
    x-axis ["dist-ordered-common", "dist-ordered-medium", "dist-ordered-rare"]
    y-axis "ms"
    bar [21.2, 14.2, 12.4]
    bar [3.8, 4.4, 1.6]
    bar [1.3, 1.3, 0.7]
    bar [257.8, 38.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "dist-ordered: first and total (warm)"
    x-axis ["dist-ordered-common", "dist-ordered-medium", "dist-ordered-rare"]
    y-axis "ms"
    bar [26.9, 19.8, 14.7]
    bar [69.4, 33.5, 14.1]
    bar [284.7, 58.3, 14.7]
    bar [69.4, 33.5, 14.1]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Word distance 3, any order

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| dist-any-common | common | 95,498 | 94,338 | 25 ms | 31 ms | 319 ms | 31 ms | 28 ms | 48 ms | 20 ms / 3 ms / 1 ms / 295 ms | 9 ms |
| dist-any-medium | medium | 13,229 | 12,996 | 20 ms | 17 ms | 65 ms | 17 ms | 24 ms | 36 ms | 15 ms / 4 ms / 1 ms / 45 ms | 13 ms |
| dist-any-rare | rare | 67 | 66 | 14 ms | 9 ms | 14 ms | 9 ms | 18 ms | 28 ms | 12 ms / 2 ms / 1 ms / 0 ms | 6 ms |

```mermaid
xychart-beta
    title "dist-any: ours stages (warm)"
    x-axis ["dist-any-common", "dist-any-medium", "dist-any-rare"]
    y-axis "ms"
    bar [19.6, 14.6, 11.9]
    bar [3.4, 4.1, 1.6]
    bar [1.2, 1.4, 0.7]
    bar [294.8, 45.3, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "dist-any: first and total (warm)"
    x-axis ["dist-any-common", "dist-any-medium", "dist-any-rare"]
    y-axis "ms"
    bar [24.6, 20.0, 14.2]
    bar [31.0, 16.7, 8.7]
    bar [319.3, 64.9, 14.2]
    bar [31.0, 16.7, 8.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Prefix wildcard (word + any letters after)

Both engines: the Otzaria option (ours `advanced_suffixes`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| prefix-common | common | 1,269,664 | 1,262,012 | 26 ms | 11 ms | 62 ms | 11 ms | 34 ms | 30 ms | 24 ms / 2 ms / 1 ms / 37 ms | 4 ms |
| prefix-medium | medium | 121,908 | 121,311 | 7 ms | 5 ms | 11 ms | 5 ms | 10 ms | 23 ms | 5 ms / 2 ms / 1 ms / 4 ms | 3 ms |
| prefix-rare | rare | 293 | 293 | 12 ms | 18 ms | 12 ms | 18 ms | 15 ms | 42 ms | 4 ms / 6 ms / 2 ms / 0 ms | 17 ms |

```mermaid
xychart-beta
    title "prefix: ours stages (warm)"
    x-axis ["prefix-common", "prefix-medium", "prefix-rare"]
    y-axis "ms"
    bar [23.9, 4.7, 4.1]
    bar [1.8, 1.6, 5.9]
    bar [0.5, 0.5, 1.7]
    bar [36.5, 4.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "prefix: first and total (warm)"
    x-axis ["prefix-common", "prefix-medium", "prefix-rare"]
    y-axis "ms"
    bar [26.2, 6.8, 11.6]
    bar [11.3, 5.0, 17.6]
    bar [62.2, 11.2, 11.6]
    bar [11.3, 5.0, 17.6]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Prefix wildcard (word + any letters after), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| prefix-syntax-common | common | 1,269,123 | n/a | 11 ms | n/a | 49 ms | n/a | 15 ms | n/a | 9 ms / 2 ms / 1 ms / 38 ms | n/a |
| prefix-syntax-medium | medium | 121,739 | n/a | 7 ms | n/a | 11 ms | n/a | 10 ms | n/a | 5 ms / 2 ms / 1 ms / 5 ms | n/a |
| prefix-syntax-rare | rare | 291 | n/a | 12 ms | n/a | 12 ms | n/a | 15 ms | n/a | 4 ms / 6 ms / 2 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "prefix-syntax: ours stages (warm)"
    x-axis ["prefix-syntax-common", "prefix-syntax-medium", "prefix-syntax-rare"]
    y-axis "ms"
    bar [9.1, 4.6, 4.1]
    bar [1.8, 1.7, 6.2]
    bar [0.6, 0.5, 2.0]
    bar [37.7, 4.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "prefix-syntax: first and total (warm)"
    x-axis ["prefix-syntax-common", "prefix-syntax-medium", "prefix-syntax-rare"]
    y-axis "ms"
    bar [11.5, 6.9, 12.4]
    bar [0.0, 0.0, 0.0]
    bar [49.1, 11.4, 12.4]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Suffix / leading-* (any letters before + word)

Both engines: the Otzaria option (ours `advanced_prefixes`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| suffix-common | common | 1,710,553 | 1,694,123 | 42 ms | 25 ms | 85 ms | 25 ms | 61 ms | 70 ms | 39 ms / 2 ms / 1 ms / 44 ms | 6 ms |
| suffix-medium | medium | 130,057 | 129,360 | 8 ms | 7 ms | 14 ms | 7 ms | 14 ms | 53 ms | 6 ms / 1 ms / 0 ms / 6 ms | 3 ms |
| suffix-rare | rare | 439 | 439 | 12 ms | 19 ms | 12 ms | 19 ms | 16 ms | 65 ms | 5 ms / 6 ms / 2 ms / 0 ms | 21 ms |

```mermaid
xychart-beta
    title "suffix: ours stages (warm)"
    x-axis ["suffix-common", "suffix-medium", "suffix-rare"]
    y-axis "ms"
    bar [39.3, 6.4, 4.6]
    bar [1.7, 1.4, 5.8]
    bar [0.6, 0.5, 1.8]
    bar [43.6, 5.7, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "suffix: first and total (warm)"
    x-axis ["suffix-common", "suffix-medium", "suffix-rare"]
    y-axis "ms"
    bar [41.5, 8.5, 12.3]
    bar [24.9, 7.0, 18.7]
    bar [85.3, 14.2, 12.3]
    bar [24.9, 7.0, 18.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Suffix / leading-* (any letters before + word), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| suffix-syntax-common | common | 1,705,120 | n/a | 23 ms | n/a | 69 ms | n/a | 33 ms | n/a | 21 ms / 2 ms / 1 ms / 46 ms | n/a |
| suffix-syntax-medium | medium | 129,847 | n/a | 8 ms | n/a | 13 ms | n/a | 13 ms | n/a | 6 ms / 2 ms / 0 ms / 5 ms | n/a |
| suffix-syntax-rare | rare | 437 | n/a | 12 ms | n/a | 12 ms | n/a | 16 ms | n/a | 4 ms / 6 ms / 2 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "suffix-syntax: ours stages (warm)"
    x-axis ["suffix-syntax-common", "suffix-syntax-medium", "suffix-syntax-rare"]
    y-axis "ms"
    bar [21.3, 6.0, 4.4]
    bar [1.6, 1.5, 5.8]
    bar [0.5, 0.5, 1.8]
    bar [45.5, 4.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "suffix-syntax: first and total (warm)"
    x-axis ["suffix-syntax-common", "suffix-syntax-medium", "suffix-syntax-rare"]
    y-axis "ms"
    bar [23.4, 8.0, 12.1]
    bar [0.0, 0.0, 0.0]
    bar [68.6, 13.2, 12.1]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Infix (part of a word)

Both engines: the Otzaria option (ours `part_of_word`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| infix-common | common | 2,207,335 | 2,200,094 | 52 ms | 39 ms | 120 ms | 39 ms | 64 ms | 82 ms | 49 ms / 2 ms / 1 ms / 69 ms | 15 ms |
| infix-medium | medium | 130,554 | 129,855 | 9 ms | 7 ms | 15 ms | 7 ms | 13 ms | 34 ms | 7 ms / 2 ms / 0 ms / 6 ms | 6 ms |
| infix-rare | rare | 452 | 452 | 11 ms | 16 ms | 11 ms | 16 ms | 16 ms | 46 ms | 5 ms / 5 ms / 1 ms / 0 ms | 15 ms |

```mermaid
xychart-beta
    title "infix: ours stages (warm)"
    x-axis ["infix-common", "infix-medium", "infix-rare"]
    y-axis "ms"
    bar [49.2, 6.8, 4.6]
    bar [1.7, 1.5, 5.1]
    bar [0.6, 0.5, 1.5]
    bar [68.6, 5.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "infix: first and total (warm)"
    x-axis ["infix-common", "infix-medium", "infix-rare"]
    y-axis "ms"
    bar [51.6, 8.9, 11.3]
    bar [39.0, 6.8, 16.0]
    bar [120.2, 14.8, 11.3]
    bar [39.0, 6.8, 16.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Infix (part of a word), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| infix-syntax-common | common | 2,207,578 | n/a | 50 ms | n/a | 118 ms | n/a | 63 ms | n/a | 48 ms / 2 ms / 1 ms / 69 ms | n/a |
| infix-syntax-medium | medium | 130,409 | n/a | 9 ms | n/a | 14 ms | n/a | 14 ms | n/a | 7 ms / 1 ms / 0 ms / 6 ms | n/a |
| infix-syntax-rare | rare | 450 | n/a | 11 ms | n/a | 11 ms | n/a | 15 ms | n/a | 5 ms / 5 ms / 2 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "infix-syntax: ours stages (warm)"
    x-axis ["infix-syntax-common", "infix-syntax-medium", "infix-syntax-rare"]
    y-axis "ms"
    bar [47.7, 6.7, 4.7]
    bar [1.6, 1.5, 5.0]
    bar [0.6, 0.5, 1.6]
    bar [68.5, 5.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "infix-syntax: first and total (warm)"
    x-axis ["infix-syntax-common", "infix-syntax-medium", "infix-syntax-rare"]
    y-axis "ms"
    bar [49.9, 8.7, 11.4]
    bar [0.0, 0.0, 0.0]
    bar [118.0, 14.1, 11.4]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Fuzzy, distance 1

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | common | 719,928 | 713,128 | 14 ms | 14 ms | 35 ms | 14 ms | 23 ms | 36 ms | 12 ms / 2 ms / 1 ms / 20 ms | 9 ms |
| fuzzy1-medium | medium | 140,823 | 140,101 | 9 ms | 10 ms | 15 ms | 10 ms | 15 ms | 30 ms | 7 ms / 1 ms / 0 ms / 6 ms | 7 ms |
| fuzzy1-rare | rare | 561 | 561 | 12 ms | 19 ms | 12 ms | 19 ms | 17 ms | 42 ms | 6 ms / 5 ms / 1 ms / 0 ms | 18 ms |

```mermaid
xychart-beta
    title "fuzzy1: ours stages (warm)"
    x-axis ["fuzzy1-common", "fuzzy1-medium", "fuzzy1-rare"]
    y-axis "ms"
    bar [12.0, 7.1, 5.6]
    bar [1.7, 1.5, 4.9]
    bar [0.5, 0.5, 1.4]
    bar [20.4, 5.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "fuzzy1: first and total (warm)"
    x-axis ["fuzzy1-common", "fuzzy1-medium", "fuzzy1-rare"]
    y-axis "ms"
    bar [14.2, 9.1, 11.9]
    bar [14.3, 10.2, 19.0]
    bar [34.9, 14.5, 11.9]
    bar [14.3, 10.2, 19.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Fuzzy, distance 2

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | common | 3,137,149 | 3,278,289 | 139 ms | 58 ms | 221 ms | 58 ms | 163 ms | 94 ms | 137 ms / 2 ms / 1 ms / 80 ms | 16 ms |
| fuzzy2-medium | medium | 811,626 | 806,013 | 43 ms | 62 ms | 65 ms | 62 ms | 59 ms | 83 ms | 41 ms / 2 ms / 1 ms / 22 ms | 38 ms |
| fuzzy2-rare | rare | 163,637 | 162,500 | 27 ms | 51 ms | 33 ms | 51 ms | 36 ms | 76 ms | 25 ms / 2 ms / 0 ms / 6 ms | 34 ms |

```mermaid
xychart-beta
    title "fuzzy2: ours stages (warm)"
    x-axis ["fuzzy2-common", "fuzzy2-medium", "fuzzy2-rare"]
    y-axis "ms"
    bar [136.5, 40.6, 25.3]
    bar [1.7, 1.7, 1.5]
    bar [0.6, 0.6, 0.5]
    bar [80.0, 22.0, 6.2]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "fuzzy2: first and total (warm)"
    x-axis ["fuzzy2-common", "fuzzy2-medium", "fuzzy2-rare"]
    y-axis "ms"
    bar [138.8, 42.9, 27.3]
    bar [57.8, 61.5, 51.2]
    bar [221.3, 65.0, 33.5]
    bar [57.8, 61.5, 51.2]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Vocalized query, nikud ignored

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| nikud-free-common | common | 826,951 | 823,190 | 8 ms | 8 ms | 30 ms | 8 ms | 11 ms | 26 ms | 6 ms / 2 ms / 1 ms / 22 ms | 3 ms |
| nikud-free-medium | medium | 121,449 | 120,855 | 7 ms | 5 ms | 11 ms | 5 ms | 10 ms | 23 ms | 5 ms / 2 ms / 0 ms / 5 ms | 3 ms |
| nikud-free-rare | rare | 284 | 284 | 11 ms | 17 ms | 11 ms | 17 ms | 21 ms | 40 ms | 4 ms / 6 ms / 2 ms / 0 ms | 20 ms |

```mermaid
xychart-beta
    title "nikud-free: ours stages (warm)"
    x-axis ["nikud-free-common", "nikud-free-medium", "nikud-free-rare"]
    y-axis "ms"
    bar [5.6, 4.6, 3.9]
    bar [1.7, 1.5, 5.7]
    bar [0.5, 0.5, 1.5]
    bar [22.0, 4.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "nikud-free: first and total (warm)"
    x-axis ["nikud-free-common", "nikud-free-medium", "nikud-free-rare"]
    y-axis "ms"
    bar [7.8, 6.6, 11.2]
    bar [8.3, 5.1, 16.8]
    bar [30.5, 11.1, 11.3]
    bar [8.3, 5.1, 16.8]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Vocalized query, nikud required

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| nikud-req-common | common | 76,168 | 76,090 | 6 ms | 4 ms | 8 ms | 4 ms | 9 ms | 22 ms | 4 ms / 1 ms / 0 ms / 2 ms | 3 ms |
| nikud-req-medium | medium | 10,262 | 10,253 | 7 ms | 5 ms | 7 ms | 5 ms | 9 ms | 23 ms | 4 ms / 2 ms / 1 ms / 0 ms | 4 ms |
| nikud-req-rare | rare | 32 | 32 | 5 ms | 3 ms | 5 ms | 3 ms | 8 ms | 21 ms | 4 ms / 1 ms / 0 ms / 0 ms | 3 ms |

```mermaid
xychart-beta
    title "nikud-req: ours stages (warm)"
    x-axis ["nikud-req-common", "nikud-req-medium", "nikud-req-rare"]
    y-axis "ms"
    bar [3.8, 4.2, 3.8]
    bar [1.4, 1.8, 0.6]
    bar [0.5, 0.5, 0.3]
    bar [2.4, 0.1, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "nikud-req: first and total (warm)"
    x-axis ["nikud-req-common", "nikud-req-medium", "nikud-req-rare"]
    y-axis "ms"
    bar [5.6, 6.6, 4.7]
    bar [4.4, 5.0, 3.2]
    bar [8.0, 6.7, 4.7]
    bar [4.4, 5.0, 3.2]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Grammatical prefixes + suffixes

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| grammar-common | common | 648,523 | 642,323 | 28 ms | 13 ms | 48 ms | 13 ms | 33 ms | 36 ms | 25 ms / 2 ms / 1 ms / 20 ms | 6 ms |
| grammar-medium | medium | 130,492 | 129,795 | 26 ms | 6 ms | 32 ms | 6 ms | 32 ms | 29 ms | 24 ms / 2 ms / 1 ms / 6 ms | 3 ms |
| grammar-rare | rare | 446 | 446 | 27 ms | 17 ms | 27 ms | 17 ms | 33 ms | 44 ms | 20 ms / 6 ms / 2 ms / 0 ms | 16 ms |

```mermaid
xychart-beta
    title "grammar: ours stages (warm)"
    x-axis ["grammar-common", "grammar-medium", "grammar-rare"]
    y-axis "ms"
    bar [25.3, 24.1, 19.6]
    bar [2.1, 1.6, 5.5]
    bar [0.8, 0.5, 1.9]
    bar [19.8, 5.9, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "grammar: first and total (warm)"
    x-axis ["grammar-common", "grammar-medium", "grammar-rare"]
    y-axis "ms"
    bar [28.4, 26.3, 27.0]
    bar [13.4, 6.5, 17.4]
    bar [47.9, 32.2, 27.0]
    bar [13.4, 6.5, 17.4]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Full / defective spelling

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| ktiv-common | common | 258,382 | 256,771 | 9 ms | 9 ms | 15 ms | 9 ms | 14 ms | 29 ms | 5 ms / 3 ms / 1 ms / 7 ms | 6 ms |
| ktiv-medium | medium | 121,485 | 120,891 | 7 ms | 5 ms | 11 ms | 5 ms | 10 ms | 24 ms | 5 ms / 2 ms / 1 ms / 5 ms | 3 ms |
| ktiv-rare | rare | 293 | 293 | 13 ms | 18 ms | 13 ms | 18 ms | 16 ms | 46 ms | 4 ms / 6 ms / 2 ms / 0 ms | 18 ms |

```mermaid
xychart-beta
    title "ktiv: ours stages (warm)"
    x-axis ["ktiv-common", "ktiv-medium", "ktiv-rare"]
    y-axis "ms"
    bar [4.7, 4.8, 4.4]
    bar [3.2, 1.7, 6.2]
    bar [0.9, 0.5, 1.9]
    bar [6.7, 4.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ktiv: first and total (warm)"
    x-axis ["ktiv-common", "ktiv-medium", "ktiv-rare"]
    y-axis "ms"
    bar [8.8, 7.1, 12.6]
    bar [9.4, 4.8, 18.5]
    bar [15.4, 11.5, 12.6]
    bar [9.4, 4.8, 18.5]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Negative word

Otzaria: advanced, distance 0 for the negative word (the driver passes the distance to both); ours: exclude, default rule.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| negative-common | common | 671,558 | 667,017 | 9 ms | 11 ms | 35 ms | 11 ms | 13 ms | 29 ms | 7 ms / 2 ms / 1 ms / 26 ms | 2 ms |
| negative-medium | medium | 96,717 | 96,107 | 7 ms | 6 ms | 12 ms | 6 ms | 10 ms | 22 ms | 5 ms / 2 ms / 0 ms / 4 ms | 3 ms |
| negative-rare | rare | 122 | 122 | 8 ms | 9 ms | 8 ms | 9 ms | 11 ms | 33 ms | 4 ms / 3 ms / 1 ms / 0 ms | 8 ms |

```mermaid
xychart-beta
    title "negative: ours stages (warm)"
    x-axis ["negative-common", "negative-medium", "negative-rare"]
    y-axis "ms"
    bar [6.8, 4.9, 4.3]
    bar [1.7, 1.7, 2.5]
    bar [0.7, 0.5, 0.7]
    bar [26.1, 4.4, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "negative: first and total (warm)"
    x-axis ["negative-common", "negative-medium", "negative-rare"]
    y-axis "ms"
    bar [9.4, 7.2, 7.6]
    bar [10.7, 5.7, 9.1]
    bar [35.4, 11.6, 7.6]
    bar [10.7, 5.7, 9.1]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Cross-line (adjacent words, may continue onto the next line)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| cross-line-common | common | 67,751 | 67,613 | 28 ms | 39 ms | 290 ms | 39 ms | 33 ms | 66 ms | 23 ms / 4 ms / 2 ms / 262 ms | 16 ms |
| cross-line-medium | medium | 5,083 | 5,069 | 27 ms | 40 ms | 63 ms | 40 ms | 31 ms | 63 ms | 18 ms / 6 ms / 2 ms / 36 ms | 32 ms |
| cross-line-rare | rare | 65 | 65 | 14 ms | 14 ms | 14 ms | 14 ms | 19 ms | 36 ms | 12 ms / 2 ms / 1 ms / 0 ms | 10 ms |

```mermaid
xychart-beta
    title "cross-line: ours stages (warm)"
    x-axis ["cross-line-common", "cross-line-medium", "cross-line-rare"]
    y-axis "ms"
    bar [22.6, 18.3, 12.0]
    bar [4.2, 6.4, 1.5]
    bar [1.6, 1.8, 0.6]
    bar [261.9, 35.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "cross-line: first and total (warm)"
    x-axis ["cross-line-common", "cross-line-medium", "cross-line-rare"]
    y-axis "ms"
    bar [28.4, 27.5, 14.2]
    bar [39.4, 40.3, 13.9]
    bar [290.3, 62.9, 14.2]
    bar [39.4, 40.3, 13.9]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Same section

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| same-section-common | common | 482,400 | 474,958 | 97 ms | 108 ms | 146 ms | 108 ms | 101 ms | 124 ms | 91 ms / 3 ms / 2 ms / 47 ms | 80 ms |
| same-section-medium | medium | 79,387 | 78,586 | 24 ms | 29 ms | 33 ms | 29 ms | 30 ms | 45 ms | 22 ms / 1 ms / 1 ms / 9 ms | 20 ms |
| same-section-rare | rare | 273 | 272 | 14 ms | 18 ms | 14 ms | 18 ms | 18 ms | 42 ms | 8 ms / 5 ms / 2 ms / 0 ms | 16 ms |

```mermaid
xychart-beta
    title "same-section: ours stages (warm)"
    x-axis ["same-section-common", "same-section-medium", "same-section-rare"]
    y-axis "ms"
    bar [91.3, 22.3, 7.7]
    bar [3.4, 1.4, 5.1]
    bar [2.1, 0.5, 1.6]
    bar [47.0, 8.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "same-section: first and total (warm)"
    x-axis ["same-section-common", "same-section-medium", "same-section-rare"]
    y-axis "ms"
    bar [96.7, 24.2, 14.4]
    bar [108.3, 29.0, 17.7]
    bar [146.3, 33.0, 14.4]
    bar [108.3, 29.0, 17.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Book filter (the 50 books with most lines; one book)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| books50-common | common | 143,004 | 143,150 | 11 ms | 9 ms | 26 ms | 9 ms | 14 ms | 26 ms | 9 ms / 2 ms / 1 ms / 15 ms | 4 ms |
| books50-medium | medium | 30,994 | 31,099 | 9 ms | 12 ms | 10 ms | 12 ms | 13 ms | 30 ms | 5 ms / 3 ms / 1 ms / 1 ms | 10 ms |
| books50-rare | rare | 42 | 42 | 5 ms | 5 ms | 5 ms | 5 ms | 8 ms | 23 ms | 4 ms / 1 ms / 0 ms / 0 ms | 4 ms |
| books1-common | common | 3,428 | 3,428 | 19 ms | 7 ms | 21 ms | 7 ms | 22 ms | 26 ms | 16 ms / 2 ms / 1 ms / 2 ms | 6 ms |

```mermaid
xychart-beta
    title "books: ours stages (warm)"
    x-axis ["books50-common", "books50-medium", "books50-rare", "books1-common"]
    y-axis "ms"
    bar [9.0, 4.6, 4.0, 15.6]
    bar [2.0, 3.3, 0.8, 2.3]
    bar [0.5, 1.4, 0.4, 0.7]
    bar [14.7, 0.6, 0.0, 2.3]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "books: first and total (warm)"
    x-axis ["books50-common", "books50-medium", "books50-rare", "books1-common"]
    y-axis "ms"
    bar [11.4, 9.3, 5.3, 18.6]
    bar [8.6, 12.0, 5.1, 6.7]
    bar [25.9, 9.9, 5.3, 20.8]
    bar [8.6, 12.0, 5.1, 6.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## A/B Fuzzy expansion: FM sidecar vs DFA walk: SEFORIM_FUZZY_PATH=fm (ours only)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy1-common-fm | common | 719,928 | n/a | 15 ms | n/a | 35 ms | n/a | 23 ms | n/a | 12 ms / 2 ms / 1 ms / 21 ms | n/a |
| fuzzy1-medium-fm | medium | 140,823 | n/a | 9 ms | n/a | 15 ms | n/a | 16 ms | n/a | 7 ms / 2 ms / 0 ms / 6 ms | n/a |
| fuzzy1-rare-fm | rare | 561 | n/a | 13 ms | n/a | 13 ms | n/a | 18 ms | n/a | 6 ms / 5 ms / 2 ms / 0 ms | n/a |
| fuzzy2-common-fm | common | 3,137,149 | n/a | 147 ms | n/a | 227 ms | n/a | 160 ms | n/a | 144 ms / 2 ms / 1 ms / 80 ms | n/a |
| fuzzy2-medium-fm | medium | 811,626 | n/a | 43 ms | n/a | 64 ms | n/a | 55 ms | n/a | 41 ms / 2 ms / 1 ms / 21 ms | n/a |
| fuzzy2-rare-fm | rare | 163,637 | n/a | 27 ms | n/a | 33 ms | n/a | 39 ms | n/a | 25 ms / 2 ms / 0 ms / 6 ms | n/a |

```mermaid
xychart-beta
    title "ab-seforim_fuzzy_path-fm: ours stages (warm)"
    x-axis ["fuzzy1-common-fm", "fuzzy1-medium-fm", "fuzzy1-rare-fm", "fuzzy2-common-fm", "fuzzy2-medium-fm", "fuzzy2-rare-fm"]
    y-axis "ms"
    bar [12.4, 7.4, 6.0, 144.3, 40.6, 24.7]
    bar [1.7, 1.5, 5.1, 1.7, 1.6, 1.6]
    bar [0.5, 0.5, 1.5, 0.7, 0.5, 0.5]
    bar [20.7, 5.7, 0.0, 80.1, 20.9, 6.1]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ab-seforim_fuzzy_path-fm: first and total (warm)"
    x-axis ["fuzzy1-common-fm", "fuzzy1-medium-fm", "fuzzy1-rare-fm", "fuzzy2-common-fm", "fuzzy2-medium-fm", "fuzzy2-rare-fm"]
    y-axis "ms"
    bar [14.6, 9.4, 12.7, 146.7, 42.8, 26.7]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    bar [35.3, 15.0, 12.7, 226.8, 64.1, 32.9]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## A/B Fuzzy expansion: FM sidecar vs DFA walk: SEFORIM_FUZZY_PATH=walk (ours only)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy1-common-walk | common | 719,928 | n/a | 15 ms | n/a | 35 ms | n/a | 22 ms | n/a | 13 ms / 2 ms / 1 ms / 20 ms | n/a |
| fuzzy1-medium-walk | medium | 140,823 | n/a | 15 ms | n/a | 29 ms | n/a | 18 ms | n/a | 13 ms / 2 ms / 0 ms / 6 ms | n/a |
| fuzzy1-rare-walk | rare | 561 | n/a | 17 ms | n/a | 17 ms | n/a | 22 ms | n/a | 10 ms / 5 ms / 1 ms / 0 ms | n/a |
| fuzzy2-common-walk | common | 3,137,149 | n/a | 171 ms | n/a | 250 ms | n/a | 196 ms | n/a | 168 ms / 2 ms / 1 ms / 78 ms | n/a |
| fuzzy2-medium-walk | medium | 811,626 | n/a | 77 ms | n/a | 98 ms | n/a | 90 ms | n/a | 74 ms / 1 ms / 1 ms / 21 ms | n/a |
| fuzzy2-rare-walk | rare | 163,637 | n/a | 60 ms | n/a | 66 ms | n/a | 69 ms | n/a | 58 ms / 2 ms / 0 ms / 6 ms | n/a |

```mermaid
xychart-beta
    title "ab-seforim_fuzzy_path-walk: ours stages (warm)"
    x-axis ["fuzzy1-common-walk", "fuzzy1-medium-walk", "fuzzy1-rare-walk", "fuzzy2-common-walk", "fuzzy2-medium-walk", "fuzzy2-rare-walk"]
    y-axis "ms"
    bar [13.0, 13.2, 9.6, 168.4, 74.3, 58.2]
    bar [1.8, 1.6, 5.4, 1.7, 1.4, 1.6]
    bar [0.5, 0.5, 1.5, 0.6, 0.7, 0.5]
    bar [19.8, 6.4, 0.0, 78.4, 21.1, 6.1]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ab-seforim_fuzzy_path-walk: first and total (warm)"
    x-axis ["fuzzy1-common-walk", "fuzzy1-medium-walk", "fuzzy1-rare-walk", "fuzzy2-common-walk", "fuzzy2-medium-walk", "fuzzy2-rare-walk"]
    y-axis "ms"
    bar [15.2, 15.2, 16.6, 170.8, 76.5, 60.3]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    bar [35.0, 28.5, 16.6, 250.5, 97.6, 66.2]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## A/B Cross-line: old pair pass (legacy) vs matching inside the phrase scorer: SEFORIM_CROSS_LINE=legacy (ours only)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| phrase-common-legacy | common | 67,751 | n/a | 25 ms | n/a | 200 ms | n/a | 30 ms | n/a | 19 ms / 4 ms / 2 ms / 175 ms | n/a |
| phrase-medium-legacy | medium | 5,083 | n/a | 24 ms | n/a | 36 ms | n/a | 29 ms | n/a | 15 ms / 6 ms / 3 ms / 13 ms | n/a |
| phrase-rare-legacy | rare | 65 | n/a | 15 ms | n/a | 15 ms | n/a | 19 ms | n/a | 13 ms / 2 ms / 1 ms / 0 ms | n/a |
| dist-ordered-common-legacy | common | 80,651 | n/a | 24 ms | n/a | 200 ms | n/a | 30 ms | n/a | 19 ms / 4 ms / 2 ms / 176 ms | n/a |
| dist-ordered-medium-legacy | medium | 10,874 | n/a | 20 ms | n/a | 36 ms | n/a | 23 ms | n/a | 14 ms / 4 ms / 2 ms / 17 ms | n/a |
| dist-ordered-rare-legacy | rare | 66 | n/a | 16 ms | n/a | 16 ms | n/a | 20 ms | n/a | 14 ms / 2 ms / 1 ms / 0 ms | n/a |
| dist-any-common-legacy | common | 95,498 | n/a | 23 ms | n/a | 242 ms | n/a | 27 ms | n/a | 18 ms / 3 ms / 1 ms / 220 ms | n/a |
| dist-any-medium-legacy | medium | 13,229 | n/a | 19 ms | n/a | 41 ms | n/a | 24 ms | n/a | 13 ms / 4 ms / 2 ms / 22 ms | n/a |
| dist-any-rare-legacy | rare | 67 | n/a | 16 ms | n/a | 16 ms | n/a | 21 ms | n/a | 14 ms / 2 ms / 1 ms / 0 ms | n/a |
| cross-line-common-legacy | common | 67,751 | n/a | 25 ms | n/a | 204 ms | n/a | 30 ms | n/a | 20 ms / 4 ms / 2 ms / 179 ms | n/a |
| cross-line-medium-legacy | medium | 5,083 | n/a | 25 ms | n/a | 38 ms | n/a | 30 ms | n/a | 16 ms / 6 ms / 3 ms / 13 ms | n/a |
| cross-line-rare-legacy | rare | 65 | n/a | 16 ms | n/a | 16 ms | n/a | 20 ms | n/a | 14 ms / 2 ms / 1 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "ab-seforim_cross_line-legacy: ours stages (warm)"
    x-axis ["phrase-common-legacy", "phrase-medium-legacy", "phrase-rare-legacy", "dist-ordered-common-legacy", "dist-ordered-medium-legacy", "dist-ordered-rare-legacy", "dist-any-common-legacy", "dist-any-medium-legacy", "dist-any-rare-legacy", "cross-line-common-legacy", "cross-line-medium-legacy", "cross-line-rare-legacy"]
    y-axis "ms"
    bar [18.8, 15.2, 12.9, 19.0, 13.5, 13.8, 17.7, 13.4, 13.8, 19.7, 16.0, 13.8]
    bar [3.8, 5.9, 1.5, 3.6, 4.2, 1.6, 3.2, 4.2, 1.6, 3.9, 6.3, 1.6]
    bar [1.8, 2.6, 0.6, 1.6, 1.8, 0.6, 1.4, 1.9, 0.7, 1.8, 2.5, 0.6]
    bar [174.7, 12.6, 0.0, 176.2, 17.4, 0.0, 219.5, 21.6, 0.0, 178.6, 13.2, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ab-seforim_cross_line-legacy: first and total (warm)"
    x-axis ["phrase-common-legacy", "phrase-medium-legacy", "phrase-rare-legacy", "dist-ordered-common-legacy", "dist-ordered-medium-legacy", "dist-ordered-rare-legacy", "dist-any-common-legacy", "dist-any-medium-legacy", "dist-any-rare-legacy", "cross-line-common-legacy", "cross-line-medium-legacy", "cross-line-rare-legacy"]
    y-axis "ms"
    bar [24.9, 23.8, 15.2, 24.2, 19.6, 16.0, 22.8, 19.5, 16.0, 25.5, 25.0, 16.0]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    bar [199.7, 36.1, 15.2, 199.8, 36.3, 16.0, 242.0, 41.0, 16.0, 204.0, 38.2, 16.0]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## A/B Cross-line: old pair pass (legacy) vs matching inside the phrase scorer: SEFORIM_CROSS_LINE=phrase (ours only)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| phrase-common-phrase | common | 67,751 | n/a | 28 ms | n/a | 281 ms | n/a | 35 ms | n/a | 22 ms / 5 ms / 1 ms / 254 ms | n/a |
| phrase-medium-phrase | medium | 5,083 | n/a | 27 ms | n/a | 61 ms | n/a | 30 ms | n/a | 18 ms / 7 ms / 2 ms / 33 ms | n/a |
| phrase-rare-phrase | rare | 65 | n/a | 14 ms | n/a | 14 ms | n/a | 18 ms | n/a | 12 ms / 1 ms / 1 ms / 0 ms | n/a |
| dist-ordered-common-phrase | common | 80,651 | n/a | 29 ms | n/a | 330 ms | n/a | 31 ms | n/a | 22 ms / 5 ms / 2 ms / 280 ms | n/a |
| dist-ordered-medium-phrase | medium | 10,874 | n/a | 21 ms | n/a | 61 ms | n/a | 28 ms | n/a | 15 ms / 5 ms / 1 ms / 41 ms | n/a |
| dist-ordered-rare-phrase | rare | 66 | n/a | 14 ms | n/a | 14 ms | n/a | 18 ms | n/a | 12 ms / 1 ms / 1 ms / 0 ms | n/a |
| dist-any-common-phrase | common | 95,498 | n/a | 24 ms | n/a | 314 ms | n/a | 28 ms | n/a | 19 ms / 3 ms / 1 ms / 290 ms | n/a |
| dist-any-medium-phrase | medium | 13,229 | n/a | 20 ms | n/a | 63 ms | n/a | 24 ms | n/a | 14 ms / 4 ms / 1 ms / 43 ms | n/a |
| dist-any-rare-phrase | rare | 67 | n/a | 15 ms | n/a | 15 ms | n/a | 19 ms | n/a | 12 ms / 2 ms / 1 ms / 0 ms | n/a |
| cross-line-common-phrase | common | 67,751 | n/a | 27 ms | n/a | 277 ms | n/a | 32 ms | n/a | 22 ms / 4 ms / 1 ms / 249 ms | n/a |
| cross-line-medium-phrase | medium | 5,083 | n/a | 27 ms | n/a | 60 ms | n/a | 30 ms | n/a | 18 ms / 8 ms / 2 ms / 33 ms | n/a |
| cross-line-rare-phrase | rare | 65 | n/a | 14 ms | n/a | 14 ms | n/a | 18 ms | n/a | 12 ms / 1 ms / 1 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "ab-seforim_cross_line-phrase: ours stages (warm)"
    x-axis ["phrase-common-phrase", "phrase-medium-phrase", "phrase-rare-phrase", "dist-ordered-common-phrase", "dist-ordered-medium-phrase", "dist-ordered-rare-phrase", "dist-any-common-phrase", "dist-any-medium-phrase", "dist-any-rare-phrase", "cross-line-common-phrase", "cross-line-medium-phrase", "cross-line-rare-phrase"]
    y-axis "ms"
    bar [22.2, 18.1, 12.1, 22.3, 14.7, 11.6, 19.5, 14.5, 12.4, 21.9, 18.3, 11.9]
    bar [5.3, 6.8, 1.4, 4.9, 4.6, 1.4, 3.4, 4.2, 1.5, 4.1, 7.5, 1.5]
    bar [1.5, 2.2, 0.6, 1.7, 1.3, 0.6, 1.2, 1.3, 0.6, 1.5, 1.7, 0.6]
    bar [253.7, 33.2, 0.0, 280.4, 41.0, 0.0, 289.6, 43.4, 0.0, 249.5, 33.2, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ab-seforim_cross_line-phrase: first and total (warm)"
    x-axis ["phrase-common-phrase", "phrase-medium-phrase", "phrase-rare-phrase", "dist-ordered-common-phrase", "dist-ordered-medium-phrase", "dist-ordered-rare-phrase", "dist-any-common-phrase", "dist-any-medium-phrase", "dist-any-rare-phrase", "cross-line-common-phrase", "cross-line-medium-phrase", "cross-line-rare-phrase"]
    y-axis "ms"
    bar [28.3, 26.6, 14.1, 28.9, 20.8, 13.7, 24.2, 20.0, 14.6, 27.4, 27.2, 14.1]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    bar [281.0, 61.4, 14.1, 329.7, 61.2, 13.7, 313.9, 62.9, 14.6, 276.8, 60.4, 14.1]
    bar [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Slower than Otzaria or over 1 second (warm)

| type | query | measure | ours | Otzaria | ours stages (engine-first / text / locate / rest) |
|---|---|---|---|---|---|
| Single word | single-common | total | 30 ms | 8 ms | 6 ms / 2 ms / 1 ms / 23 ms |
| Single word | single-medium | first | 8 ms | 4 ms | 5 ms / 2 ms / 1 ms / 5 ms |
| Single word | single-medium | total | 13 ms | 4 ms | 5 ms / 2 ms / 1 ms / 5 ms |
| Several words, AND (same line, any order and distance) | and-common | total | 18 ms | 14 ms | 7 ms / 4 ms / 2 ms / 6 ms |
| Exact phrase | phrase-common | total | 288 ms | 39 ms | 22 ms / 4 ms / 1 ms / 260 ms |
| Exact phrase | phrase-medium | total | 66 ms | 41 ms | 20 ms / 7 ms / 2 ms / 37 ms |
| Exact phrase | phrase-rare | first | 14 ms | 12 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Exact phrase | phrase-rare | total | 14 ms | 12 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, in order | dist-ordered-common | total | 285 ms | 69 ms | 21 ms / 4 ms / 1 ms / 258 ms |
| Word distance 3, in order | dist-ordered-medium | total | 58 ms | 34 ms | 14 ms / 4 ms / 1 ms / 38 ms |
| Word distance 3, in order | dist-ordered-rare | first | 15 ms | 14 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, in order | dist-ordered-rare | total | 15 ms | 14 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, any order | dist-any-common | total | 319 ms | 31 ms | 20 ms / 3 ms / 1 ms / 295 ms |
| Word distance 3, any order | dist-any-medium | first | 20 ms | 17 ms | 15 ms / 4 ms / 1 ms / 45 ms |
| Word distance 3, any order | dist-any-medium | total | 65 ms | 17 ms | 15 ms / 4 ms / 1 ms / 45 ms |
| Word distance 3, any order | dist-any-rare | first | 14 ms | 9 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, any order | dist-any-rare | total | 14 ms | 9 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Prefix wildcard (word + any letters after) | prefix-common | first | 26 ms | 11 ms | 24 ms / 2 ms / 1 ms / 37 ms |
| Prefix wildcard (word + any letters after) | prefix-common | total | 62 ms | 11 ms | 24 ms / 2 ms / 1 ms / 37 ms |
| Prefix wildcard (word + any letters after) | prefix-medium | first | 7 ms | 5 ms | 5 ms / 2 ms / 1 ms / 4 ms |
| Prefix wildcard (word + any letters after) | prefix-medium | total | 11 ms | 5 ms | 5 ms / 2 ms / 1 ms / 4 ms |
| Suffix / leading-* (any letters before + word) | suffix-common | first | 42 ms | 25 ms | 39 ms / 2 ms / 1 ms / 44 ms |
| Suffix / leading-* (any letters before + word) | suffix-common | total | 85 ms | 25 ms | 39 ms / 2 ms / 1 ms / 44 ms |
| Suffix / leading-* (any letters before + word) | suffix-medium | first | 8 ms | 7 ms | 6 ms / 1 ms / 0 ms / 6 ms |
| Suffix / leading-* (any letters before + word) | suffix-medium | total | 14 ms | 7 ms | 6 ms / 1 ms / 0 ms / 6 ms |
| Infix (part of a word) | infix-common | first | 52 ms | 39 ms | 49 ms / 2 ms / 1 ms / 69 ms |
| Infix (part of a word) | infix-common | total | 120 ms | 39 ms | 49 ms / 2 ms / 1 ms / 69 ms |
| Infix (part of a word) | infix-medium | first | 9 ms | 7 ms | 7 ms / 2 ms / 0 ms / 6 ms |
| Infix (part of a word) | infix-medium | total | 15 ms | 7 ms | 7 ms / 2 ms / 0 ms / 6 ms |
| Fuzzy, distance 1 | fuzzy1-common | total | 35 ms | 14 ms | 12 ms / 2 ms / 1 ms / 20 ms |
| Fuzzy, distance 1 | fuzzy1-medium | total | 15 ms | 10 ms | 7 ms / 1 ms / 0 ms / 6 ms |
| Fuzzy, distance 2 | fuzzy2-common | first | 139 ms | 58 ms | 137 ms / 2 ms / 1 ms / 80 ms |
| Fuzzy, distance 2 | fuzzy2-common | total | 221 ms | 58 ms | 137 ms / 2 ms / 1 ms / 80 ms |
| Fuzzy, distance 2 | fuzzy2-medium | total | 65 ms | 62 ms | 41 ms / 2 ms / 1 ms / 22 ms |
| Vocalized query, nikud ignored | nikud-free-common | total | 30 ms | 8 ms | 6 ms / 2 ms / 1 ms / 22 ms |
| Vocalized query, nikud ignored | nikud-free-medium | first | 7 ms | 5 ms | 5 ms / 2 ms / 0 ms / 5 ms |
| Vocalized query, nikud ignored | nikud-free-medium | total | 11 ms | 5 ms | 5 ms / 2 ms / 0 ms / 5 ms |
| Vocalized query, nikud required | nikud-req-common | first | 6 ms | 4 ms | 4 ms / 1 ms / 0 ms / 2 ms |
| Vocalized query, nikud required | nikud-req-common | total | 8 ms | 4 ms | 4 ms / 1 ms / 0 ms / 2 ms |
| Vocalized query, nikud required | nikud-req-medium | first | 7 ms | 5 ms | 4 ms / 2 ms / 1 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-medium | total | 7 ms | 5 ms | 4 ms / 2 ms / 1 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-rare | first | 5 ms | 3 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-rare | total | 5 ms | 3 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Grammatical prefixes + suffixes | grammar-common | first | 28 ms | 13 ms | 25 ms / 2 ms / 1 ms / 20 ms |
| Grammatical prefixes + suffixes | grammar-common | total | 48 ms | 13 ms | 25 ms / 2 ms / 1 ms / 20 ms |
| Grammatical prefixes + suffixes | grammar-medium | first | 26 ms | 6 ms | 24 ms / 2 ms / 1 ms / 6 ms |
| Grammatical prefixes + suffixes | grammar-medium | total | 32 ms | 6 ms | 24 ms / 2 ms / 1 ms / 6 ms |
| Grammatical prefixes + suffixes | grammar-rare | first | 27 ms | 17 ms | 20 ms / 6 ms / 2 ms / 0 ms |
| Grammatical prefixes + suffixes | grammar-rare | total | 27 ms | 17 ms | 20 ms / 6 ms / 2 ms / 0 ms |
| Full / defective spelling | ktiv-common | total | 15 ms | 9 ms | 5 ms / 3 ms / 1 ms / 7 ms |
| Full / defective spelling | ktiv-medium | first | 7 ms | 5 ms | 5 ms / 2 ms / 1 ms / 5 ms |
| Full / defective spelling | ktiv-medium | total | 11 ms | 5 ms | 5 ms / 2 ms / 1 ms / 5 ms |
| Negative word | negative-common | total | 35 ms | 11 ms | 7 ms / 2 ms / 1 ms / 26 ms |
| Negative word | negative-medium | first | 7 ms | 6 ms | 5 ms / 2 ms / 0 ms / 4 ms |
| Negative word | negative-medium | total | 12 ms | 6 ms | 5 ms / 2 ms / 0 ms / 4 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-common | total | 290 ms | 39 ms | 23 ms / 4 ms / 2 ms / 262 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-medium | total | 63 ms | 40 ms | 18 ms / 6 ms / 2 ms / 36 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-rare | first | 14 ms | 14 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-rare | total | 14 ms | 14 ms | 12 ms / 2 ms / 1 ms / 0 ms |
| Same section | same-section-common | total | 146 ms | 108 ms | 91 ms / 3 ms / 2 ms / 47 ms |
| Same section | same-section-medium | total | 33 ms | 29 ms | 22 ms / 1 ms / 1 ms / 9 ms |
| Book filter (the 50 books with most lines; one book) | books50-common | first | 11 ms | 9 ms | 9 ms / 2 ms / 1 ms / 15 ms |
| Book filter (the 50 books with most lines; one book) | books50-common | total | 26 ms | 9 ms | 9 ms / 2 ms / 1 ms / 15 ms |
| Book filter (the 50 books with most lines; one book) | books50-rare | first | 5 ms | 5 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Book filter (the 50 books with most lines; one book) | books50-rare | total | 5 ms | 5 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Book filter (the 50 books with most lines; one book) | books1-common | first | 19 ms | 7 ms | 16 ms / 2 ms / 1 ms / 2 ms |
| Book filter (the 50 books with most lines; one book) | books1-common | total | 21 ms | 7 ms | 16 ms / 2 ms / 1 ms / 2 ms |

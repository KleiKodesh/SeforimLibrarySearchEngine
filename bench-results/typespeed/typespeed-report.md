# Search speed per search type: ours vs Otzaria

Ours: ours-marks (positions + keep marks); Otzaria: search_engine 5babbce; 5 warm runs after one cold run; machine: OS: windows (MINGW64_NT-10.0-26100 3.6.10-5a1665c8.x86_64), arch: x86_64;CPU: AMD EPYC 9V45 96-Core Processor                , cores 4, RAM 16 GB;; commit fca3b1bc1b, run 46318369033.

first = first page (256 hits with snippets) in hand; total = every hit known. Ours: engine-first + text + locate = first, + rest = total. Otzaria: one call returns the page and the exact total, so first = total; page cache cleared before each run (`cached` = repeat served with the cache on). Cold = first search in a fresh process; warm = median of the warm runs. Units: ms below one second, minutes otherwise.

## Single word

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| single-common | common | 826,951 | 823,190 | 13 ms | 8 ms | 34 ms | 8 ms | 24 ms | 25 ms | 6 ms / 6 ms / 1 ms / 22 ms | 3 ms |
| single-medium | medium | 121,449 | 120,855 | 12 ms | 4 ms | 15 ms | 4 ms | 13 ms | 23 ms | 5 ms / 7 ms / 1 ms / 2 ms | 3 ms |
| single-rare | rare | 284 | 284 | 15 ms | 16 ms | 15 ms | 16 ms | 19 ms | 40 ms | 4 ms / 9 ms / 2 ms / 0 ms | 17 ms |

```mermaid
xychart-beta
    title "single: ours stages (warm)"
    x-axis ["single-common", "single-medium", "single-rare"]
    y-axis "ms"
    bar [5.8, 4.5, 4.0]
    bar [5.9, 7.4, 9.2]
    bar [0.6, 0.6, 1.5]
    bar [21.8, 2.3, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "single: first and total (warm)"
    x-axis ["single-common", "single-medium", "single-rare"]
    y-axis "ms"
    bar [12.6, 12.3, 14.7]
    bar [8.0, 4.2, 15.9]
    bar [34.2, 14.6, 14.7]
    bar [8.0, 4.2, 15.9]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Several words, AND (same line, any order and distance)

Otzaria: advanced, scope SameParagraph (all words in one line, any order / distance).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| and-common | common | 155,393 | 156,173 | 15 ms | 14 ms | 21 ms | 14 ms | 22 ms | 32 ms | 7 ms / 8 ms / 1 ms / 5 ms | 8 ms |
| and-medium | medium | 24,732 | 24,747 | 13 ms | 10 ms | 13 ms | 10 ms | 17 ms | 31 ms | 5 ms / 7 ms / 1 ms / 0 ms | 8 ms |
| and-rare | rare | 162 | 162 | 11 ms | 13 ms | 11 ms | 13 ms | 15 ms | 36 ms | 4 ms / 6 ms / 1 ms / 0 ms | 12 ms |

```mermaid
xychart-beta
    title "and: ours stages (warm)"
    x-axis ["and-common", "and-medium", "and-rare"]
    y-axis "ms"
    bar [6.5, 4.8, 4.4]
    bar [7.7, 7.3, 6.2]
    bar [1.4, 1.0, 1.1]
    bar [5.1, 0.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "and: first and total (warm)"
    x-axis ["and-common", "and-medium", "and-rare"]
    y-axis "ms"
    bar [15.5, 13.0, 11.5]
    bar [13.5, 9.9, 12.7]
    bar [20.6, 13.5, 11.5]
    bar [13.5, 9.9, 12.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Exact phrase

Otzaria: exact mode with several words (adjacent, in order; may continue onto the next line), ours: quoted phrase + cross_line.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| phrase-common | common | 67,751 | 67,613 | 29 ms | 38 ms | 197 ms | 38 ms | 36 ms | 59 ms | 19 ms / 8 ms / 2 ms / 168 ms | 15 ms |
| phrase-medium | medium | 5,083 | 5,069 | 28 ms | 39 ms | 37 ms | 39 ms | 31 ms | 60 ms | 15 ms / 11 ms / 2 ms / 9 ms | 32 ms |
| phrase-rare | rare | 65 | 65 | 16 ms | 11 ms | 16 ms | 11 ms | 21 ms | 31 ms | 13 ms / 2 ms / 1 ms / 0 ms | 9 ms |

```mermaid
xychart-beta
    title "phrase: ours stages (warm)"
    x-axis ["phrase-common", "phrase-medium", "phrase-rare"]
    y-axis "ms"
    bar [19.2, 15.2, 12.6]
    bar [8.1, 10.6, 2.3]
    bar [1.9, 2.2, 0.6]
    bar [167.9, 9.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "phrase: first and total (warm)"
    x-axis ["phrase-common", "phrase-medium", "phrase-rare"]
    y-axis "ms"
    bar [29.0, 27.8, 15.7]
    bar [38.2, 39.3, 11.4]
    bar [196.9, 37.2, 15.7]
    bar [38.2, 39.3, 11.4]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Word distance 3, in order

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| dist-ordered-common | common | 80,651 | 80,472 | 31 ms | 68 ms | 197 ms | 68 ms | 36 ms | 91 ms | 22 ms / 8 ms / 2 ms / 165 ms | 13 ms |
| dist-ordered-medium | medium | 10,874 | 10,836 | 23 ms | 32 ms | 36 ms | 32 ms | 27 ms | 53 ms | 13 ms / 9 ms / 2 ms / 13 ms | 18 ms |
| dist-ordered-rare | rare | 66 | 66 | 15 ms | 14 ms | 15 ms | 14 ms | 21 ms | 34 ms | 13 ms / 2 ms / 1 ms / 0 ms | 10 ms |

```mermaid
xychart-beta
    title "dist-ordered: ours stages (warm)"
    x-axis ["dist-ordered-common", "dist-ordered-medium", "dist-ordered-rare"]
    y-axis "ms"
    bar [21.8, 12.8, 12.5]
    bar [7.8, 8.7, 2.3]
    bar [1.6, 1.7, 0.5]
    bar [165.0, 12.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "dist-ordered: first and total (warm)"
    x-axis ["dist-ordered-common", "dist-ordered-medium", "dist-ordered-rare"]
    y-axis "ms"
    bar [31.1, 23.2, 15.3]
    bar [67.9, 31.9, 13.6]
    bar [196.7, 35.9, 15.3]
    bar [67.9, 31.9, 13.6]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Word distance 3, any order

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| dist-any-common | common | 95,498 | 94,338 | 26 ms | 31 ms | 231 ms | 31 ms | 31 ms | 48 ms | 18 ms / 7 ms / 1 ms / 205 ms | 8 ms |
| dist-any-medium | medium | 13,229 | 12,996 | 23 ms | 16 ms | 41 ms | 16 ms | 27 ms | 36 ms | 13 ms / 9 ms / 2 ms / 18 ms | 11 ms |
| dist-any-rare | rare | 67 | 66 | 17 ms | 7 ms | 17 ms | 7 ms | 21 ms | 26 ms | 13 ms / 3 ms / 1 ms / 0 ms | 6 ms |

```mermaid
xychart-beta
    title "dist-any: ours stages (warm)"
    x-axis ["dist-any-common", "dist-any-medium", "dist-any-rare"]
    y-axis "ms"
    bar [17.6, 13.2, 13.4]
    bar [7.2, 8.5, 2.5]
    bar [1.3, 1.6, 0.6]
    bar [205.4, 17.9, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "dist-any: first and total (warm)"
    x-axis ["dist-any-common", "dist-any-medium", "dist-any-rare"]
    y-axis "ms"
    bar [26.2, 23.2, 16.5]
    bar [30.9, 16.2, 7.3]
    bar [230.6, 41.3, 16.5]
    bar [30.9, 16.2, 7.3]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Prefix wildcard (word + any letters after)

Both engines: the Otzaria option (ours `advanced_suffixes`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| prefix-common | common | 1,269,664 | 1,262,012 | 16 ms | 12 ms | 53 ms | 12 ms | 19 ms | 31 ms | 9 ms / 6 ms / 1 ms / 37 ms | 4 ms |
| prefix-medium | medium | 121,908 | 121,311 | 11 ms | 5 ms | 13 ms | 5 ms | 13 ms | 23 ms | 5 ms / 5 ms / 0 ms / 2 ms | 3 ms |
| prefix-rare | rare | 293 | 293 | 16 ms | 17 ms | 16 ms | 17 ms | 19 ms | 42 ms | 4 ms / 10 ms / 2 ms / 0 ms | 17 ms |

```mermaid
xychart-beta
    title "prefix: ours stages (warm)"
    x-axis ["prefix-common", "prefix-medium", "prefix-rare"]
    y-axis "ms"
    bar [9.2, 4.6, 4.0]
    bar [5.9, 5.5, 9.6]
    bar [0.6, 0.5, 1.7]
    bar [36.5, 2.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "prefix: first and total (warm)"
    x-axis ["prefix-common", "prefix-medium", "prefix-rare"]
    y-axis "ms"
    bar [15.7, 10.8, 15.6]
    bar [11.5, 4.7, 17.2]
    bar [52.6, 13.2, 15.6]
    bar [11.5, 4.7, 17.2]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Prefix wildcard (word + any letters after), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| prefix-syntax-common | common | 1,269,123 | n/a | 16 ms | n/a | 53 ms | n/a | 20 ms | n/a | 9 ms / 6 ms / 1 ms / 37 ms | n/a |
| prefix-syntax-medium | medium | 121,739 | n/a | 10 ms | n/a | 12 ms | n/a | 13 ms | n/a | 4 ms / 5 ms / 0 ms / 2 ms | n/a |
| prefix-syntax-rare | rare | 291 | n/a | 15 ms | n/a | 15 ms | n/a | 19 ms | n/a | 4 ms / 9 ms / 2 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "prefix-syntax: ours stages (warm)"
    x-axis ["prefix-syntax-common", "prefix-syntax-medium", "prefix-syntax-rare"]
    y-axis "ms"
    bar [8.9, 4.4, 3.9]
    bar [5.9, 5.4, 9.3]
    bar [0.5, 0.5, 1.6]
    bar [37.1, 2.3, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "prefix-syntax: first and total (warm)"
    x-axis ["prefix-syntax-common", "prefix-syntax-medium", "prefix-syntax-rare"]
    y-axis "ms"
    bar [15.8, 10.2, 14.9]
    bar [0.0, 0.0, 0.0]
    bar [53.0, 12.4, 14.9]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Suffix / leading-* (any letters before + word)

Both engines: the Otzaria option (ours `advanced_prefixes`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| suffix-common | common | 1,710,553 | 1,694,123 | 0.02 min | 22 ms | 0.02 min | 22 ms | 0.02 min | 63 ms | 0.02 min / 6 ms / 1 ms / 51 ms | 6 ms |
| suffix-medium | medium | 130,057 | 129,360 | 303 ms | 5 ms | 307 ms | 5 ms | 307 ms | 51 ms | 297 ms / 6 ms / 0 ms / 4 ms | 2 ms |
| suffix-rare | rare | 439 | 439 | 266 ms | 18 ms | 266 ms | 18 ms | 268 ms | 68 ms | 254 ms / 10 ms / 2 ms / 0 ms | 16 ms |

```mermaid
xychart-beta
    title "suffix: ours stages (warm)"
    x-axis ["suffix-common", "suffix-medium", "suffix-rare"]
    y-axis "ms"
    bar [1217.7, 296.6, 253.9]
    bar [6.1, 5.8, 10.1]
    bar [0.5, 0.5, 2.1]
    bar [50.6, 3.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "suffix: first and total (warm)"
    x-axis ["suffix-common", "suffix-medium", "suffix-rare"]
    y-axis "ms"
    bar [1223.9, 303.0, 266.2]
    bar [21.7, 4.9, 18.4]
    bar [1272.3, 306.7, 266.2]
    bar [21.7, 4.9, 18.4]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Suffix / leading-* (any letters before + word), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| suffix-syntax-common | common | 1,705,120 | n/a | 29 ms | n/a | 78 ms | n/a | 37 ms | n/a | 21 ms / 6 ms / 1 ms / 51 ms | n/a |
| suffix-syntax-medium | medium | 129,847 | n/a | 11 ms | n/a | 14 ms | n/a | 17 ms | n/a | 6 ms / 5 ms / 0 ms / 2 ms | n/a |
| suffix-syntax-rare | rare | 437 | n/a | 15 ms | n/a | 15 ms | n/a | 20 ms | n/a | 4 ms / 9 ms / 2 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "suffix-syntax: ours stages (warm)"
    x-axis ["suffix-syntax-common", "suffix-syntax-medium", "suffix-syntax-rare"]
    y-axis "ms"
    bar [20.9, 5.6, 4.3]
    bar [6.4, 5.3, 9.3]
    bar [0.6, 0.4, 1.7]
    bar [50.8, 2.2, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "suffix-syntax: first and total (warm)"
    x-axis ["suffix-syntax-common", "suffix-syntax-medium", "suffix-syntax-rare"]
    y-axis "ms"
    bar [29.0, 11.5, 15.4]
    bar [0.0, 0.0, 0.0]
    bar [78.0, 13.6, 15.4]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Infix (part of a word)

Both engines: the Otzaria option (ours `part_of_word`).

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| infix-common | common | 2,207,335 | 2,200,094 | 289 ms | 36 ms | 359 ms | 36 ms | 300 ms | 77 ms | 282 ms / 6 ms / 1 ms / 71 ms | 12 ms |
| infix-medium | medium | 130,554 | 129,855 | 77 ms | 5 ms | 81 ms | 5 ms | 86 ms | 37 ms | 71 ms / 6 ms / 0 ms / 4 ms | 2 ms |
| infix-rare | rare | 452 | 452 | 72 ms | 15 ms | 72 ms | 15 ms | 78 ms | 46 ms | 62 ms / 9 ms / 2 ms / 0 ms | 14 ms |

```mermaid
xychart-beta
    title "infix: ours stages (warm)"
    x-axis ["infix-common", "infix-medium", "infix-rare"]
    y-axis "ms"
    bar [282.3, 71.0, 61.8]
    bar [5.7, 5.6, 9.1]
    bar [0.5, 0.5, 1.6]
    bar [71.3, 3.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "infix: first and total (warm)"
    x-axis ["infix-common", "infix-medium", "infix-rare"]
    y-axis "ms"
    bar [289.2, 77.1, 72.3]
    bar [35.6, 5.0, 14.6]
    bar [359.1, 80.9, 72.3]
    bar [35.6, 5.0, 14.6]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Infix (part of a word), FtsLib syntax (ours only)

Ours only: FtsLib wildcard syntax (budgets, cap 2000); Otzaria has no wildcard syntax.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| infix-syntax-common | common | 2,207,578 | n/a | 56 ms | n/a | 129 ms | n/a | 73 ms | n/a | 50 ms / 6 ms / 1 ms / 73 ms | n/a |
| infix-syntax-medium | medium | 130,409 | n/a | 12 ms | n/a | 15 ms | n/a | 18 ms | n/a | 6 ms / 5 ms / 0 ms / 3 ms | n/a |
| infix-syntax-rare | rare | 450 | n/a | 14 ms | n/a | 14 ms | n/a | 19 ms | n/a | 4 ms / 9 ms / 1 ms / 0 ms | n/a |

```mermaid
xychart-beta
    title "infix-syntax: ours stages (warm)"
    x-axis ["infix-syntax-common", "infix-syntax-medium", "infix-syntax-rare"]
    y-axis "ms"
    bar [49.6, 5.7, 4.3]
    bar [6.2, 5.3, 8.6]
    bar [0.5, 0.5, 1.4]
    bar [72.9, 3.5, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "infix-syntax: first and total (warm)"
    x-axis ["infix-syntax-common", "infix-syntax-medium", "infix-syntax-rare"]
    y-axis "ms"
    bar [56.2, 11.6, 14.4]
    bar [0.0, 0.0, 0.0]
    bar [128.8, 15.0, 14.4]
    bar [0.0, 0.0, 0.0]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Fuzzy, distance 1

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy1-common | common | 719,928 | 713,128 | 18 ms | 13 ms | 37 ms | 13 ms | 27 ms | 37 ms | 12 ms / 6 ms / 1 ms / 19 ms | 7 ms |
| fuzzy1-medium | medium | 140,823 | 140,101 | 13 ms | 10 ms | 17 ms | 10 ms | 20 ms | 32 ms | 7 ms / 5 ms / 0 ms / 4 ms | 7 ms |
| fuzzy1-rare | rare | 561 | 561 | 16 ms | 18 ms | 16 ms | 18 ms | 22 ms | 44 ms | 6 ms / 9 ms / 1 ms / 0 ms | 21 ms |

```mermaid
xychart-beta
    title "fuzzy1: ours stages (warm)"
    x-axis ["fuzzy1-common", "fuzzy1-medium", "fuzzy1-rare"]
    y-axis "ms"
    bar [12.3, 7.5, 5.6]
    bar [5.9, 5.4, 8.7]
    bar [0.5, 0.5, 1.4]
    bar [18.9, 3.7, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "fuzzy1: first and total (warm)"
    x-axis ["fuzzy1-common", "fuzzy1-medium", "fuzzy1-rare"]
    y-axis "ms"
    bar [18.5, 13.2, 15.6]
    bar [12.7, 9.5, 17.8]
    bar [37.4, 16.8, 15.6]
    bar [12.7, 9.5, 17.8]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Fuzzy, distance 2

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fuzzy2-common | common | 3,137,149 | 3,278,289 | 148 ms | 60 ms | 236 ms | 60 ms | 173 ms | 97 ms | 140 ms / 7 ms / 1 ms / 87 ms | 17 ms |
| fuzzy2-medium | medium | 811,626 | 806,013 | 50 ms | 66 ms | 71 ms | 66 ms | 62 ms | 92 ms | 43 ms / 6 ms / 1 ms / 21 ms | 35 ms |
| fuzzy2-rare | rare | 163,637 | 162,500 | 30 ms | 48 ms | 35 ms | 48 ms | 41 ms | 76 ms | 24 ms / 6 ms / 0 ms / 5 ms | 34 ms |

```mermaid
xychart-beta
    title "fuzzy2: ours stages (warm)"
    x-axis ["fuzzy2-common", "fuzzy2-medium", "fuzzy2-rare"]
    y-axis "ms"
    bar [140.4, 42.8, 23.7]
    bar [6.5, 6.4, 5.6]
    bar [0.7, 0.6, 0.5]
    bar [87.2, 21.3, 5.1]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "fuzzy2: first and total (warm)"
    x-axis ["fuzzy2-common", "fuzzy2-medium", "fuzzy2-rare"]
    y-axis "ms"
    bar [147.7, 49.9, 29.6]
    bar [59.9, 66.0, 47.5]
    bar [235.7, 70.7, 35.0]
    bar [59.9, 66.0, 47.5]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Vocalized query, nikud ignored

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| nikud-free-common | common | 826,951 | 823,190 | 13 ms | 10 ms | 38 ms | 10 ms | 15 ms | 25 ms | 6 ms / 6 ms / 1 ms / 25 ms | 3 ms |
| nikud-free-medium | medium | 121,449 | 120,855 | 10 ms | 5 ms | 13 ms | 5 ms | 14 ms | 23 ms | 4 ms / 5 ms / 1 ms / 2 ms | 3 ms |
| nikud-free-rare | rare | 284 | 284 | 15 ms | 18 ms | 15 ms | 18 ms | 19 ms | 42 ms | 4 ms / 9 ms / 2 ms / 0 ms | 17 ms |

```mermaid
xychart-beta
    title "nikud-free: ours stages (warm)"
    x-axis ["nikud-free-common", "nikud-free-medium", "nikud-free-rare"]
    y-axis "ms"
    bar [6.1, 4.3, 4.1]
    bar [6.0, 5.5, 9.4]
    bar [0.5, 0.5, 1.6]
    bar [25.3, 2.4, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "nikud-free: first and total (warm)"
    x-axis ["nikud-free-common", "nikud-free-medium", "nikud-free-rare"]
    y-axis "ms"
    bar [12.6, 10.3, 15.1]
    bar [10.3, 4.6, 17.9]
    bar [37.8, 12.6, 15.1]
    bar [10.3, 4.6, 17.9]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Vocalized query, nikud required

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| nikud-req-common | common | 76,168 | 76,090 | 11 ms | 4 ms | 12 ms | 4 ms | 14 ms | 22 ms | 5 ms / 6 ms / 0 ms / 2 ms | 3 ms |
| nikud-req-medium | medium | 10,262 | 10,253 | 10 ms | 6 ms | 10 ms | 6 ms | 14 ms | 24 ms | 4 ms / 6 ms / 1 ms / 0 ms | 4 ms |
| nikud-req-rare | rare | 32 | 32 | 6 ms | 4 ms | 6 ms | 4 ms | 9 ms | 22 ms | 4 ms / 1 ms / 0 ms / 0 ms | 3 ms |

```mermaid
xychart-beta
    title "nikud-req: ours stages (warm)"
    x-axis ["nikud-req-common", "nikud-req-medium", "nikud-req-rare"]
    y-axis "ms"
    bar [4.5, 3.8, 4.1]
    bar [5.5, 5.6, 1.2]
    bar [0.5, 0.5, 0.3]
    bar [1.9, 0.2, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "nikud-req: first and total (warm)"
    x-axis ["nikud-req-common", "nikud-req-medium", "nikud-req-rare"]
    y-axis "ms"
    bar [10.5, 9.9, 5.5]
    bar [4.2, 6.0, 3.5]
    bar [12.3, 10.1, 5.5]
    bar [4.2, 6.0, 3.5]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Grammatical prefixes + suffixes

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| grammar-common | common | 648,523 | 642,323 | 33 ms | 13 ms | 52 ms | 13 ms | 39 ms | 37 ms | 26 ms / 6 ms / 1 ms / 19 ms | 6 ms |
| grammar-medium | medium | 130,492 | 129,795 | 30 ms | 5 ms | 34 ms | 5 ms | 34 ms | 27 ms | 23 ms / 6 ms / 1 ms / 4 ms | 2 ms |
| grammar-rare | rare | 446 | 446 | 31 ms | 17 ms | 31 ms | 17 ms | 35 ms | 45 ms | 19 ms / 10 ms / 2 ms / 0 ms | 16 ms |

```mermaid
xychart-beta
    title "grammar: ours stages (warm)"
    x-axis ["grammar-common", "grammar-medium", "grammar-rare"]
    y-axis "ms"
    bar [25.6, 23.0, 19.4]
    bar [6.4, 6.0, 9.8]
    bar [0.8, 0.5, 1.7]
    bar [19.2, 3.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "grammar: first and total (warm)"
    x-axis ["grammar-common", "grammar-medium", "grammar-rare"]
    y-axis "ms"
    bar [32.8, 30.1, 31.0]
    bar [12.9, 5.1, 17.4]
    bar [52.0, 33.9, 31.0]
    bar [12.9, 5.1, 17.4]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Full / defective spelling

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| ktiv-common | common | 258,382 | 256,771 | 13 ms | 10 ms | 18 ms | 10 ms | 17 ms | 28 ms | 5 ms / 7 ms / 1 ms / 5 ms | 6 ms |
| ktiv-medium | medium | 121,485 | 120,891 | 12 ms | 5 ms | 14 ms | 5 ms | 15 ms | 24 ms | 5 ms / 6 ms / 1 ms / 3 ms | 3 ms |
| ktiv-rare | rare | 293 | 293 | 16 ms | 19 ms | 16 ms | 19 ms | 20 ms | 44 ms | 5 ms / 10 ms / 2 ms / 0 ms | 18 ms |

```mermaid
xychart-beta
    title "ktiv: ours stages (warm)"
    x-axis ["ktiv-common", "ktiv-medium", "ktiv-rare"]
    y-axis "ms"
    bar [5.1, 4.8, 4.5]
    bar [7.3, 6.1, 10.1]
    bar [1.0, 0.6, 1.7]
    bar [5.2, 2.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "ktiv: first and total (warm)"
    x-axis ["ktiv-common", "ktiv-medium", "ktiv-rare"]
    y-axis "ms"
    bar [13.3, 11.7, 16.2]
    bar [9.5, 5.0, 18.7]
    bar [18.4, 14.3, 16.2]
    bar [9.5, 5.0, 18.7]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Negative word

Otzaria: advanced, distance 0 for the negative word (the driver passes the distance to both); ours: exclude, default rule.

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| negative-common | common | 671,558 | 667,017 | 13 ms | 14 ms | 36 ms | 14 ms | 17 ms | 29 ms | 6 ms / 6 ms / 1 ms / 23 ms | 2 ms |
| negative-medium | medium | 96,717 | 96,107 | 11 ms | 5 ms | 14 ms | 5 ms | 14 ms | 24 ms | 5 ms / 6 ms / 0 ms / 2 ms | 3 ms |
| negative-rare | rare | 122 | 122 | 10 ms | 9 ms | 10 ms | 9 ms | 13 ms | 30 ms | 4 ms / 4 ms / 1 ms / 0 ms | 8 ms |

```mermaid
xychart-beta
    title "negative: ours stages (warm)"
    x-axis ["negative-common", "negative-medium", "negative-rare"]
    y-axis "ms"
    bar [6.5, 4.8, 4.4]
    bar [5.9, 5.9, 4.2]
    bar [0.6, 0.5, 0.8]
    bar [22.6, 2.3, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "negative: first and total (warm)"
    x-axis ["negative-common", "negative-medium", "negative-rare"]
    y-axis "ms"
    bar [13.0, 11.2, 9.6]
    bar [14.1, 5.3, 9.1]
    bar [36.4, 13.8, 9.6]
    bar [14.1, 5.3, 9.1]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Cross-line (adjacent words, may continue onto the next line)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| cross-line-common | common | 67,751 | 67,613 | 30 ms | 39 ms | 205 ms | 39 ms | 36 ms | 61 ms | 20 ms / 9 ms / 2 ms / 174 ms | 16 ms |
| cross-line-medium | medium | 5,083 | 5,069 | 30 ms | 38 ms | 40 ms | 38 ms | 39 ms | 60 ms | 16 ms / 11 ms / 2 ms / 10 ms | 33 ms |
| cross-line-rare | rare | 65 | 65 | 16 ms | 12 ms | 16 ms | 12 ms | 20 ms | 34 ms | 13 ms / 2 ms / 1 ms / 0 ms | 9 ms |

```mermaid
xychart-beta
    title "cross-line: ours stages (warm)"
    x-axis ["cross-line-common", "cross-line-medium", "cross-line-rare"]
    y-axis "ms"
    bar [19.7, 16.2, 12.8]
    bar [8.5, 11.1, 2.4]
    bar [2.0, 2.5, 0.6]
    bar [173.6, 9.6, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "cross-line: first and total (warm)"
    x-axis ["cross-line-common", "cross-line-medium", "cross-line-rare"]
    y-axis "ms"
    bar [30.4, 30.1, 15.8]
    bar [39.2, 38.5, 12.5]
    bar [205.4, 39.5, 15.8]
    bar [39.2, 38.5, 12.5]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Same section

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| same-section-common | common | 466,392 | 474,958 | 153 ms | 97 ms | 161 ms | 97 ms | 185 ms | 112 ms | 142 ms / 8 ms / 2 ms / 9 ms | 80 ms |
| same-section-medium | medium | 76,500 | 78,586 | 45 ms | 29 ms | 46 ms | 29 ms | 54 ms | 47 ms | 38 ms / 6 ms / 0 ms / 2 ms | 22 ms |
| same-section-rare | rare | 267 | 272 | 18 ms | 19 ms | 18 ms | 19 ms | 24 ms | 43 ms | 8 ms / 9 ms / 1 ms / 0 ms | 18 ms |

```mermaid
xychart-beta
    title "same-section: ours stages (warm)"
    x-axis ["same-section-common", "same-section-medium", "same-section-rare"]
    y-axis "ms"
    bar [142.3, 38.3, 8.1]
    bar [8.1, 5.8, 8.8]
    bar [1.6, 0.4, 1.4]
    bar [9.0, 1.8, 0.0]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "same-section: first and total (warm)"
    x-axis ["same-section-common", "same-section-medium", "same-section-rare"]
    y-axis "ms"
    bar [152.7, 44.6, 18.5]
    bar [97.4, 29.1, 18.6]
    bar [161.3, 46.4, 18.5]
    bar [97.4, 29.1, 18.6]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Book filter (the 50 books with most lines; one book)

| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm (engine-first / text / locate / rest) | Otzaria cached |
|---|---|---|---|---|---|---|---|---|---|---|---|
| books50-common | common | 143,004 | 143,150 | 16 ms | 9 ms | 30 ms | 9 ms | 19 ms | 30 ms | 10 ms / 6 ms / 1 ms / 13 ms | 4 ms |
| books50-medium | medium | 30,994 | 31,099 | 14 ms | 12 ms | 14 ms | 12 ms | 17 ms | 31 ms | 5 ms / 8 ms / 1 ms / 1 ms | 10 ms |
| books50-rare | rare | 42 | 42 | 7 ms | 5 ms | 7 ms | 5 ms | 9 ms | 23 ms | 5 ms / 2 ms / 0 ms / 0 ms | 3 ms |
| books1-common | common | 3,428 | 3,428 | 25 ms | 6 ms | 25 ms | 6 ms | 29 ms | 25 ms | 18 ms / 7 ms / 1 ms / 0 ms | 6 ms |

```mermaid
xychart-beta
    title "books: ours stages (warm)"
    x-axis ["books50-common", "books50-medium", "books50-rare", "books1-common"]
    y-axis "ms"
    bar [9.7, 4.9, 4.7, 17.6]
    bar [6.1, 7.8, 1.5, 6.9]
    bar [0.5, 1.0, 0.4, 0.7]
    bar [13.0, 0.6, 0.0, 0.1]
```

_Bars in order: bar 1 = engine-first / bar 2 = text / bar 3 = locate / bar 4 = rest._

```mermaid
xychart-beta
    title "books: first and total (warm)"
    x-axis ["books50-common", "books50-medium", "books50-rare", "books1-common"]
    y-axis "ms"
    bar [16.3, 13.6, 6.6, 25.1]
    bar [8.7, 12.1, 5.3, 6.1]
    bar [29.9, 14.2, 6.6, 25.2]
    bar [8.7, 12.1, 5.3, 6.1]
```

_Bars in order: bar 1 = ours first / bar 2 = Otzaria first / bar 3 = ours total / bar 4 = Otzaria total._

## Slower than Otzaria or over 1 second (warm)

| type | query | measure | ours | Otzaria | ours stages (engine-first / text / locate / rest) |
|---|---|---|---|---|---|
| Single word | single-common | first | 13 ms | 8 ms | 6 ms / 6 ms / 1 ms / 22 ms |
| Single word | single-common | total | 34 ms | 8 ms | 6 ms / 6 ms / 1 ms / 22 ms |
| Single word | single-medium | first | 12 ms | 4 ms | 5 ms / 7 ms / 1 ms / 2 ms |
| Single word | single-medium | total | 15 ms | 4 ms | 5 ms / 7 ms / 1 ms / 2 ms |
| Several words, AND (same line, any order and distance) | and-common | first | 15 ms | 14 ms | 7 ms / 8 ms / 1 ms / 5 ms |
| Several words, AND (same line, any order and distance) | and-common | total | 21 ms | 14 ms | 7 ms / 8 ms / 1 ms / 5 ms |
| Several words, AND (same line, any order and distance) | and-medium | first | 13 ms | 10 ms | 5 ms / 7 ms / 1 ms / 0 ms |
| Several words, AND (same line, any order and distance) | and-medium | total | 13 ms | 10 ms | 5 ms / 7 ms / 1 ms / 0 ms |
| Exact phrase | phrase-common | total | 197 ms | 38 ms | 19 ms / 8 ms / 2 ms / 168 ms |
| Exact phrase | phrase-rare | first | 16 ms | 11 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Exact phrase | phrase-rare | total | 16 ms | 11 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, in order | dist-ordered-common | total | 197 ms | 68 ms | 22 ms / 8 ms / 2 ms / 165 ms |
| Word distance 3, in order | dist-ordered-medium | total | 36 ms | 32 ms | 13 ms / 9 ms / 2 ms / 13 ms |
| Word distance 3, in order | dist-ordered-rare | first | 15 ms | 14 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, in order | dist-ordered-rare | total | 15 ms | 14 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Word distance 3, any order | dist-any-common | total | 231 ms | 31 ms | 18 ms / 7 ms / 1 ms / 205 ms |
| Word distance 3, any order | dist-any-medium | first | 23 ms | 16 ms | 13 ms / 9 ms / 2 ms / 18 ms |
| Word distance 3, any order | dist-any-medium | total | 41 ms | 16 ms | 13 ms / 9 ms / 2 ms / 18 ms |
| Word distance 3, any order | dist-any-rare | first | 17 ms | 7 ms | 13 ms / 3 ms / 1 ms / 0 ms |
| Word distance 3, any order | dist-any-rare | total | 17 ms | 7 ms | 13 ms / 3 ms / 1 ms / 0 ms |
| Prefix wildcard (word + any letters after) | prefix-common | first | 16 ms | 12 ms | 9 ms / 6 ms / 1 ms / 37 ms |
| Prefix wildcard (word + any letters after) | prefix-common | total | 53 ms | 12 ms | 9 ms / 6 ms / 1 ms / 37 ms |
| Prefix wildcard (word + any letters after) | prefix-medium | first | 11 ms | 5 ms | 5 ms / 5 ms / 0 ms / 2 ms |
| Prefix wildcard (word + any letters after) | prefix-medium | total | 13 ms | 5 ms | 5 ms / 5 ms / 0 ms / 2 ms |
| Suffix / leading-* (any letters before + word) | suffix-common | first | 0.02 min | 22 ms | 0.02 min / 6 ms / 1 ms / 51 ms |
| Suffix / leading-* (any letters before + word) | suffix-common | total | 0.02 min | 22 ms | 0.02 min / 6 ms / 1 ms / 51 ms |
| Suffix / leading-* (any letters before + word) | suffix-medium | first | 303 ms | 5 ms | 297 ms / 6 ms / 0 ms / 4 ms |
| Suffix / leading-* (any letters before + word) | suffix-medium | total | 307 ms | 5 ms | 297 ms / 6 ms / 0 ms / 4 ms |
| Suffix / leading-* (any letters before + word) | suffix-rare | first | 266 ms | 18 ms | 254 ms / 10 ms / 2 ms / 0 ms |
| Suffix / leading-* (any letters before + word) | suffix-rare | total | 266 ms | 18 ms | 254 ms / 10 ms / 2 ms / 0 ms |
| Infix (part of a word) | infix-common | first | 289 ms | 36 ms | 282 ms / 6 ms / 1 ms / 71 ms |
| Infix (part of a word) | infix-common | total | 359 ms | 36 ms | 282 ms / 6 ms / 1 ms / 71 ms |
| Infix (part of a word) | infix-medium | first | 77 ms | 5 ms | 71 ms / 6 ms / 0 ms / 4 ms |
| Infix (part of a word) | infix-medium | total | 81 ms | 5 ms | 71 ms / 6 ms / 0 ms / 4 ms |
| Infix (part of a word) | infix-rare | first | 72 ms | 15 ms | 62 ms / 9 ms / 2 ms / 0 ms |
| Infix (part of a word) | infix-rare | total | 72 ms | 15 ms | 62 ms / 9 ms / 2 ms / 0 ms |
| Fuzzy, distance 1 | fuzzy1-common | first | 18 ms | 13 ms | 12 ms / 6 ms / 1 ms / 19 ms |
| Fuzzy, distance 1 | fuzzy1-common | total | 37 ms | 13 ms | 12 ms / 6 ms / 1 ms / 19 ms |
| Fuzzy, distance 1 | fuzzy1-medium | first | 13 ms | 10 ms | 7 ms / 5 ms / 0 ms / 4 ms |
| Fuzzy, distance 1 | fuzzy1-medium | total | 17 ms | 10 ms | 7 ms / 5 ms / 0 ms / 4 ms |
| Fuzzy, distance 2 | fuzzy2-common | first | 148 ms | 60 ms | 140 ms / 7 ms / 1 ms / 87 ms |
| Fuzzy, distance 2 | fuzzy2-common | total | 236 ms | 60 ms | 140 ms / 7 ms / 1 ms / 87 ms |
| Fuzzy, distance 2 | fuzzy2-medium | total | 71 ms | 66 ms | 43 ms / 6 ms / 1 ms / 21 ms |
| Vocalized query, nikud ignored | nikud-free-common | first | 13 ms | 10 ms | 6 ms / 6 ms / 1 ms / 25 ms |
| Vocalized query, nikud ignored | nikud-free-common | total | 38 ms | 10 ms | 6 ms / 6 ms / 1 ms / 25 ms |
| Vocalized query, nikud ignored | nikud-free-medium | first | 10 ms | 5 ms | 4 ms / 5 ms / 1 ms / 2 ms |
| Vocalized query, nikud ignored | nikud-free-medium | total | 13 ms | 5 ms | 4 ms / 5 ms / 1 ms / 2 ms |
| Vocalized query, nikud required | nikud-req-common | first | 11 ms | 4 ms | 5 ms / 6 ms / 0 ms / 2 ms |
| Vocalized query, nikud required | nikud-req-common | total | 12 ms | 4 ms | 5 ms / 6 ms / 0 ms / 2 ms |
| Vocalized query, nikud required | nikud-req-medium | first | 10 ms | 6 ms | 4 ms / 6 ms / 1 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-medium | total | 10 ms | 6 ms | 4 ms / 6 ms / 1 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-rare | first | 6 ms | 4 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Vocalized query, nikud required | nikud-req-rare | total | 6 ms | 4 ms | 4 ms / 1 ms / 0 ms / 0 ms |
| Grammatical prefixes + suffixes | grammar-common | first | 33 ms | 13 ms | 26 ms / 6 ms / 1 ms / 19 ms |
| Grammatical prefixes + suffixes | grammar-common | total | 52 ms | 13 ms | 26 ms / 6 ms / 1 ms / 19 ms |
| Grammatical prefixes + suffixes | grammar-medium | first | 30 ms | 5 ms | 23 ms / 6 ms / 1 ms / 4 ms |
| Grammatical prefixes + suffixes | grammar-medium | total | 34 ms | 5 ms | 23 ms / 6 ms / 1 ms / 4 ms |
| Grammatical prefixes + suffixes | grammar-rare | first | 31 ms | 17 ms | 19 ms / 10 ms / 2 ms / 0 ms |
| Grammatical prefixes + suffixes | grammar-rare | total | 31 ms | 17 ms | 19 ms / 10 ms / 2 ms / 0 ms |
| Full / defective spelling | ktiv-common | first | 13 ms | 10 ms | 5 ms / 7 ms / 1 ms / 5 ms |
| Full / defective spelling | ktiv-common | total | 18 ms | 10 ms | 5 ms / 7 ms / 1 ms / 5 ms |
| Full / defective spelling | ktiv-medium | first | 12 ms | 5 ms | 5 ms / 6 ms / 1 ms / 3 ms |
| Full / defective spelling | ktiv-medium | total | 14 ms | 5 ms | 5 ms / 6 ms / 1 ms / 3 ms |
| Negative word | negative-common | total | 36 ms | 14 ms | 6 ms / 6 ms / 1 ms / 23 ms |
| Negative word | negative-medium | first | 11 ms | 5 ms | 5 ms / 6 ms / 0 ms / 2 ms |
| Negative word | negative-medium | total | 14 ms | 5 ms | 5 ms / 6 ms / 0 ms / 2 ms |
| Negative word | negative-rare | first | 10 ms | 9 ms | 4 ms / 4 ms / 1 ms / 0 ms |
| Negative word | negative-rare | total | 10 ms | 9 ms | 4 ms / 4 ms / 1 ms / 0 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-common | total | 205 ms | 39 ms | 20 ms / 9 ms / 2 ms / 174 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-medium | total | 40 ms | 38 ms | 16 ms / 11 ms / 2 ms / 10 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-rare | first | 16 ms | 12 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Cross-line (adjacent words, may continue onto the next line) | cross-line-rare | total | 16 ms | 12 ms | 13 ms / 2 ms / 1 ms / 0 ms |
| Same section | same-section-common | first | 153 ms | 97 ms | 142 ms / 8 ms / 2 ms / 9 ms |
| Same section | same-section-common | total | 161 ms | 97 ms | 142 ms / 8 ms / 2 ms / 9 ms |
| Same section | same-section-medium | first | 45 ms | 29 ms | 38 ms / 6 ms / 0 ms / 2 ms |
| Same section | same-section-medium | total | 46 ms | 29 ms | 38 ms / 6 ms / 0 ms / 2 ms |
| Book filter (the 50 books with most lines; one book) | books50-common | first | 16 ms | 9 ms | 10 ms / 6 ms / 1 ms / 13 ms |
| Book filter (the 50 books with most lines; one book) | books50-common | total | 30 ms | 9 ms | 10 ms / 6 ms / 1 ms / 13 ms |
| Book filter (the 50 books with most lines; one book) | books50-medium | first | 14 ms | 12 ms | 5 ms / 8 ms / 1 ms / 1 ms |
| Book filter (the 50 books with most lines; one book) | books50-medium | total | 14 ms | 12 ms | 5 ms / 8 ms / 1 ms / 1 ms |
| Book filter (the 50 books with most lines; one book) | books50-rare | first | 7 ms | 5 ms | 5 ms / 2 ms / 0 ms / 0 ms |
| Book filter (the 50 books with most lines; one book) | books50-rare | total | 7 ms | 5 ms | 5 ms / 2 ms / 0 ms / 0 ms |
| Book filter (the 50 books with most lines; one book) | books1-common | first | 25 ms | 6 ms | 18 ms / 7 ms / 1 ms / 0 ms |
| Book filter (the 50 books with most lines; one book) | books1-common | total | 25 ms | 6 ms | 18 ms / 7 ms / 1 ms / 0 ms |

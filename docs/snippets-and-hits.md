# Snippets, match modes and hits from positions

[Back to README](../README.md)

     order" option, the tightest window holding them IN QUERY ORDER (FtsLib
     too), and the order filter is that window's existence
     (so with order AND a word distance, the distance is measured on the
     ordered window: a line whose only close pair is out of order no longer
     passes; FtsLib changed the same way, so parity holds)
   - with a word distance a line passes when ANY occurrence set is within it
     (ordered too); the window is the tightest among those sets, same tie
     rule (FtsLib fixed the same way, 2026-11-15: it used to measure the
     distance only on its tightest window and drop lines with a closer pair
     elsewhere); a negative with a distance excludes on the same rule
   - add ±8 words of context and the ellipsis flags
   - mark the words of every full occurrence inside the window (issue #4):
     with a word distance (FtsLib) or Otzaria's proximity (ordered gaps / any
     order) only the tokens of occurrences that satisfy the rule, every such
     occurrence; across a line break only the occurrence that crosses it;
     without a distance, and with partial word match, every query word in the
     window (as before); in order, only the tokens of ordered occurrences
     (within the distance, if any). FtsLib marks the same way (its distance
     filter)
   - apply the word-distance and word-order filters
   - report the window's word count, so the host can flag a short window
     (FtsLib's `SnippetFlagShort`, fewer words than the context). The window
     is located ONCE, over the matched line alone, and is the hit's final
     descriptor. A short row is shown with its same-book ±2 non-empty
     neighbour lines as plain context, never located again (KitveiHakodesh
     5e1091b8; what counts as a neighbour is seforim.db knowledge, so the
     host reads it: `FetchSnippetTexts`, one SQL statement per batch)

   The output is offsets only, not HTML, so the page renderer is unchanged.

Everything else (tokenizer, catalog order) is a faithful port of FtsLib, so
results match what KitveiHakodesh shows today.

## Match mode: all matches, and find in an open text (issues #14 / #23)

The snippet locator (`SnippetWindowLocator`, FtsLib's too) has a match mode
(`MatchMode` / FtsLib `SnippetMatchMode`):

- **Best window** (default, unchanged): the tightest window and its
  occurrences' marks.
- **All matches**: for a text that passes, the window is the whole text
  (`start` 0, `end` its UTF-16 length, no ellipsis) and the marks are the
  tokens of EVERY full occurrence in the text, by the best window's own rule
  (issue #4: FtsLib distance / order, Otzaria proximity, phrases, a
  cross-line occurrence crossing the break; partial matching and no distance:
  every query-term token), with the same word rules (HTML, entities, marks,
  quotes, paired readings). Which hits
  pass, `score`, `word_distance`, the order and the counts do not change.
  Session API: `SnippetSession::set_match_mode`, C ABI
  `se_search_set_match_mode(search, 0|1)` (applies to `se_search_locate_batch`
  / `_lines` / `_pairs`), Dart `SearchSession.matchMode` (not in C#; the C# package supports only what KitveiHakodesh's UI uses, so it has none). All matches locates from the text (the positions
  path stops after the window, so it is skipped); a line-regex search keeps
  its own snippet. FtsLib: `Locate(..., matchMode)`,
  `LocateSnippetWindow(..., matchMode)`; KitveiHakodesh Core:
  `SeforimDbFtsSearcher.SearchInBatches(..., matchMode)`.
- **Find in an open text** (no index, no session; a host's find-in-book on
  an open page): `SnippetWindowLocator::find_all_matches` with
  `PreparedQueryGroups::from_text_words` (each word normalized by the line
  scanner), C ABI `se_find_all_matches(text, words, flags)` (flags
  `SE_FIND_PHRASE` = 1: only runs of the words in order at consecutive
  positions, overlapping runs included; `SE_FIND_IGNORE_QUOTES` = 2;
  `SE_FIND_MATCH_MARKS` = 4: nikud / te'amim as typed, else both sides drop
  them), Dart `findAllMatches` (not in C#), FtsLib
  `FtsSeforimIndex.FindAllMatches` (same options; FtsLib's terms are
  quote- and mark-free, so it checks a candidate's surface form, quotes and
  canonical marks, read off its raw span). Output: (start, length, term ordinal) triples,
  UTF-16, document order; a mark ends at the next visible char (a closing
  inline tag right after the word is inside it), as every locate's marks.
  Literal words only (no wildcard / grammar / fuzzy expansion: those walk an
  index dictionary).
- Quotes as the walks read them (Otzaria's QuoteTransparent; our terms keep
  quotes): a quote-free word finds the quoted token, a typed quote needs it
  unless ignore-quotes; the same in both engines (tested on both sides).

Speed (`cargo run --release -p hebrew-fts --example find_all_bench`, a
1,048,579-unit book-like page: vocalized words, tags, entities, quotes;
one call per page, best of 30; this machine was shared with other builds,
so absolute numbers are noisy, ratios hold): one word (20,311 matches): Rust 33.6 ms; from Dart through FFI 47.0 ms, the
same page with Otzaria's Dart literal-regex approach (letters with optional
marks and inline tags, word-boundary lookarounds; ported as a scratch
benchmark) 77.9 ms in that run (74 ms vs 199 ms in a busier run); from C#
54 ms (.NET 10) / 61 ms (.NET Framework 4.8), encode + FFI + copy
included. Two-word phrase: Rust 49 ms. Issue #23's own figures (another
machine): Dart 22.9 ms, the old Rust prepared matcher 62.5 ms. The default
best-window locate is unchanged (`locate_bench` before/after, alternated:
full locate 38.7 vs 39.0 µs per 2.2 KB line, within noise).

## Autocomplete (Rust only so far)

`LineIndex::completion` (`seforim-engine/src/complete.rs`): the words that
follow what the user is typing, offered only when one continuation is left.
A search mode over the same index: no format change, no second index, and no
positions needed.

- **Query:** the last typed words, the last one as a prefix. The phrase may
  start at any of the last 8 words; the longest start is tried first.
- **Ranks:** the host gives the places to look, in order (the open book, its
  commentaries, base books from the most basic down, everything). The first
  rank that holds the phrase decides.
- **Killed early:** past `line_limit` candidate lines the match stops inside
  the intersection (`TooMany`). It goes on from there as the user types;
  deleting a letter returns to the step before. `work_limit` bounds one call
  (`Paused`: call again to go on).
- **Texts:** under the limit the step is `NeedTexts`; the host feeds those
  lines (`add_texts`) and the words are checked there, adjacent and in order.
- **Limits:** a phrase is matched within one line. State is in memory only, as
  long as the session lives. Default `line_limit` 50: on the full library a
  higher one gave no more right suggestions and slower worst letters.
- **C ABI 64:** `se_completion_open` / `_set_text` / `_add_texts` (texts, plus
  ids no longer in the library) / `_next` (JSON step, cancel token) / `_close`.
  C#: `SeforimIndex.Completion(CompletionOptions)` -> `CompletionSession`
  (`SetText`, `AddTexts`, `Next`, `Dispose`); selftest "autocomplete". Dart:
  the ABI number only, no binding yet.

The `completion` workflow times every typed letter on the full library and
counts right and wrong suggestions (`tools/bench/completion_bench.py`).

## Snippet-locate speed

The host loop that reads every hit spends most of its engine time locating
snippets. Measured single-thread on 2.2 KB HTML lines
(`cargo run --release -p hebrew-fts --example locate_bench`): the scanner
went from ~100 to ~380 MB/s and the full locate from ~70 to ~250 MB/s, with
byte-identical output (the old scanner is kept as a test-only reference and
compared on ~65 edge cases plus 20,000 random strings). `locate_many` splits
work by bytes across reused per-thread locators. An 802,736-hit search read
in full went from 54.8 s to 29.0 s (C# demo, no-positions index).

## Snippets from positions

On an index with positions the engine already knows at which word
positions of a line the matched terms sit, so `locate_lines` takes them
from the postings instead of hashing every word of the text:

1. Each line's doc: a hit's (segment, doc) is kept from the search
   (aligned with the hits, carried through the sort); any other line (a
   neighbour) is found by its `line_id` term. Deleted docs are skipped.
2. Per batch and segment, every matched term of the session (the sinks'
   terms of the main query, the phrase alternatives and the text-level
   negatives, numbered once) is read from the postings ONCE, seeking
   through the batch's sorted docs (split across cores by term and by doc
   range on large batches). Each line gets its sorted `(position, term)`
   list; a term repeated at one position (a paired reading `(X) [X]`) is
   one entry.
3. One light scan of the text (`SnippetWindowLocator::tokenize_positioned`):
   the same scanner (word boundaries, positions, UTF-16 and visible
   offsets), but no normalized text is built for plain letters and no word
   is hashed; a word's text is read only where a matched term sits, to
   check the term is that word (paired readings share a position). The
   scan stops once the words after the last matched position can no longer
   reach a window or its context.
4. The window rules (FtsLib's tightest window, ties to the earliest, marks,
   distance, order, proximity, partial matching, negatives, phrase
   alternatives) are the SAME code as the text path, fed the term ids
   through a per-matcher map, so the snippets are byte-identical.

The window is chosen after the scan, not before: FtsLib scores a window by
its span in characters, which positions alone do not give. A text that
disagrees with its positions at a matched word (a line the index does not
hold, a text that is not the indexed one) is located from the text. The
texts given must be the indexed lines' texts: a text changed only away
from the matched words is not detected (the index is stale then anyway).

**When it is used.** Reading postings costs per matched term and per
posting block; the work it saves grows with the line's length. Measured on
the full library, it pays off on long lines with up to a few hundred terms
and loses on short lines (a common single word) and broad expansions (a
capped walk, a word with all its prefixes). So a batch takes the positions
only when its texts average more than `1500 + 2 x terms` bytes
(`PositionSource::pays_off`); otherwise the text path, same snippets.

Measured (`cargo run --release -p seforim-engine --example positions_bench`,
full-index-v8, the first 4000 hits of each query with their seforim.db
texts, 8 cores, median of 15 runs; the same snippets checked on every run):

| query | terms | avg line | text path | from positions | change |
|---|---|---|---|---|---|
| two words | 16 | 2444 B | 23.1 ms | 19.5 ms | -15% |
| two words, distance 0 | 16 | 2444 B | 22.7 ms | 18.7 ms | -18% |
| two words, proximity | 21 | 2713 B | 24.6 ms | 19.9 ms | -19% |
| wildcard `*x*` | 245 | 2013 B | 19.8 ms | 15.1 ms | -24% |
| fuzzy ~1 | 75 | 2100 B | 20.0 ms | 15.3 ms | -23% |
| three words | 22 | 1271 B | 13.0 ms | 13.2 ms | text path |
| one common word | 11 | 627 B | 6.2 ms | 6.6 ms | text path |
| word with prefixes+suffixes | 462 | 1473 B | 13.1 ms | 13.0 ms | text path |
| capped wildcard `xy*` | 3031 | 293 B | 3.7 ms | 3.7 ms | text path |

In batches of 256 (FtsLib's first batches) the winners gain 10-15% (two
words, distance 0: 35.7 -> 31.5 ms for 16 batches) and the wildcard breaks
even. The first run of a process (the positions file first touched) shows
the same gains (two words: 23.1 -> 19.8 ms); a cold OS file cache was not
measured. Forcing the positions everywhere (`force_positions`) makes the
losers slower: one common word +23%, three words +14%, the capped wildcard
+117% at 4000 lines.

## Hits decided from positions (issue #21)

On an index with positions every search decides each hit during the
search, from the postings: the occurrences of the session's matched terms
in a chunk of hits are read as for "Snippets from positions" (step 2), each
hit's `(position, term)` list is loaded into the locator as tokens
(`SnippetWindowLocator::tokenize_occurrences`, no text) and the session's
own matchers and filters run on it (`passes_tokenized`: the FtsLib distance
and order, Otzaria's proximity, partial matching, phrase alternatives,
text-level negatives and required phrases; a vocalized negative reads the
`marked` line flag's postings). A hit that fails is dropped before the host
sees it, so the totals and per-book counts are exact without text and any
page (hit 100 000) is there at once. When nothing is left to check (one
word, a plain AND, spans already on positions) no position is read: the
hits pass as they come. The hits are streamed (see "Cancellation and
streaming"). Code: `seforim-engine/src/stream.rs`.

**Word-level descriptors** (option `word_windows`, ABI 10; C#
`SearchOptions.WordWindows`, Dart `wordWindows`): every hit then keeps the
window the search decided, as a `WordWindow` (which way of matching passed,
and the word positions of the window's first and last matched words), read
with `se_search_copy_windows` (C# `GetWordWindows`, Dart `wordWindows`). The
host reads no text during the search; for the rows it shows,
`se_search_finish_windows` (C# / Dart `FinishWindows` / `finishWindows`) turns
a descriptor plus the line text into the final snippet WITHOUT searching for
the window again: the locator's forced-window mode
(`SnippetWindowLocator::force_window_positions`) runs the window rules only
over the tokens between the two positions (so a paired reading sharing a
position resolves to the same token), then expands the context, marks the
occurrences and computes the UTF-16 offsets as a located window does. The
result equals the located snippet (tests
`word_windows_finished_equal_located_snippets`, Dart `word_windows_test`).
With the option on, every hit's positions are read during the search (also
for queries that otherwise need none: one word, a plain AND). A cross-line
pair has no descriptor (`WordWindow::NONE`, most pairs are decided from the
per-line bitmaps): finishing locates it from its two lines. A text that
disagrees with the positions (the line changed since indexing) finishes as
no snippet. Off (default): nothing kept, nothing costs.

**Matched word positions of chosen hits** (ABI 54; C ABI `se_search_hit_positions`,
C# `SearchSession.HitPositions(lineIds)`, Rust `SnippetSession::try_hit_positions`):
lazy, for the hits a host shows (e.g. a PDF page strip boxing the exact words); the
search itself does nothing new. Per line: the sorted, distinct 0-based token
positions (the index tokenizer's numbering, as the postings and `WordWindow`) of the
matched words inside the line's best (word-tightest) window, read from the postings
of the asked lines only. Phrase / distance / ordered queries give only the
occurrences forming the match; a one-word query the window's one occurrence;
wildcard / prefix / fuzzy / expansion words count through the terms their walks
matched; phrase alternatives: the first way of matching that succeeds. Null for a
line not in the index or a match only across a line break. Throws on an index
without positions. Test `positioned::tests::hit_positions_span_the_word_window`.

Cross-line matching on an index with positions decides every candidate pair
on the joined positions (`cross_line.rs`: `L` up to its last content word,
`L + 1` from its first content word, from the `line_last` / `line_first`
fields; `SnippetWindowLocator::tokenize_occurrences_across`), running the
way of matching's own matcher across the break: FtsLib's distance and
order, a cover across an edge enumerator and Otzaria's proximity alike. So
the cross-line hits are exact too, and a hit with `next_line_id` passes the
in-line decision (its pair already passed).

The window is the word-tightest one (`SnippetWindowLocator::set_word_span`,
the user's decision): a session on an index with positions picks, on the
displayed rows' texts too, the window spanning the fewest word positions,
the earliest on a tie, so the snippet shows the same occurrence the search
decided on. Text is read only for the rows displayed (UTF-16 offsets of the
window and marks). By default nothing per hit is kept beyond the hit and its
doc: the window is a pure function of the positions and is found again for a
displayed row. A deviation from FtsLib, named under
"Differences from FtsLib". An index without positions keeps FtsLib's path
step for step (character-tightest window, the text decides).

Measured on the full library (`tantivy16-positions`, this machine, medians
of 5 runs after a warm-up, one process per query; before = `eefabda`):

| query | hits before -> after | first batch | complete (exact) | hit 100 000 | peak private memory |
|---|---|---|---|---|---|
| one common word (2 letters) | 1,123,609 | 219 -> 11 ms | 219 -> 150 ms | 219 -> 28 ms | 139 -> 152 MB |
| one very common word | 2,005,892 | 253 -> 12 ms | 253 -> 188 ms | 253 -> 27 ms | 179 -> 165 MB |
| prefix wildcard | 481,974 | 70 -> 8 ms | 70 -> 50 ms | 70 -> 22 ms | 49 -> 51 MB |
| fuzzy ~1 | 140,677 | 38 -> 9 ms | 38 -> 30 ms | 38 -> 30 ms | 24 -> 25 MB |
| narrow word | 4,053 | 7 -> 7 ms | 7 -> 8 ms | - | 7 -> 9 MB |
| two words, plain AND | 15,569 | 16 -> 7 ms | 16 -> 11 ms | - | 10 -> 10 MB |
| two words, distance 5 | 15,569 -> 7,418 | 11 -> 8 ms | text (11 ms + 409 ms locate + fetch of 15,569 texts) -> 28 ms | - | 9 -> 14 MB |
| two words, in order, distance 2 | 155,198 -> 78,061 | 43 -> 12 ms | text (43 ms + 2360 ms locate + fetch of 155,198 texts) -> 163 ms | text (~100k texts) -> none | 25 -> 33 MB |
| three words, distance 10 | 14,003 -> 835 | 22 -> 11 ms | text (22 ms + 516 ms locate + fetch) -> 35 ms | - | 11 -> 16 MB |
| two words, proximity any order (span query) | 7,417 | 29 -> 12 ms | 29 -> 24 ms | - | 15 -> 16 MB |
| two words, proximity in order (span query) | 78,061 | 101 -> 13 ms | 101 -> 86 ms | - | 22 -> 22 MB |
| three words, proximity | 2,008 | 59 -> 28 ms | 59 -> 39 ms | - | 18 -> 18 MB |
| quoted phrase (cross-line) | 67,664 | 390 -> 32 ms | 390 -> 294 ms | - | 56 -> 41 MB |
| two words, distance 5, cross-line | text -> 7,583 | text -> 21 ms | text (locate + fetch of every candidate pair) -> 84 ms | - | -> 21 MB |

Before, "first batch" = "complete" = the whole search (every hit
collected). A cross-line search's chunk runs the cross-line pass on its
own lines only (`CrossInput::range`: the slots' postings read from the
chunk's first doc; the per-line columns opened once per search), so its
first batch no longer waits for the whole search (cross-line rows: best
of 3 runs). "text": the exact total needed every candidate's text located
(locate time measured on a 2000-text sample and extrapolated, issue #21
probe) plus fetching all those texts from seforim.db. The in-order query's
78,061 hits now equal the in-order proximity's, as they should. Memory: no
per-hit arena; the peak moves by a few MB (a chunk's positions) and drops
for the 2M-hit word.

# Otzaria's text and query helpers

[Back to README](../README.md)

The search helpers an Otzaria host took from its old engine, `otzaria_search_engine` 7.2.0
(the version the app's `pubspec.lock` pins), built into this engine so the app can drop
the old package. Results are byte-identical to the old engine's (golden tests below).

- **Query helpers**: `sanitizeQuery`, `splitQueryWords`, `queryWordSpans` (the words
  per-word options are keyed by, with their UTF-16 source ranges; a paired reading gives
  its second reading only).
- **Display highlight**: `generateHighlightPattern` (advanced search: distance, per-pair
  spacing, alternative words, per-word options, any order) and
  `generateSmartHighlightPattern` (smart search, exact / fuzzy), each with its prepared
  matcher (`findMatches`, `findWordMatches`, `allowsCrossLine`; displayed HTML in, UTF-16
  ranges out), and `generateLiteralHighlightPattern` (the literal in-book search regex).
- **Index highlight**: `generateIndexHighlightPattern`, `generateIndexFuzzyHighlightPattern`
  and `generateIndexSmartHighlightPattern` (an opened book painted with exactly the index
  terms the search matched). The old engine scanned its own dictionary for each word's
  terms; here the terms come from this engine's search, which hands its walks' matched
  terms back per query word (Dart `SearchSession.groupTerms`, C# `SearchSession.GetGroupTerms`, C ABI `se_search_group_terms`:
  the `MatchedTermsSink` sets, aligned with the request's groups), and the pattern is
  built from them by Otzaria's own code (`build_display_highlight_from_terms`,
  `smart_query::display_pattern`). The host gives: advanced = each word's group terms;
  fuzzy = each token's (`fuzzyIndexHighlightTokens`) terms from a fuzzy search of the
  token at the request's distance plus its dictionary forms (none at distance 0); smart =
  the same per word of `smartIndexHighlightWords`. The engine adds the token and its
  quote-free form, and reads every term as Otzaria's plain `text` field holds it (a
  keep-marks index's marks dropped).
- **User regex in a book**: `parseUserRegex` (kind, folded pattern, words) and
  `prepareUserRegexMatcher` (its matches in displayed text), both on the bare
  pattern (ABI 66, JSON field `pattern`): the app strips its `/.../`. Built on this engine's own
  port of Otzaria's user regex (`user_regex::parse` / `parse_line`, `line_regex`), with
  `user_regex::plan` added for the classification. The app's in-book regex search
  (`searchUserRegexInContent`) and its PDF regex pattern are app code over this matcher.
- **Book stamps**: `textHash` of a text (`contentFingerprint` / `contentFingerprintBytes`,
  already in the Dart package), `contentHash` (`bookFingerprint`) and `metadataHash`
  (`bookMetadataFingerprint`) as pure Dart FNV-1a 64; the `textHash` of a library book
  (`libraryBookContentFingerprint`) as `SeforimSqlDb.bookContentFingerprint(bookId,
  dbTitle:, withNotes:)`: the host reads the rows and `line_note` rows exactly as the old
  engine did (title check, `lineIndex, id` order, TEXT bytes as stored, frames decoded,
  NULL empty) and the engine assembles and hashes the text (`line_note` bodies put back,
  `data:` URIs of 64+ chars dropped, a leading BOM skipped only with a data URI), so
  existing index stamps stay valid.

Layers: Rust `otzaria_compat::text` (`sanitize_query`, `split_query_words`,
`query_word_spans`, `literal_highlight_pattern`, `highlight_pattern`,
`smart_highlight_pattern`, `index_highlight_pattern`, `fuzzy_index_highlight_pattern`,
`smart_index_highlight_pattern`, `UserRegexMatcher`, `book_content_fingerprint`); C ABI
`se_text_helper` (JSON op: `sanitize_query`, `split_query_words`, `query_word_spans`,
`literal_highlight_pattern`, `user_regex_plan`, `fuzzy_index_highlight_tokens`,
`smart_index_highlight_words`), `se_matcher_open` / `se_matcher_find` / `se_matcher_free`
(kinds `highlight`, `smart`, `user_regex`, `index_highlight`, `index_fuzzy`,
`index_smart`), `se_search_group_terms`, `se_book_content_fingerprint`;
Dart `package:seforim_search` with the old package's names (`otzaria_text.dart`). Not in C#
(KitveiHakodesh uses none of them).

Not ported, with the existing engine path that serves it:
- `searchUserRegexStream` (the old index's `/.../` search): this engine's own search runs
  `/.../` queries (term kinds as walks), streamed; the line kind runs only in a book's
  text (`UserRegexMatcher`), library search rejects it.
- User-books / attached-database sources of `libraryBookContentFingerprint`: Otzaria app
  sources; a host opens such a DB with `SeforimSqlDb` and calls the same method
  (`withNotes: false`, as the old engine read them).

Deviations (named):
- The code is ported verbatim into `otzaria-compat/src/text/` (Otzaria's tokenizer core,
  query normalisation, display classes and matcher; MIT, see THIRD-PARTY-NOTICES), not
  rebuilt on this engine's FtsLib scanner: option keys, regex strings and match offsets
  must be the old engine's byte for byte, and the two word models differ in details
  (entities, tags, quotes at edges). `quoted_phrases` is reused from `seforim-vectors`
  (the same code as Otzaria's sidecar).
- `char::is_alphanumeric` is a pinned table (`otzaria/unicode_alnum.rs`): the 7.2.0
  release binary has a newer Unicode than this toolchain (12,833 more letters / digits),
  found by probing its `splitQueryWords` on every code point; the table makes the
  helpers independent of the toolchain. `to_lowercase` still follows the toolchain (no
  difference seen on the goldens).
- Index highlight: the terms are this engine's (its walks, its cap of 2000 shortest
  first, where the old scan kept the first 2048 in dictionary order), so they differ where
  the searches differ: the divine-name placeholder spellings (issue #39) are painted too,
  and the fuzzy terms are Otzaria's own (the engine's default fuzzy rule is Otzaria's
  `QuoteTransparent`: the word as typed, quote included, against a term as written or
  without its quotes). Given the same terms the pattern is the old engine's byte for byte.
- `computeContentFingerprintBytes` and the stamps return a Dart `int` (unsigned 64-bit in
  two's complement, `fingerprintHex` for text) where the old package returned `BigInt`.

Tests: `otzaria-compat/tests/otzaria_helpers.rs` compares every helper with goldens written
by the old engine itself (`tests/fixtures/otzaria_helpers/`: 33 queries incl. paired
readings, quotes, gershayim, marks, entities, digits, divine-name placeholders; 18
highlight cases over all option kinds, distance, spacing, any order, alternatives;
15 user regexes of every kind; matches on 9 texts with markup and marks).
`dart/seforim_search_sqlite/test/otzaria_text_test.dart` checks the Dart API through the
C ABI on the same goldens, the pure stamps, and the library book `textHash` on a small
DB (BOM, data URIs, rows with line breaks, notes with and without `charPos`, a note
inside a row's second line, invalid UTF-8, NULL rows, title check) against the old
engine's output.
`dart/otzaria_demo/test/index_highlight_golden_test.dart` checks the index highlight
patterns end to end: the same 9 texts indexed by this engine (plain and keep-marks), each
case's terms from this engine's search, against `tool/seforim_index_goldens.dart`'s output
of the old engine over its own index of the texts (18 advanced cases, 33 queries x fuzzy
distances 0-2, smart exact and fuzzy 0-2), the two named term differences above set
aside.

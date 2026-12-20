# Otzaria's text and query helpers

[Back to README](../README.md)

The search helpers an Otzaria host took from its old engine, `otzaria_search_engine` 7.2.0
(the version the app's `pubspec.lock` pins), built into this engine so the app can drop
the old package. Results are byte-identical to the old engine's (golden tests below).

- **Query helpers**: `sanitizeQuery`. Splitting the typed query into words
  (the old `splitQueryWords` / `queryWordSpans`) is the app's own syntax and is not in the
  engine (user, 2026-12-20): the app splits its query itself (the Dart demo's
  `otzaria_query.dart` does).
- **Highlighting is not a helper** (user, 2026-12-20): Otzaria highlights the
  KitveiHakodesh way, from the engine's own marks returned with each snippet / locate
  (UTF-16 offsets; the Dart demo's `_render`), never from regex patterns built on the
  screen. The old engine's `generateHighlightPattern`, `generateSmartHighlightPattern`,
  `generateLiteralHighlightPattern` and the index highlight family
  (`generateIndex*HighlightPattern`, `fuzzyIndexHighlightTokens`,
  `smartIndexHighlightWords`) were removed (ABI 70). Otzaria's tokenizer, query
  normalisation and prepared matcher stay in `otzaria-compat/src/text/` only because the
  user-regex matcher below runs on them.
- **User regex in a book**: `parseUserRegex` (kind, folded pattern, words) and
  `prepareUserRegexMatcher` (its matches in displayed text), both on the bare
  pattern (JSON field `pattern`): the app strips its `/.../`. Built on this engine's own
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

Layers: Rust `otzaria_compat::text` (`sanitize_query`, `UserRegexMatcher`,
`book_content_fingerprint`); C ABI `se_text_helper` (JSON op: `sanitize_query`,
`user_regex_plan`), `se_matcher_open` / `se_matcher_find` / `se_matcher_free` (kind
`user_regex`), `se_book_content_fingerprint`; Dart `package:seforim_search` with the old
package's names (`otzaria_text.dart`). Not in C# (KitveiHakodesh uses none of them).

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
  found by probing the old engine's `splitQueryWords` on every code point; the table makes the
  helpers independent of the toolchain. `to_lowercase` still follows the toolchain (no
  difference seen on the goldens).
- `computeContentFingerprintBytes` and the stamps return a Dart `int` (unsigned 64-bit in
  two's complement, `fingerprintHex` for text) where the old package returned `BigInt`.

Tests: `otzaria-compat/tests/otzaria_helpers.rs` compares every helper with goldens written
by the old engine itself (`tests/fixtures/otzaria_helpers/`: 33 queries incl. paired
readings, quotes, gershayim, marks, entities, digits, divine-name placeholders;
15 user regexes of every kind; matches on 9 texts with markup and marks).
`dart/seforim_search_sqlite/test/otzaria_text_test.dart` checks the Dart API through the
C ABI on the same goldens, the pure stamps, and the library book `textHash` on a small
DB (BOM, data URIs, rows with line breaks, notes with and without `charPos`, a note
inside a row's second line, invalid UTF-8, NULL rows, title check) against the old
engine's output.

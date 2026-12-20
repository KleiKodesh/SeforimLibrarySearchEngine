# hebrew-fts: tokenizer, walks, wildcard, snippet locator

[Back to README](../README.md)

- **Divine-name placeholder spellings** (`divine_names.rs`, issue #39; FtsLib
  `DivineNames.cs`, same table): two classes. Tetragrammaton: the full spelling
  U+05D9 U+05D4 U+05D5 U+05D4, the placeholders with U+05E7 or U+05D3 in places 2 and 4,
  and the double yod U+05D9 U+05D9. Elohim: U+05D0 U+05DC [U+05D5] X U+05D9 + suffix
  (none, U+05DD, U+05DA, U+05E0 U+05D5, U+05DB U+05DD, U+05D4 U+05DD, U+05D5, U+05D4,
  U+05D4 U+05DF, U+05DB U+05DF) with X = U+05D4 or U+05E7, the vav as typed. A query word
  in any spelling (whole word, up to two prefixes from U+05D5 U+05D1 U+05DB U+05DC U+05DE
  U+05E9 U+05D4, marks kept on their letters) also searches the others of its class, ORed
  in its slot with the word's options but no ktiv variants (FtsLib adds ketiv of the typed
  word only). Prefix pairs that are other words are excluded both ways (seforim.db
  survey): U+05E9 + the U+05D3 placeholder, U+05D4 or U+05DB + the double yod. Left out
  as ambiguous: U+05E7 U+05DC for El, letter + geresh forms (numerals), dashed forms (two
  words). Always on, no option: plain words, quoted phrases and negative words, so walks,
  snippets and highlights follow; no index change. Otzaria's smart lexical search has only
  the placeholder-to-full tetragrammaton rule (`smart_query.rs`). Wildcard, fuzzy and `%`
  words are patterns and get no name alternatives.
- **Tokenizer.** A port of FtsLib's `HtmlWordScanner`:
  - HTML-aware: inline tags are transparent; block tags, `sup` / `sub`, entities and maqaf
    split words, except a `<sup>` / `<sub>` between Hebrew letters that holds
    ONE letter (marks optional, a presentation form counts) or a vocalized
    letter run (at least one mark) and ends at its matching close tag: it is
    transparent. Bidi / CGJ chars and inline tags around the letter are
    skipped; a tag with a `footnote-marker` attribute always splits (FtsLib
    `fts14`, ours `tantivy17`; issue #2 H58, issue #37 = Otzaria 5babbce). The line
    regex view and the cross-line edge view keep Otzaria's rule (every sup
    vanishes); edges are mapped back onto the scanner's words. An unterminated `<` (no `>` after it in the line) is no
    tag: a plain separator, and the rest of the line is indexed (Otzaria
    keeps it verbatim; FtsLib `fts9`, ours `tantivy10`).
  - **Word rule = Otzaria's tokenizer** (`hebrew_tokenizer.rs`; FtsLib
    follows it since index `fts8`): a word starts at a letter or digit of
    any script (Hebrew, ASCII, and every other Unicode alphanumeric char:
    no Hebrew/Latin split, `abc` + Hebrew is one word) and runs over
    letters, digits and marks, any length, one letter included. Terms are
    lowercased in every script (Rust `to_lowercase`).
  - Transparent chars join a word and vanish from it: `.` `[` `]` `*` `~`
    `^` `$` `\` `+` backtick and the zero-width / bidi controls
    (U+200B..U+200F, U+202A..U+202E, U+2066..U+2069, U+FEFF): pe.bet.yod is
    one word.
  - Quotes: between letters one geresh is kept as `'`, two gereshes or one
    gershayim as `"`; another run of quotes splits. After a word a geresh
    is kept (`'`, inside the word's span), a gershayim is not. Typographic
    quotes (U+2018/2019, U+201C/201D) count as geresh / gershayim; Hebrew
    presentation forms (U+FB1D..U+FB4F) fold to their letters.
  - Paired readings `(X) [Y]` (ketiv / qere): Y takes X's position, in the
    index and in the locator's distances.
  - Every word takes a position; a word whose term (before lowercasing,
    quotes included) has 128 UTF-8 bytes or more is not a term but keeps
    its position (Otzaria's `RemoveLongFilter`, which keeps `len < 128`).
    Index, query parser and snippet locator count the same words, so index
    positions = the locator's positions and FtsLib's distance = Otzaria's.
  - `scanner_reference.rs` runs Otzaria's own functions (`word_rule.rs`,
    verbatim) on the visible text; a property test keeps the single-pass
    scanner equal to it.
  - Two variants: `hebrew` strips nikud and te'amim, `hebrew_marked` keeps
    them (and the combining accents U+0300..U+036F) in canonical order:
    the marks of one letter are sorted by their Unicode combining class
    (stable), so a text or a query typing dagesh before or after the vowel
    gives one term. U+034F COMBINING GRAPHEME JOINER (a text puts it
    between two marks to keep their order) is dropped from the term and the
    typed word before ordering, so it never decides a match; it stays inside
    the word's span, so highlight offsets count it (ours `tantivy12`;
    issue #2 H02; FtsLib's mark-free term drops it too). A kept mark counts in no length: the 128-byte limit
    measures the mark-free bytes, so both variants index the same words.
- **Walks:**
  - **Grammar** (`%word`, `word%`): 34 prefixes and 32 suffixes.
  - **Otzaria options:** grammatical/Aramaic prefixes and suffixes, ktiv
    male/haser, part-of-word, advanced prefixes/suffixes, ignore gershayim,
    typos (שגיאות כתיב), match nikud, match te'amim. Ported from Otzaria's
    code (`hebrew_query.rs`, `quote_expansion.rs`), all inside the walk:
    - **Quote-free terms** (always, unless `exact_quotes`): an index term also
      matches by its quote-free form, so `רמבם` finds `רמב"ם` (Otzaria's
      quote-free twin token, done at query time; the index keeps no twin).
      `רמב"ם` typed still needs the quote unless `ignore_quotes`.
    - **כתיב מלא/חסר**: Otzaria's י/ו rules: internal letters only, one
      deletion per run, no adjacent insertions, 3-letter words only take ו
      after the first letter, no י/ו dropped before a final ה (מצות ↔ מצוות,
      also מצת as in Otzaria; אותו ↛ אות; שבת ↛ שבות). Cap 32 (16 with
      grammatical options).
    - **סיומות דקדוקיות**: Otzaria's suffix table (not FtsLib's `%` table),
      past-tense endings for 3–4 letter roots, final letter in its base form
      (מלך → מלכים), final ה → ת/ות (תורה → תורתו).
    - **Root floor**: grammatical prefixes and suffixes need a root of 3
      letters (אב ↛ אבות, ית ↛ בית); abbreviations are exempt (ר' → ר'ים).
    - **קידומות דקדוקיות**: Otzaria's `prefix_group`, three optional slots:
      one of ו מ דא כש כ ב ש ל ה ד, then one of כש כ ב ש ל ה ד, then ה
      (up to 5 letters: דאכשה־); Aramaic prefixes add א to the first slot.
      Composes with the advanced prefix window (union, as Otzaria's lead).
    - **Any-letter windows** (advanced prefixes / suffixes, part of word):
      Otzaria's `AFFIX_LETTER`: each unit is a Hebrew letter U+05D0..U+05EA,
      a Yiddish ligature U+05F0..U+05F2 or a geresh / gershayim (`'` `"`),
      never a Latin letter, a digit or another script. The window before
      the root also takes Otzaria's `NOTE_DIGITS`: any ASCII digits ahead of
      its letters (a glued footnote number), free of the letter budget; the
      window after the root takes none (issue #2 H05). In vocalized
      matching (typed, required marks; every other mark free) a free mark
      follows a letter: never before, between or right after those digits,
      nor before the word's first letter (Otzaria's vocalized
      `[0-9]*(?:letter marks*){min,max}`).
    - **שגיאות כתיב**, two behaviours, chosen by `typo_mode` (letters
      counted without quotes/marks; ≤2 letters never take a typo):
      - `otzaria` (default, exactly Otzaria engine 7.0.1, otzaria_search_engine
        5babbce, issue #36): a lone word of 4+ letters whose only option is
        typo gets edit distance 1 (substitution, deletion, insertion,
        adjacent transposition: Otzaria's Levenshtein-1 scan). Otherwise
        (another option, a phrase word, or 3 letters) Otzaria's sampled list
        `generate_typo_variations`: confusions (א/ע/ה, ח/ה, ו/ב, כ/ק, ט/ת, ס/ש, צ/ז) and adjacent
        transpositions, then deletions, then insertions of its 13 letters;
        3 letters only confusions; cap 128 roots (64 in a phrase), each
        through the other options. From 4 letters also every single-letter
        edit of the typed form (`generate_typo_edits`): a Hebrew letter
        (U+05D0..U+05EA, U+05F0..U+05F2) substituted or inserted, an adjacent
        transposition or a deletion, through the other options but never
        from a ktiv variant (a second edit); plain, the Aramaic ending swap
        is applied to each edited root (Otzaria's order). Each edited root is
        a core form of the same walk's trie, so its affixes are derived from
        the edited root itself, as Otzaria's `word_to_pattern` does (final
        letter base form, root length, verb suffixes). An edit of the last
        character (substituted, or a letter inserted at the end) is
        Otzaria's typo wildcard, no letter: such a root takes no final-letter
        or final-he rule and no Aramaic swap, verb suffixes are allowed, and
        any letter (a final one too) may precede a suffix.
        When such a word's expansion overflows the cap, Otzaria's branch
        priority (`collect_ranked`, 653781c) decides: the forms matched
        without a typo first, then the sampled list, then the edits (the
        walk's overflow rank; tantivy walks shortest first and sorts by the
        rank only on overflow, so nothing changes while every match fits).
        Vocalized, the edits come from the mark-free base and match under
        any marks (Otzaria's free-mark edit branches), no Aramaic swap.
        FtsLib mode is unchanged (it has no typo option).
      - `full_edit1`: edit distance 1 for every ≥4-letter word in every
        combination; 3 letters only the confusions.
      The edit distance is edit states of the walk automaton's core phase;
      the sampled list and the 7.0.1 edit roots are core forms of the same
      walk's trie. Either way one
      walk per word, shortest-first and capped, with the matched-terms sink.
      Not ported: Otzaria's char budgets (`MAX_PATTERN_CHARS`,
      `MAX_TYPO_EDIT_CHARS`) and the edit-root count cap, which only trim
      regex text it compiles; so its 7.0.1 fixes for options narrowing
      each other (Aramaic prefixes as one lead, ccefc81 / bf684bc) hold
      here by construction (one walk, no text budget), tested with
      Otzaria's cases.
    - **Plain fast path**: a word whose options only add core forms (none,
      ktiv, Aramaic endings, the typo list and edit roots) walks the core trie alone, with
      no per-byte option checks.
  - **Length limits are set by the caller** (Otzaria), as plain ints; unset
    means the default:

    | Option | Default |
    |---|---|
    | `PrefixMaxLetters` | 3 (5 for a word of ≤3 letters) |
    | `SuffixMaxLetters` | 5 (7 for a short word) |
    | `PartOfWordMaxLetters` | 3 per side (2 for 4+-letter words) |
    | `GrammarPrefixMaxLetters` | none (Otzaria's full set, ≤5 letters) |
  - **Wildcard** (`*`, `?`) with no FtsLib limit (appendix F): any number
    of letters (one included), a `*` matches any number of characters, any
    number of `?`s; the walk cap (`max_expanded_terms`, shortest first, one
    cap across segments) is the only limit. Rejected (the slot is skipped):
    only a pattern with no required letter (`*`, `?`, every letter
    optional), which would match every term. Named difference from FtsLib
    (see "Differences from FtsLib").
- **Words + flags, no query syntax (appendix H).** The library reads no
  query syntax: each app parses its own (`*`, `?`, `~N`, `%`, `-`, `|`,
  `"..."`, `>N`, `/regex/`) into words with flags. What stays in the
  library is text normalisation (`query_terms.rs` `word_terms`): the word
  rule cuts a word into sub-words exactly as the index tokenizer (maqaf,
  punctuation; `*` / `?` count as word chars in a wildcard), quotes and
  marks fold as in the index, and a literal of 128 bytes or more is
  `QueryTerm::Unindexed` (no term, one position, see the proximity item).
  On an index that keeps marks a plain word keeps its typed nikud /
  te'amim (vocalized search). The paired-reading reduction `(X) [Y]` -> Y
  is a host text helper (`se_reduce_paired_readings`). FtsLib's syntax
  parser lives in the test-only crate `test-support/ftslib-syntax`
  (`tokenize_query`, `quoted_phrases`, `terms(q)`), and in the C# demo's
  `Host/FtsQuerySyntax.cs`.
- **User regex queries `/.../`** (`user_regex.rs`, Otzaria's
  `user_regex.rs` `parse` / `fold_pattern` / `prepare_term_part` and its
  `term_automaton`; the app decides a regex and its kind (ABI 48: the
  `user_regex` option and `se_user_regex_kind` are gone) and sends one
  `regex` word per word, or `line_regex` for the line kind, always the BARE
  pattern: the `/.../` slashes are the app's syntax, the app strips them and
  the engine never sees, checks or adds a slash (ABI 66; Otzaria's
  `parse_user_regex` is available to it as the text helper
  `user_regex_plan` on the bare pattern); not in C# (the C# package supports only what KitveiHakodesh's UI uses, so it has none)):
  - Detected when the trimmed query is longer than 2 chars, starts and ends
    with `/` and has no slash next to a space between the outer slashes
    (`/a/ /b/` is two words). The whole query is the regex, on its own:
    word options, distance, negative query and phrase alternatives do not
    apply (as Otzaria). An invalid pattern (syntax, over 300 chars, only
    anchors/spaces, too complex) is searched as plain text with every
    option, as Otzaria's app does (the Dart demo asks the kind first).
  - Folded like the index text (marks dropped, maqaf/paseq a space, quotes
    ASCII, presentation forms decomposed), parsed case-insensitively in the
    Rust `regex` dialect, edge word boundaries and spaces dropped, split on
    whitespace separators (a space run, `\s`, `\s+`). An edge `^` / `$`
    anchors the LINE (Otzaria 7.0.0, issue #35): the pattern becomes a
    line pattern (below); an anchor on the wrong edge (`/$a/`, `/a^/`) is
    invalid.
  - Each word compiles like Otzaria's: classes narrowed to its term
    alphabet (quotes, digits, a-z, Hebrew letters), lazy made greedy,
    bounded repeats above 7 unbounded (a second, aggressive pass when the
    cost is too high), an anchored dense DFA (`regex-automata`), and a
    verifier (`\A(?:narrowed)\z`) when relaxing let in more terms.
    The DFA is walked over the term dictionary (`GroupSpec::Regex`,
    `HebrewRegexQuery`), whole-term, quote transparent, verified at each
    match, with the matched-terms sink. One word (Otzaria's `Word`): that
    term set. Several words (`/abc de.*/`): each its own word walk (cap,
    sink, shortest first), AND-ed like plain words, anywhere in the line and
    in any order; distance and order only from the search's distance options
    (`max_word_distance`, `require_ordered`, `proximity`; with positions
    from the postings, without them checked on the text by the locator).
    (ABI 46; was `"sequence"`.)
  - A regex word is just a per-word flag + an FST walk (bare pattern; the
    slashes are the app's syntax). The engine hardcodes NO proximity or order
    for regex words: several are AND-ed like plain words and only the search's
    proximity options place them, set by the app if it wants (an app that
    wants Otzaria's adjacent ordered `Sequence` sets an ordered proximity with
    gaps 0; `USAGE-CAPABILITIES-API.md` appendix E). Otzaria's book-view
    matcher (`UserRegexMatcher`) and its `user_regex_plan` helper keep its kinds.
  - Deviations, named: the cap is ours (`max_expanded_terms`, default 2000, shortest first,
    like every walk) where Otzaria takes up to 10000 terms (a sequence
    8192 per word) in dictionary order under postings budgets, and reports
    `truncated`; ours reports the cap through the search's truncation flag. Narrowing to Otzaria's term
    alphabet means a letter outside it, literal or class (an accented
    Latin letter, Cyrillic, Greek), never matches (as Otzaria). A byte
    class (`(?-u:...)`) is invalid, as Otzaria. The low-level request's
    `{"kind":"regex","pattern":...}` takes a pattern as is (no folding, no
    case folding, no 300-char limit; still whole-term and size-bounded). Otzaria's sequence may also continue onto the next line: that
    part is deferred with cross-line matching. An index that keeps marks
    reads the term marks as zero width (`MarkFree`), so the folded pattern
    matches what it matches on the mark-stripped index.
  - Otzaria's `Line` kind (`CrossSpace`: an explicit space class such as
    `[ ,]`, an edge `^` / `$`, inner anchors or `\b`, a wildcard-only word among several) is
    NOT a library search (ABI 45): `search` / `se_search` fail with an unsupported error
    naming the line regex. It runs in one book's text, the book view: Otzaria's
    `prepareUserRegexMatcher` / `find_matches` (`otzaria-compat/src/text/api.rs`
    `UserRegexMatcher`, C ABI `se_matcher_open` kind `user_regex`), ported as Otzaria does
    it (`hebrew-fts/src/line_regex.rs`: `LinePlan`, `LineView`). The app tells the
    user before searching. Why: Otzaria's library
    path counted unverified candidates in its totals and its full scan returned nothing; no
    host but our Dart demo fed it (KitveiHakodesh and C# never use it), so the candidate /
    full-scan feed (`seforim-engine/src/line_search.rs`, `se_search_line_*`) was removed.
    - Plan: the regex with a word boundary implied on each edge that can
      be a word char, plus a prefilter without word-boundary assertions;
      run on Otzaria's line view (markup removed, nikud / te'amim dropped,
      maqaf / paseq / sof pasuq / nun hafukha / `|` a space, spaces
      collapsed, quotes ASCII, presentation forms decomposed, lowercase),
      with a map from the view back to UTF-16 offsets. Word breaks follow
      the index's scanner (issue #15): a tag breaks where the scanner breaks
      (block tags, `<sup>` / `<sub>` unless a hanging letter mid-word),
      other tags vanish, and every entity or bare `&` is a space (Otzaria's
      view drops non-space entities and keeps a bare `&`; that would glue
      words the index keeps apart, so a pattern cannot match a literal `&`).
    - Line anchors (issue #35, Otzaria 7.0.0 as is): `^` / `$` (also
      `(?m)`) hold at the line view's edges AND past leading numbering
      (`(x) ` / `[x] `) or before closing numbering (`{x}`), the edges
      `line_edges::content_range` finds; a `[x]` glued to the word is part
      of it and is not skipped. One match per anchor: where the pattern
      holds past the enumerator, the match needing the raw edge is dropped
      (matches that need no anchor stay), so the enumerator is not marked.
  - Measured (full index, C# demo `count --regex` before the C# package
    dropped user regex, positions / no
    positions): a one-word pattern with `?` 102,774 lines in 209 / 284 ms;
    a broad `.*` word (capped) 707,649 lines in 285 / 216 ms; a two-word
    sequence 15,228 lines in 122 ms / 0.05-0.12 min (20k texts fetched from SQLite and validated; run to run); a leading
    class `[...]+` suffix 44,780 lines in 0.04 min; `\w{2,5}` (capped)
    6,265,804 lines in 0.07 / 0.05 min; a verified `\w{1,30}` + suffix
    44,780 lines in 0.08 / 0.04 min.
- **Snippet locator.** A step-for-step port of FtsLib's
  `PreparedQueryGroups`, `SnippetWindowLocator` and `SnippetDescriptor`.
  Offsets are UTF-16 (.NET/JS string indices).

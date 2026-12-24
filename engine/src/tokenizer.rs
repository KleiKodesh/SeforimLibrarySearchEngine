//! Tokenization: how text becomes words, the same way for the index and for queries.
//!
//! - [`character_classifier`]: what each character is (letter, nikud, ta'am, quote, invisible).
//! - [`html_tokenizer`]: a book line's HTML into words, with each word's place in the source.
//! - [`plain_text_tokenizer`]: plain text (a query) into words, and the word normalizer.
//! - [`index_tokenizer`]: the HTML tokenizer plugged into the index (tantivy).

pub mod character_classifier {
//! The per-character text rules shared by every path that normalizes text:
//! the indexing/snippet scanner and the query parser. Change a rule here and
//! every path picks it up: the index, the highlighter and the query parser
//! stay in lockstep.
//!
//! The word rules are Otzaria's tokenizer (`hebrew_tokenizer.rs`,
//! `hebrew_query.rs` of otzaria_search_engine v5.0.0), which FtsLib follows
//! too (`HebrewChars.cs`). Non-ASCII code points are written numerically.

/// Hebrew letters alef-tav (U+05D0..U+05EA, final forms included).
#[inline(always)]
pub fn is_hebrew_letter(c: char) -> bool {
    ('\u{05D0}'..='\u{05EA}').contains(&c)
}

/// Otzaria `is_attached_mark`: Hebrew points and te'amim (U+0591..U+05C7)
/// except maqaf (U+05BE), paseq (U+05C0), sof pasuq (U+05C3) and nun
/// hafukha (U+05C6).
#[inline(always)]
pub fn is_attached_mark(c: char) -> bool {
    ('\u{0591}'..='\u{05C7}').contains(&c) && !matches!(c, '\u{05BE}' | '\u{05C0}' | '\u{05C3}' | '\u{05C6}')
}

/// Otzaria `is_word_mark`: an attached Hebrew mark, a general combining mark
/// (U+0300..U+036F) or U+FB1E. Marks belong to the word they sit on but never
/// start one; the text keeps them only on an index that keeps marks (U+FB1E
/// never).
#[inline(always)]
pub fn is_word_mark(c: char) -> bool {
    is_attached_mark(c) || ('\u{0300}'..='\u{036F}').contains(&c) || c == '\u{FB1E}'
}

/// Otzaria `is_invisible_char`: zero-width and bidi controls (U+200B..U+200F,
/// U+202A..U+202E, U+2066..U+2069, U+FEFF).
#[inline(always)]
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Otzaria `is_transparent`: chars that neither break a word nor belong to
/// it (letter, period, letter, period, letter is one word of three letters):
/// `* [ ] ^ $ \ + . ~`, backtick, and the invisible chars.
#[inline(always)]
pub fn is_transparent(c: char) -> bool {
    matches!(c, '*' | '[' | ']' | '^' | '$' | '\\' | '+' | '.' | '~' | '`') || is_invisible(c)
}

/// Otzaria `is_geresh`: `'`, geresh U+05F3 and the typographic single
/// quotes U+2018 / U+2019. Normalized to `'`.
#[inline(always)]
pub fn is_geresh(c: char) -> bool {
    matches!(c, '\'' | '\u{05F3}' | '\u{2018}' | '\u{2019}')
}

/// Otzaria `is_gershayim`: `"`, gershayim U+05F4 and the typographic double
/// quotes U+201C / U+201D. Normalized to `"`.
#[inline(always)]
pub fn is_gershayim(c: char) -> bool {
    matches!(c, '"' | '\u{05F4}' | '\u{201C}' | '\u{201D}')
}

/// A geresh or a gershayim ([`is_geresh`], [`is_gershayim`]).
#[inline(always)]
pub fn is_quote(c: char) -> bool {
    is_geresh(c) || is_gershayim(c)
}

/// The quote bytes a normalized term can hold (`'` and `"`).
#[inline(always)]
pub fn is_term_quote_byte(b: u8) -> bool {
    b == b'\'' || b == b'"'
}

/// The quote chars a normalized term can hold (`'` and `"`).
#[inline(always)]
pub fn is_term_quote(c: char) -> bool {
    c == '\'' || c == '"'
}

/// Otzaria `is_word_char`: a Hebrew letter, an ASCII letter or digit, or any
/// other non-ASCII alphanumeric char (letters and digits of every script:
/// no Hebrew/Latin split) or word mark.
#[inline(always)]
pub fn is_word_char(c: char) -> bool {
    if is_hebrew_letter(c) || c.is_ascii_alphanumeric() {
        return true;
    }
    !c.is_ascii() && (c.is_alphanumeric() || is_word_mark(c))
}

/// Otzaria `starts_token`: a word char that may start a word (not a mark).
/// Also what counts as a letter of a word (marks and quotes do not).
#[inline(always)]
pub fn starts_word(c: char) -> bool {
    if is_hebrew_letter(c) || c.is_ascii_alphanumeric() {
        return true;
    }
    !c.is_ascii() && c.is_alphanumeric() && !is_word_mark(c)
}

/// Otzaria `fold_presentation_form`: Hebrew presentation forms (U+FB1D..U+FB4F)
/// as their letters and marks.
pub fn fold_presentation_form(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{FB1D}' => "\u{05D9}\u{05B4}",
        '\u{FB1E}' => "",
        '\u{FB1F}' => "\u{05F2}\u{05B7}",
        '\u{FB20}' => "\u{05E2}",
        '\u{FB21}' => "\u{05D0}",
        '\u{FB22}' => "\u{05D3}",
        '\u{FB23}' => "\u{05D4}",
        '\u{FB24}' => "\u{05DB}",
        '\u{FB25}' => "\u{05DC}",
        '\u{FB26}' => "\u{05DD}",
        '\u{FB27}' => "\u{05E8}",
        '\u{FB28}' => "\u{05EA}",
        '\u{FB2A}' => "\u{05E9}\u{05C1}",
        '\u{FB2B}' => "\u{05E9}\u{05C2}",
        '\u{FB2C}' => "\u{05E9}\u{05BC}\u{05C1}",
        '\u{FB2D}' => "\u{05E9}\u{05BC}\u{05C2}",
        '\u{FB2E}' => "\u{05D0}\u{05B7}",
        '\u{FB2F}' => "\u{05D0}\u{05B8}",
        '\u{FB30}' => "\u{05D0}\u{05BC}",
        '\u{FB31}' => "\u{05D1}\u{05BC}",
        '\u{FB32}' => "\u{05D2}\u{05BC}",
        '\u{FB33}' => "\u{05D3}\u{05BC}",
        '\u{FB34}' => "\u{05D4}\u{05BC}",
        '\u{FB35}' => "\u{05D5}\u{05BC}",
        '\u{FB36}' => "\u{05D6}\u{05BC}",
        '\u{FB38}' => "\u{05D8}\u{05BC}",
        '\u{FB39}' => "\u{05D9}\u{05BC}",
        '\u{FB3A}' => "\u{05DA}\u{05BC}",
        '\u{FB3B}' => "\u{05DB}\u{05BC}",
        '\u{FB3C}' => "\u{05DC}\u{05BC}",
        '\u{FB3E}' => "\u{05DE}\u{05BC}",
        '\u{FB40}' => "\u{05E0}\u{05BC}",
        '\u{FB41}' => "\u{05E1}\u{05BC}",
        '\u{FB43}' => "\u{05E3}\u{05BC}",
        '\u{FB44}' => "\u{05E4}\u{05BC}",
        '\u{FB46}' => "\u{05E6}\u{05BC}",
        '\u{FB47}' => "\u{05E7}\u{05BC}",
        '\u{FB48}' => "\u{05E8}\u{05BC}",
        '\u{FB49}' => "\u{05E9}\u{05BC}",
        '\u{FB4A}' => "\u{05EA}\u{05BC}",
        '\u{FB4B}' => "\u{05D5}\u{05B9}",
        '\u{FB4C}' => "\u{05D1}\u{05BF}",
        '\u{FB4D}' => "\u{05DB}\u{05BF}",
        '\u{FB4E}' => "\u{05E4}\u{05BF}",
        '\u{FB4F}' => "\u{05D0}\u{05DC}",
        _ => return None,
    })
}

/// Otzaria's `MAX_TOKEN_BYTES` (its `RemoveLongFilter::limit(128)`, FtsLib
/// `HebrewChars.MaxTermBytes`): a word whose term (normalized, before
/// lowercasing, quotes included) has this many UTF-8 bytes or more is not
/// indexed. It is still a word: it takes its position.
pub const MAX_TERM_BYTES: usize = 128;

/// True when a term of `bytes` UTF-8 bytes is indexed (tantivy's
/// `RemoveLongFilter` keeps `len < limit`).
#[inline(always)]
pub fn is_indexable_len(bytes: usize) -> bool {
    bytes < MAX_TERM_BYTES
}

/// Otzaria `is_taam_mark` (vocalized search classes): every attached mark
/// that is not nikud ([`is_nikud`]): the cantillation marks U+0591..U+05AF,
/// meteg U+05BD and the upper / lower dots U+05C4 / U+05C5.
#[inline(always)]
pub fn is_taam(c: char) -> bool {
    is_attached_mark(c) && !is_nikud(c)
}

/// Otzaria `is_nikud_mark` (vocalized search classes): the vowel points
/// U+05B0..U+05BB, dagesh / mappiq U+05BC, rafe U+05BF, the shin / sin dots
/// U+05C1 / U+05C2 and qamatz qatan U+05C7.
#[inline(always)]
pub fn is_nikud(c: char) -> bool {
    matches!(c, '\u{05B0}'..='\u{05BC}' | '\u{05BF}' | '\u{05C1}' | '\u{05C2}' | '\u{05C7}')
}

/// The general combining marks U+0300..U+036F: kept in the terms of an index
/// that keeps marks, never nikud or te'amim (Otzaria: always free in a
/// vocalized search).
#[inline(always)]
pub fn is_combining_mark(c: char) -> bool {
    ('\u{0300}'..='\u{036F}').contains(&c)
}

/// A mark an index that keeps marks holds inside its terms: an attached
/// Hebrew mark or a general combining mark ([`is_word_mark`] without
/// U+FB1E, which the word rule drops).
#[inline(always)]
pub fn is_term_mark(c: char) -> bool {
    is_attached_mark(c) || is_combining_mark(c)
}

/// The term marks ([`is_term_mark`]) as code point ranges: the zero-width
/// characters of a marks-keeping dictionary's walks and caps. The separators
/// inside U+0591..U+05C7 (maqaf, paseq, sof pasuq, nun hafukha) never occur
/// inside a term, so the whole range can be given.
pub const TERM_MARK_RANGES: [(char, char); 2] = [('\u{0300}', '\u{036F}'), ('\u{0591}', '\u{05C7}')];

/// Otzaria `contains_attached_marks`: the line carries at least one attached
/// mark (only such lines are in Otzaria's vocalized field, `textVocalized`).
pub fn contains_attached_marks(text: &str) -> bool {
    text.chars().any(is_attached_mark)
}

/// `term` without its term marks ([`is_term_mark`]).
pub fn strip_term_marks(term: &str) -> std::borrow::Cow<'_, str> {
    if term.chars().any(is_term_mark) {
        std::borrow::Cow::Owned(term.chars().filter(|&c| !is_term_mark(c)).collect())
    } else {
        std::borrow::Cow::Borrowed(term)
    }
}

/// The Unicode canonical combining class of a term mark (Unicode 16
/// `UnicodeData.txt`); 0 for every other char (letters, digits, quotes).
/// Marks are kept in canonical order (stable by this class) in the terms of
/// an index that keeps marks and in the typed words, so the order a text
/// or a user put two marks of one letter in does not matter.
pub fn combining_class(c: char) -> u8 {
    match c {
        '\u{0300}'..='\u{0314}' => 230,
        '\u{0315}' => 232,
        '\u{0316}'..='\u{0319}' => 220,
        '\u{031A}' => 232,
        '\u{031B}' => 216,
        '\u{031C}'..='\u{0320}' => 220,
        '\u{0321}'..='\u{0322}' => 202,
        '\u{0323}'..='\u{0326}' => 220,
        '\u{0327}'..='\u{0328}' => 202,
        '\u{0329}'..='\u{0333}' => 220,
        '\u{0334}'..='\u{0338}' => 1,
        '\u{0339}'..='\u{033C}' => 220,
        '\u{033D}'..='\u{0344}' => 230,
        '\u{0345}' => 240,
        '\u{0346}' => 230,
        '\u{0347}'..='\u{0349}' => 220,
        '\u{034A}'..='\u{034C}' => 230,
        '\u{034D}'..='\u{034E}' => 220,
        '\u{034F}' => 0,
        '\u{0350}'..='\u{0352}' => 230,
        '\u{0353}'..='\u{0356}' => 220,
        '\u{0357}' => 230,
        '\u{0358}' => 232,
        '\u{0359}'..='\u{035A}' => 220,
        '\u{035B}' => 230,
        '\u{035C}' => 233,
        '\u{035D}'..='\u{035E}' => 234,
        '\u{035F}' => 233,
        '\u{0360}'..='\u{0361}' => 234,
        '\u{0362}' => 233,
        '\u{0363}'..='\u{036F}' => 230,
        '\u{0591}' => 220,
        '\u{0592}'..='\u{0595}' => 230,
        '\u{0596}' => 220,
        '\u{0597}'..='\u{0599}' => 230,
        '\u{059A}' => 222,
        '\u{059B}' => 220,
        '\u{059C}'..='\u{05A1}' => 230,
        '\u{05A2}'..='\u{05A7}' => 220,
        '\u{05A8}'..='\u{05A9}' => 230,
        '\u{05AA}' => 220,
        '\u{05AB}'..='\u{05AC}' => 230,
        '\u{05AD}' => 222,
        '\u{05AE}' => 228,
        '\u{05AF}' => 230,
        '\u{05B0}' => 10,
        '\u{05B1}' => 11,
        '\u{05B2}' => 12,
        '\u{05B3}' => 13,
        '\u{05B4}' => 14,
        '\u{05B5}' => 15,
        '\u{05B6}' => 16,
        '\u{05B7}' => 17,
        '\u{05B8}' => 18,
        '\u{05B9}'..='\u{05BA}' => 19,
        '\u{05BB}' => 20,
        '\u{05BC}' => 21,
        '\u{05BD}' => 22,
        '\u{05BF}' => 23,
        '\u{05C1}' => 24,
        '\u{05C2}' => 25,
        '\u{05C4}' => 230,
        '\u{05C5}' => 220,
        '\u{05C7}' => 18,
        _ => 0,
    }
}

/// Appends the term mark `mark` to `text` in canonical order: before the
/// marks at the end of `text` whose combining class is greater (a stable
/// insertion sort of each mark run, Unicode's canonical ordering). Returns
/// nothing; the caller counts bytes. The combining grapheme joiner
/// ([`is_grapheme_joiner`]) is dropped: it only blocks canonical reordering
/// in the source text, so a term (and a typed word) never holds it and the
/// two mark orders around it give one term. It stays inside the word's span
/// (the scanner's offsets count it).
pub fn push_mark_canonical(text: &mut String, mark: char) {
    if is_grapheme_joiner(mark) {
        return;
    }
    let class = combining_class(mark);
    if class == 0 {
        text.push(mark);
        return;
    }
    let mut at = text.len();
    for (i, c) in text.char_indices().rev() {
        let k = combining_class(c);
        if k <= class || k == 0 {
            break;
        }
        at = i;
    }
    text.insert(at, mark);
}

/// U+034F COMBINING GRAPHEME JOINER: a general combining mark of class 0
/// that texts put between two marks to keep their order (issue #2 H02).
/// Dropped from every term and typed word ([`push_mark_canonical`]).
#[inline(always)]
pub fn is_grapheme_joiner(c: char) -> bool {
    c == '\u{034F}'
}

/// `term` with the marks of each letter in canonical order (see
/// [`push_mark_canonical`]); a grapheme joiner is dropped.
pub fn canonical_marks(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for c in term.chars() {
        if is_term_mark(c) {
            push_mark_canonical(&mut out, c);
        } else {
            out.push(c);
        }
    }
    out
}
}

pub mod html_tokenizer {
//! The text scanner: FtsLib's `HtmlWordScanner.cs` HTML layer with Otzaria's
//! word rule (`hebrew_tokenizer.rs`), which FtsLib follows too.
//!
//! Single-pass HTML-aware word scanner. Handles tag detection, entity skipping
//! and Otzaria's word boundaries, normalization and paired readings. Every
//! word is reported with its raw source span (byte AND UTF-16 offsets into the
//! original string), its normalized form and its position.
//!
//! The C# original indexes strings by UTF-16 code units; this port walks the
//! UTF-8 bytes carrying both byte and UTF-16 offsets, emitting byte offsets
//! (natural for Rust slicing / tantivy) alongside UTF-16 offsets (what the JS
//! frontend and the C# descriptors use). `dev/engine-tests/units/tokenizer/html_tokenizer/reference.rs` computes the
//! same output with Otzaria's own functions; a property test keeps them equal.

use crate::tokenizer::character_classifier::{self, is_quote, is_transparent, is_word_char, starts_word};
use crate::tokenizer::plain_text_tokenizer::{is_reading_suffix, Normalized, Normalizer};

/// Maximum number of chars accumulated for a tag name (as in the C# original).
pub(crate) const TAG_NAME_CAP: usize = 16;

/// A word's location, reported to the scan callback. The normalized form is
/// passed separately as `&str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordSpan {
    /// Byte index of the first char of the word in the original string.
    pub byte_start: usize,
    /// Byte index where the next visible element after the word starts (the
    /// separator, a quote or transparent char left out of the word, an
    /// entity's `&`, a block tag's `>`, or the end of the text): inline tags
    /// right after the word are inside its span.
    pub byte_end: usize,
    /// Same span in UTF-16 code units (C#/JS string indices).
    pub utf16_start: usize,
    /// UTF-16 end, exclusive.
    pub utf16_end: usize,
    /// Visible width of the text before the word (chars outside tags in
    /// UTF-16 units, an entity 1, word marks 0). Used by the snippet window
    /// locator to measure window length without re-scanning.
    pub visible_start: usize,
    /// UTF-16 length of the word's quote-free, mark-free term (FtsLib's term,
    /// its `NormLen`): the word's visible width.
    pub letters: usize,
    /// UTF-8 bytes of the term before lowercasing, quotes included, marks
    /// not (also when they are kept): what Otzaria's `RemoveLongFilter`
    /// measures on its plain field. At [`character_classifier::MAX_TERM_BYTES`] or more the
    /// word is not indexed (it keeps its position).
    pub term_bytes: usize,
    /// The word's position: one per word, except the second reading of a
    /// paired reading `(X) [Y]`, which takes X's position (Otzaria).
    pub position: usize,
}

/// Scans `text` and calls `on_word(normalized, span)` for each word, in order.
pub fn scan(text: &str, on_word: impl FnMut(&str, WordSpan)) -> usize {
    scan_with(text, false, on_word)
}

/// A quote or transparent char after a word, not yet known to belong to it.
#[derive(Clone, Copy)]
struct PendingChar {
    c: char,
    byte: usize,
    utf16: usize,
}

/// After a word X preceded by `(`: how far the text matches `) [` (Otzaria
/// `paired_reading_after`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gap {
    None,
    /// reading suffix chars, then `)`
    Suffix,
    /// whitespace, then `[`
    Space,
    /// right after `[`: the next element must start Y
    Open,
}

/// Word state of the scanner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Outside,
    InWord,
    /// a word followed by quotes / transparent chars (in `pending`)
    Pending,
}

struct Scan<'f, F: FnMut(&str, WordSpan) -> bool> {
    on_word: &'f mut F,
    /// `on_word` returned false: the caller has every word it needs.
    stopped: bool,
    /// Light scan: the fast paths keep no normalized text (`on_word` then
    /// gets a word that is not the token's; spans and counts are exact).
    light: bool,
    normalizer: Normalizer,
    norm: Normalized,
    state: State,
    start_byte: usize,
    start_utf16: usize,
    start_visible: usize,
    pending: Vec<PendingChar>,
    geresh_n: usize,
    gershayim_n: usize,
    first_quote: usize,
    first_is_geresh: bool,
    /// char of the last visible element (a break is a space)
    prev: char,
    /// the current word follows `(`
    after_paren: bool,
    /// the current word follows `) [` of a word in `(`: a second reading
    second_reading: bool,
    gap: Gap,
    /// a second reading waiting for its `]`
    held: Option<(String, WordSpan)>,
    words: usize,
}

impl<F: FnMut(&str, WordSpan) -> bool> Scan<'_, F> {
    /// Feeds a visible element outside any word to the paired-reading checks.
    #[inline]
    fn after_word(&mut self, c: char) {
        if self.held.is_some() {
            if is_reading_suffix(c) {
                return;
            }
            self.release(c == ']');
        }
        self.gap = match (self.gap, c) {
            (Gap::None, _) => Gap::None,
            (Gap::Suffix, ')') => Gap::Space,
            (Gap::Suffix, c) if is_reading_suffix(c) => Gap::Suffix,
            (Gap::Space, '[') => Gap::Open,
            (Gap::Space, c) if c.is_whitespace() => Gap::Space,
            _ => Gap::None,
        };
    }

    /// Emits the held second reading: at its first reading's position when
    /// its `]` came, else at its own.
    fn release(&mut self, paired: bool) {
        if let Some((text, mut span)) = self.held.take() {
            span.position = if paired {
                self.words - 1
            } else {
                self.words += 1;
                self.words - 1
            };
            self.stopped |= !(self.on_word)(&text, span);
        }
    }

    /// An element outside a word: the paired-reading checks, then maybe a new
    /// word.
    #[inline]
    fn outside(&mut self, c: char, byte: usize, utf16: usize, visible: usize) {
        let open = self.gap == Gap::Open;
        self.after_word(c);
        if starts_word(c) {
            self.state = State::InWord;
            self.start_byte = byte;
            self.start_utf16 = utf16;
            self.start_visible = visible;
            self.after_paren = self.prev == '(';
            self.second_reading = open;
            self.gap = Gap::None;
            self.norm.text.clear();
            self.norm.term_bytes = 0;
            self.norm.letters = 0;
            self.normalizer.push(&mut self.norm, c);
        }
    }

    /// Ends the current word at raw `(byte, utf16)`.
    fn finish(&mut self, byte: usize, utf16: usize) {
        self.state = State::Outside;
        let span = WordSpan {
            byte_start: self.start_byte,
            byte_end: byte,
            utf16_start: self.start_utf16,
            utf16_end: utf16,
            visible_start: self.start_visible,
            letters: self.norm.letters,
            term_bytes: self.norm.term_bytes,
            position: 0,
        };
        if self.second_reading {
            self.held = Some((self.norm.text.clone(), span));
        } else {
            self.words += 1;
            self.stopped |= !(self.on_word)(&self.norm.text, WordSpan { position: self.words - 1, ..span });
        }
        self.gap = if self.after_paren { Gap::Suffix } else { Gap::None };
    }

    /// A non-word element (or the end of the text, `c` = None) after the
    /// current word: ends it per Otzaria (a trailing geresh is kept).
    fn end_word(&mut self, at_byte: usize, at_utf16: usize) {
        match self.state {
            State::Outside => {}
            State::InWord => self.finish(at_byte, at_utf16),
            State::Pending => {
                let from = if self.first_is_geresh {
                    let q = self.pending[self.first_quote];
                    self.normalizer.push(&mut self.norm, q.c);
                    self.first_quote + 1
                } else {
                    0
                };
                let (b, u) = self.pending.get(from).map_or((at_byte, at_utf16), |p| (p.byte, p.utf16));
                self.finish(b, u);
                self.replay(from);
            }
        }
    }

    /// Feeds the pending chars from `from` on (left out of the word) to the
    /// paired-reading checks.
    fn replay(&mut self, from: usize) {
        for k in from..self.pending.len() {
            let c = self.pending[k].c;
            self.after_word(c);
        }
    }

    /// One visible char (a break is `' '` with `is_break`).
    #[inline]
    fn element(&mut self, c: char, byte: usize, utf16: usize, visible: usize) {
        match self.state {
            State::Outside => self.outside(c, byte, utf16, visible),
            State::InWord => {
                if is_word_char(c) {
                    self.normalizer.push(&mut self.norm, c);
                } else if is_quote(c) || is_transparent(c) {
                    self.pending.clear();
                    self.geresh_n = 0;
                    self.gershayim_n = 0;
                    self.first_is_geresh = false;
                    self.state = State::Pending;
                    self.pend(c, byte, utf16);
                } else {
                    self.finish(byte, utf16);
                    self.outside(c, byte, utf16, visible);
                }
            }
            State::Pending => {
                if is_quote(c) || is_transparent(c) {
                    self.pend(c, byte, utf16);
                } else if is_word_char(c) {
                    if matches!((self.geresh_n, self.gershayim_n), (0, 0) | (1, 0) | (2, 0) | (0, 1)) {
                        for k in 0..self.pending.len() {
                            let p = self.pending[k].c;
                            self.normalizer.push(&mut self.norm, p);
                        }
                        self.normalizer.push(&mut self.norm, c);
                        self.state = State::InWord;
                    } else {
                        let first = self.pending[0];
                        self.finish(first.byte, first.utf16);
                        self.replay(0);
                        self.outside(c, byte, utf16, visible);
                    }
                } else {
                    self.end_word(byte, utf16);
                    self.outside(c, byte, utf16, visible);
                }
            }
        }
        self.prev = c;
    }

    #[inline]
    fn pend(&mut self, c: char, byte: usize, utf16: usize) {
        if is_quote(c) {
            if self.geresh_n + self.gershayim_n == 0 {
                self.first_quote = self.pending.len();
                self.first_is_geresh = character_classifier::is_geresh(c);
            }
            if character_classifier::is_geresh(c) {
                self.geresh_n += 1;
            } else {
                self.gershayim_n += 1;
            }
        }
        self.pending.push(PendingChar { c, byte, utf16 });
    }
}

/// [`scan`], keeping the word marks (nikud, te'amim) in the normalized text
/// when `keep_marks` (the marked index flavour).
///
/// Rules (Otzaria's tokenizer; FtsLib follows it):
/// - A word starts at a letter or digit of any script (Hebrew, ASCII, and
///   every other alphanumeric char; no Hebrew/Latin split) and runs over
///   letters, digits and word marks. It has any length, one letter included.
/// - Transparent chars (`. [ ] * ~ ^ $ \ +`, backtick, zero-width and bidi
///   controls) between word chars join them and are dropped. A run of quotes
///   between word chars joins them when it is one geresh (kept as `'`), two
///   gereshes or one gershayim (kept as `"`); typographic quotes count as
///   geresh / gershayim. After a word a geresh is kept (`'`), a gershayim
///   is not.
/// - Hebrew presentation forms fold to their letters; marks are dropped
///   unless kept; the term is lowercased (every script).
/// - The second reading of `(X) [Y]` takes X's position.
/// - HTML (FtsLib): inline tags are transparent (a word continues across
///   them); block tags and `sup`/`sub` end the word, except a `<sup>` holding
///   a vocalized Hebrew letter set mid-word ([`is_transparent_sup`]); every entity (or a bare
///   `&`) is a separator kept outside the word's span.
/// - A word whose term has [`character_classifier::MAX_TERM_BYTES`] bytes or more is still
///   reported (it is a word for positions and distances); the index
///   tokenizer leaves it out of the terms.
pub fn scan_with(text: &str, keep_marks: bool, on_word: impl FnMut(&str, WordSpan)) -> usize {
    scan_counted(text, keep_marks, false, on_word).0
}

/// The char that separates the parts of a text built of several parts
/// ([`scan_parts`]). Read as a part break only by an index whose schema opts
/// in (the `*_parts` tokenizers); elsewhere it is a plain separator, as before.
pub const LINE_PART_BREAK: char = '\u{001F}';

/// The positions skipped at each part break: no phrase, distance or word
/// window of a realistic size spans two parts.
pub const LINE_PART_GAP: usize = 1024;

/// The first part of a text built of parts: the text up to its first
/// [`LINE_PART_BREAK`] (the whole text when it has none).
pub fn first_part(text: &str) -> &str {
    text.find(LINE_PART_BREAK).map_or(text, |at| &text[..at])
}

/// Joins a text and its further parts with [`LINE_PART_BREAK`]: the text
/// a host feeds (and gives back for snippets) for a document built of parts.
pub fn join_parts<S: AsRef<str>>(text: &str, parts: &[S]) -> String {
    let mut out = String::with_capacity(text.len() + parts.iter().map(|p| p.as_ref().len() + 1).sum::<usize>());
    out.push_str(text);
    for part in parts {
        out.push(LINE_PART_BREAK);
        out.push_str(part.as_ref());
    }
    out
}

/// [`scan_with`] that reads the text as parts when `parts` (an index whose
/// schema opts in): each [`LINE_PART_BREAK`] ends the part (no word, tag,
/// entity or paired reading continues across it) and the next part's words
/// start [`LINE_PART_GAP`] positions further on. The break counts as one
/// visible separator char. `parts` false is exactly [`scan_with`].
pub fn scan_parts(text: &str, keep_marks: bool, parts: bool, on_word: impl FnMut(&str, WordSpan)) -> usize {
    scan_counted(text, keep_marks, parts, on_word).0
}

/// [`scan_with`], also returning the text's visible length (the count
/// `visible_start` runs on).
fn scan_counted(
    text: &str,
    keep_marks: bool,
    parts: bool,
    mut on_word: impl FnMut(&str, WordSpan),
) -> (usize, usize) {
    scan_until(text, keep_marks, parts, false, |w, s| {
        on_word(w, s);
        true
    })
}

/// [`scan_counted`] that stops once `on_word` returns false: no later word
/// is reported, and the returned UTF-16 length is still the whole text's
/// (the visible length then counts only up to the stop).
pub(crate) fn scan_until(
    text: &str,
    keep_marks: bool,
    parts: bool,
    light: bool,
    mut on_word: impl FnMut(&str, WordSpan) -> bool,
) -> (usize, usize) {
    let bytes = text.as_bytes();
    let n = bytes.len();
    if n == 0 {
        return (0, 0);
    }
    let mut s = Scan {
        on_word: &mut on_word,
        stopped: false,
        light,
        normalizer: Normalizer { keep_marks, wildcards: false },
        norm: Normalized { text: String::with_capacity(64), ..Normalized::default() },
        state: State::Outside,
        start_byte: 0,
        start_utf16: 0,
        start_visible: 0,
        pending: Vec::new(),
        geresh_n: 0,
        gershayim_n: 0,
        first_quote: 0,
        first_is_geresh: false,
        prev: ' ',
        after_paren: false,
        second_reading: false,
        gap: Gap::None,
        held: None,
        words: 0,
    };

    let mut tag_name = ['\0'; TAG_NAME_CAP];
    let mut tag_len = 0usize;
    let mut in_tag = false;
    let mut tag_name_done = false;
    // Byte of the current tag's '<', and whether the open `<sup>` was transparent.
    let mut tag_lt = 0usize;
    // the tag's '<' in UTF-16 units: a word a breaking tag ends ends there
    let mut tag_lt_u = 0usize;
    let mut sup_transparent = false;
    // Byte of the text's last '>' (None: none), read at the first '<': a
    // '<' after it is unterminated (see below).
    let mut last_gt: Option<Option<usize>> = None;
    let mut visible = 0usize;
    let mut b = 0usize;
    let mut u = 0usize;

    while b < n {
        if s.stopped {
            return (u + utf16_len(&bytes[b..]), visible);
        }
        if !in_tag {
            let x = bytes[b];
            // Fast path: a Hebrew letter (U+05D0..U+05EA) inside a word.
            if x == 0xD7 && (0x90..=0xAA).contains(&bytes[b + 1]) && s.state == State::InWord {
                if !s.light {
                    s.norm.text.push_str(&text[b..b + 2]);
                }
                s.norm.term_bytes += 2;
                s.norm.letters += 1;
                s.prev = '\u{05D0}';
                visible += 1;
                b += 2;
                u += 1;
                continue;
            }
            // Fast path: a Hebrew letter starting a word, no paired-reading
            // check open (`outside` with nothing to feed).
            if x == 0xD7
                && (0x90..=0xAA).contains(&bytes[b + 1])
                && s.state == State::Outside
                && s.gap == Gap::None
                && s.held.is_none()
            {
                s.state = State::InWord;
                s.start_byte = b;
                s.start_utf16 = u;
                s.start_visible = visible;
                s.after_paren = s.prev == '(';
                s.second_reading = false;
                s.norm.text.clear();
                if !s.light {
                    s.norm.text.push_str(&text[b..b + 2]);
                }
                s.norm.term_bytes = 2;
                s.norm.letters = 1;
                s.prev = '\u{05D0}';
                visible += 1;
                b += 2;
                u += 1;
                continue;
            }
            // Fast path: a space ending a word, or between words, no
            // paired-reading check open.
            if x == b' ' && s.held.is_none() {
                if s.state == State::InWord && !s.after_paren && !s.second_reading {
                    s.finish(b, u); // leaves the gap check closed: no '(' before the word
                }
                if s.state == State::Outside && s.gap == Gap::None {
                    s.prev = ' ';
                    visible += 1;
                    b += 1;
                    u += 1;
                    continue;
                }
            }
            // Fast path: a Hebrew point or ta'am inside a word (U+0591..U+05BD,
            // U+05BF, U+05C1, U+05C2, U+05C4, U+05C5, U+05C7).
            if s.state == State::InWord
                && ((x == 0xD6 && bytes[b + 1] >= 0x91 && bytes[b + 1] != 0xBE)
                    || (x == 0xD7 && matches!(bytes[b + 1], 0x81 | 0x82 | 0x84 | 0x85 | 0x87)))
            {
                if keep_marks {
                    // canonical order among its letter's marks; marks do not
                    // count in term_bytes (see `Normalized::term_bytes`)
                    let mark = char::from_u32((u32::from(x & 0x1F) << 6) | u32::from(bytes[b + 1] & 0x3F))
                        .unwrap_or('\u{05B0}');
                    s.norm.push_mark(mark);
                }
                s.prev = '\u{05B0}';
                b += 2;
                u += 1;
                continue;
            }
        }

        let (c, clen) = decode_char(bytes, b);
        let ulen = if clen == 4 { 2 } else { 1 };

        if parts && c == LINE_PART_BREAK {
            // a part break: the part's open tag, word and paired reading end
            // here; the next part's words start LINE_PART_GAP positions on
            in_tag = false;
            tag_len = 0;
            sup_transparent = false;
            last_gt = None;
            s.element(' ', b, u, visible);
            s.release(false);
            s.gap = Gap::None;
            s.words += LINE_PART_GAP;
            visible += 1;
            b += 1;
            u += 1;
            continue;
        }

        if in_tag {
            if c == '>' {
                let name = &tag_name[..tag_len];
                let breaks = if is_script_tag(name) {
                    if bytes[tag_lt + 1] == b'/' {
                        !std::mem::take(&mut sup_transparent)
                    } else {
                        sup_transparent = is_transparent_sup(text, tag_lt, b);
                        !sup_transparent
                    }
                } else {
                    is_word_break_tag(name)
                };
                if breaks {
                    // the word ends where the tag starts (its '<'), so a
                    // highlight never takes part of the tag (`תשובה</h1`);
                    // the terms and positions are the same either way
                    s.element(' ', tag_lt, tag_lt_u, visible);
                }
                in_tag = false;
                tag_len = 0;
            } else if !tag_name_done {
                if c == ' ' || c == '\t' {
                    tag_name_done = true;
                } else if tag_len < TAG_NAME_CAP && c != '/' {
                    tag_name[tag_len] = c;
                    tag_len += 1;
                }
            } else {
                // Attributes: nothing matters until the closing '>' (or, in
                // a text of parts, the part's end).
                let rest = &bytes[b..];
                let skip = if parts {
                    rest.iter().position(|&x| x == b'>' || x == 0x1F).unwrap_or(rest.len())
                } else {
                    rest.iter().position(|&x| x == b'>').unwrap_or(rest.len())
                };
                u += utf16_len(&rest[..skip]);
                b += skip;
                continue;
            }
            b += clen;
            u += ulen;
            continue;
        }

        // An unterminated '<' (no '>' after it in the text) is no tag: it is a
        // plain separator and the rest of the line is scanned (Otzaria's
        // strip_html_for_indexing keeps it verbatim; FtsLib fts9).
        if c == '<'
            && last_gt
                .get_or_insert_with(|| {
                    // the last '>' of the text (of the part, in a text of parts)
                    let end = if parts { text[b..].find(LINE_PART_BREAK).map_or(n, |at| b + at) } else { n };
                    text[..end].rfind('>')
                })
                .is_some_and(|g| g > b)
        {
            // A tag: inline tags are transparent (the word continues across
            // them); the decision is taken at '>' once the name is known.
            in_tag = true;
            tag_len = 0;
            tag_name_done = false;
            tag_lt = b;
            tag_lt_u = u;
            b += 1;
            u += 1;
            continue;
        }

        if c == '&' {
            // Every entity (or a bare '&') is a separator at its '&'.
            s.element(' ', b, u, visible);
            skip_entity(bytes, &mut b, &mut u);
            visible += 1;
            b += 1;
            u += 1;
            continue;
        }

        s.element(c, b, u, visible);
        if !character_classifier::is_word_mark(c) {
            visible += ulen;
        }
        b += clen;
        u += ulen;
    }

    s.end_word(n, u);
    s.release(false);
    (u, visible)
}

/// Decodes the char starting at byte `b` of valid UTF-8, with its byte length.
#[inline(always)]
fn decode_char(bytes: &[u8], b: usize) -> (char, usize) {
    let x = bytes[b];
    if x < 0x80 {
        return (x as char, 1);
    }
    let (cp, len) = if x < 0xE0 {
        (((x as u32 & 0x1F) << 6) | (bytes[b + 1] as u32 & 0x3F), 2)
    } else if x < 0xF0 {
        (
            ((x as u32 & 0x0F) << 12) | ((bytes[b + 1] as u32 & 0x3F) << 6) | (bytes[b + 2] as u32 & 0x3F),
            3,
        )
    } else {
        (
            ((x as u32 & 0x07) << 18)
                | ((bytes[b + 1] as u32 & 0x3F) << 12)
                | ((bytes[b + 2] as u32 & 0x3F) << 6)
                | (bytes[b + 3] as u32 & 0x3F),
            4,
        )
    };
    // SAFETY: `bytes` comes from a `&str` and `b` is always on a char
    // boundary, so this is a valid scalar value.
    (unsafe { char::from_u32_unchecked(cp) }, len)
}

/// UTF-16 length of a run of whole UTF-8 chars: one unit per char (count of
/// non-continuation bytes) plus one more per 4-byte char (a surrogate pair).
#[inline]
fn utf16_len(bytes: &[u8]) -> usize {
    bytes.iter().map(|&x| usize::from((x & 0xC0) != 0x80) + usize::from(x >= 0xF0)).sum()
}

/// FtsLib's entity skip on the byte walk. `(b, u)` is the `&`. A well-formed
/// entity is `&`, then 1+ chars starting less than 10 UTF-16 units after the
/// `&`'s successor, then `;` — the first char at offset ≥10 or the first `;`
/// ends the probe, and the entity is accepted only if that char is a `;` and
/// not the `&`'s direct successor. On success `(b, u)` moves to the `;` (the
/// caller then steps past it); otherwise it stays on the `&`. Identical to the
/// table form kept in `skip_entity` for the reference scanner.
#[inline]
pub(crate) fn skip_entity(bytes: &[u8], b: &mut usize, u: &mut usize) {
    let n = bytes.len();
    let start_b = *b + 1;
    if start_b >= n {
        return;
    }
    let start_u = *u + 1;
    let (mut eb, mut eu) = (start_b, start_u);
    loop {
        if eb >= n {
            return; // ran off the end: malformed
        }
        let (c, clen) = decode_char(bytes, eb);
        if eu - start_u >= 10 || c == ';' {
            if c == ';' && eb > start_b {
                *b = eb;
                *u = eu;
            }
            return;
        }
        eb += clen;
        eu += if clen == 4 { 2 } else { 1 };
    }
}

/// A single word token produced by [`TextTokens::tokenize`].
///
/// The normalized form is stored as a slice into the producing [`TextTokens`]'
/// shared, reused buffer — resolve it with [`TextTokens::norm_of`]. It is only
/// valid until the next `tokenize` call (the buffer is reused) — the same
/// lifetime as the token list.
#[derive(Debug, Clone, Copy)]
pub struct TextToken {
    /// Byte index of the first char of the word in the original raw string.
    pub raw_start: usize,
    /// Byte index of the next visible element after the word
    /// ([`WordSpan::byte_end`]).
    pub raw_end: usize,
    /// Same span in UTF-16 code units.
    pub utf16_start: usize,
    /// UTF-16 end, exclusive.
    pub utf16_end: usize,
    /// Cumulative count of visible characters up to but not including the
    /// first letter of this token.
    pub visible_start: usize,
    /// Letters in the word (FtsLib `NormLen`): its visible width, excluding
    /// quotes and kept marks.
    pub letters: usize,
    /// The word's position ([`WordSpan::position`]): the index positions.
    pub position: usize,
    norm_start: usize,
    norm_len: usize,
}

impl TextToken {
    /// Bytes of the normalized word, as an index term would have.
    pub fn norm_bytes(&self) -> usize {
        self.norm_len
    }

    /// A token standing for an index position only (no text): the
    /// cross-line check on an index with positions runs the locator's rules
    /// over the postings' positions. Raw offsets are the position itself.
    pub(crate) fn at_position(position: usize) -> TextToken {
        TextToken {
            raw_start: position,
            raw_end: position + 1,
            utf16_start: position,
            utf16_end: position + 1,
            visible_start: position,
            letters: 1,
            position,
            norm_start: 0,
            norm_len: 0,
        }
    }
}

/// The number of word positions in `text` (the last position + 1; 0 for a
/// text with no word): exactly the positions the index gives the line, from
/// the same scanner. The cross-line join places the next line's first word
/// at this position.
pub fn word_count(text: &str) -> usize {
    let mut count = 0;
    scan_with(text, false, |_, span| count = span.position + 1);
    count
}

/// Produces [`TextToken`]s from an HTML string, preserving each word's raw
/// character positions alongside its normalized form. The normalized text of
/// every token is packed into one reused buffer, so tokenizing a line
/// allocates no per-token strings. Used by the highlighter to locate match
/// spans in the original source.
#[derive(Default)]
pub struct TextTokens {
    norm: String,
    tokens: Vec<TextToken>,
    keep_marks: bool,
    /// Texts are read as parts ([`scan_parts`]): an index whose schema opts in.
    parts: bool,
    raw_utf16_len: usize,
    /// Visible length of the text last tokenized (`tokenize_pair` shifts
    /// the right line's `visible_start` past it).
    visible_len: usize,
}

impl TextTokens {
    /// A tokenizer that keeps nikud/te'amim in the normalized token text
    /// (see [`scan_with`]).
    pub fn keeping_marks() -> TextTokens {
        TextTokens {
            keep_marks: true,
            ..TextTokens::default()
        }
    }

    /// Tokenizes `text`. The tokens AND every token's normalized view are
    /// reused on the next call — copy what you keep.
    pub fn tokenize(&mut self, text: &str) -> &[TextToken] {
        self.norm.clear();
        self.tokens.clear();
        let norm = &mut self.norm;
        let tokens = &mut self.tokens;
        (self.raw_utf16_len, self.visible_len) =
            scan_counted(text, self.keep_marks, self.parts, |word, span| {
                let norm_start = norm.len();
                norm.push_str(word);
                tokens.push(TextToken {
                    raw_start: span.byte_start,
                    raw_end: span.byte_end,
                    utf16_start: span.utf16_start,
                    utf16_end: span.utf16_end,
                    visible_start: span.visible_start,
                    letters: span.letters,
                    position: span.position,
                    norm_start,
                    norm_len: word.len(),
                });
            });
        &self.tokens
    }

    /// [`tokenize`](Self::tokenize) that stops once `after` tokens past word
    /// position `last` are stored: every token at positions `..=last` and the
    /// next `after`. The UTF-16 length is still the whole text's; the visible
    /// length counts only up to the stop.
    pub fn tokenize_through(&mut self, text: &str, last: usize, after: usize) -> &[TextToken] {
        let mut past = 0usize;
        self.norm.clear();
        self.tokens.clear();
        let norm = &mut self.norm;
        let tokens = &mut self.tokens;
        (self.raw_utf16_len, self.visible_len) = scan_until(text, self.keep_marks, self.parts, false, |word, span| {
            let norm_start = norm.len();
            norm.push_str(word);
            tokens.push(TextToken {
                raw_start: span.byte_start,
                raw_end: span.byte_end,
                utf16_start: span.utf16_start,
                utf16_end: span.utf16_end,
                visible_start: span.visible_start,
                letters: span.letters,
                position: span.position,
                norm_start,
                norm_len: word.len(),
            });
            past += usize::from(span.position > last);
            past < after
        });
        &self.tokens
    }

    /// [`tokenize`](Self::tokenize) without normalized text (every token's
    /// [`norm_of`](Self::norm_of) is empty; the scan builds none for plain
    /// letters): `on_token` sees each token right after it is stored, and
    /// stops the scan by returning false (the tokens then end there; the
    /// UTF-16 length is still the whole text's). A token's normalized word,
    /// when needed, is the scan of its own span.
    pub fn tokenize_light(&mut self, text: &str, mut on_token: impl FnMut(&TextToken) -> bool) -> &[TextToken] {
        self.norm.clear();
        self.tokens.clear();
        let tokens = &mut self.tokens;
        (self.raw_utf16_len, self.visible_len) = scan_until(text, self.keep_marks, self.parts, true, |_, span| {
            let token = TextToken {
                raw_start: span.byte_start,
                raw_end: span.byte_end,
                utf16_start: span.utf16_start,
                utf16_end: span.utf16_end,
                visible_start: span.visible_start,
                letters: span.letters,
                position: span.position,
                norm_start: 0,
                norm_len: 0,
            };
            tokens.push(token);
            on_token(&token)
        });
        &self.tokens
    }

    /// True when the normalized words keep nikud/te'amim.
    pub fn keeps_marks(&self) -> bool {
        self.keep_marks
    }

    /// Reads every text as parts ([`scan_parts`]) from now on: the tokens of
    /// an index whose schema opts in to texts built of parts.
    pub fn with_parts(mut self, parts: bool) -> TextTokens {
        self.parts = parts;
        self
    }

    /// True when texts are read as parts ([`Self::with_parts`]).
    pub fn reads_parts(&self) -> bool {
        self.parts
    }

    /// Tokenizes two consecutive lines as ONE text, `left + "\n" + right`
    /// (the cross-line join): each line is scanned on its own, so no word,
    /// paired reading or tag state crosses the break, and `right`'s tokens
    /// are shifted past `left` and the one-unit break (raw offsets) and past
    /// `left`'s words (positions: `right`'s first word is `left`'s word
    /// count, as the two lines' index positions joined). Returns the index
    /// of `right`'s first token.
    ///
    /// The join is between CONTENT words (Otzaria's `content_range`, see
    /// [`crate::search::_cross_line::edges`]): `left`'s trailing enumerator and `right`'s
    /// leading one get no token, and `right`'s first content word follows
    /// `left`'s last content word directly. When either line has no content
    /// word, every word is kept.
    pub fn tokenize_pair(&mut self, left: &str, right: &str) -> usize {
        self.tokenize(left);
        self.join_right(left, right)
    }

    /// [`tokenize_pair`](Self::tokenize_pair) when the tokens held are
    /// already `tokenize(left)`'s: `left` is not scanned again (issue #55
    /// item 68).
    pub(crate) fn tokenize_pair_after_left(&mut self, left: &str, right: &str) -> usize {
        self.join_right(left, right)
    }

    /// Appends `right`'s tokens to `left`'s (held, from `tokenize(left)`) as
    /// [`tokenize_pair`](Self::tokenize_pair) describes.
    fn join_right(&mut self, left: &str, right: &str) -> usize {
        // a text of parts takes its edges from its first part
        let (edge_left, edge_right) = if self.parts { (first_part(left), first_part(right)) } else { (left, right) };
        let edges = crate::search::_cross_line::edges::line_edges(edge_left)
            .last
            .zip(crate::search::_cross_line::edges::line_edges(edge_right).first);
        if let Some((last, _)) = edges {
            // the trailing enumerator's words are the line's last tokens
            while self.tokens.last().is_some_and(|t| t.position > last) {
                self.tokens.pop();
            }
        }
        let skip = edges.map_or(0, |(_, first)| first);
        let split = self.tokens.len();
        let words = self.tokens.last().map_or(0, |t| t.position + 1);
        // the left line's whole visible length (text after its last word
        // included), then the break
        let visible = self.visible_len + 1;
        let (bytes, utf16) = (left.len() + 1, self.raw_utf16_len + 1);
        let norm = &mut self.norm;
        let tokens = &mut self.tokens;
        let (right_len, right_visible) = scan_counted(right, self.keep_marks, self.parts, |word, span| {
            if span.position < skip {
                return; // the leading enumerator
            }
            let norm_start = norm.len();
            norm.push_str(word);
            tokens.push(TextToken {
                raw_start: span.byte_start + bytes,
                raw_end: span.byte_end + bytes,
                utf16_start: span.utf16_start + utf16,
                utf16_end: span.utf16_end + utf16,
                visible_start: span.visible_start + visible,
                letters: span.letters,
                position: span.position - skip + words,
                norm_start,
                norm_len: word.len(),
            });
        });
        self.raw_utf16_len = utf16 + right_len;
        self.visible_len = visible + right_visible;
        split
    }

    /// One synthetic token per given word position (no text: see
    /// [`TextToken::at_position`]), replacing the tokens.
    pub(crate) fn load_positions(&mut self, positions: impl Iterator<Item = usize>) {
        self.norm.clear();
        self.tokens.clear();
        self.tokens.extend(positions.map(TextToken::at_position));
        self.raw_utf16_len = self.tokens.last().map_or(0, |t| t.utf16_end);
        self.visible_len = self.raw_utf16_len;
    }

    /// The tokens from the last [`tokenize`](Self::tokenize) call.
    pub fn tokens(&self) -> &[TextToken] {
        &self.tokens
    }

    /// Length in UTF-16 code units of the text last tokenized (C#'s
    /// `rawHtml.Length`).
    pub fn raw_utf16_len(&self) -> usize {
        self.raw_utf16_len
    }

    /// Normalized form (nikud stripped, ASCII lowercased) of a token from the
    /// last `tokenize` call.
    pub fn norm_of(&self, token: &TextToken) -> &str {
        &self.norm[token.norm_start..token.norm_start + token.norm_len]
    }
}

// ---------------------------------------------------------------------------
// Which HTML tags end a word (formerly text/html_block_tags.rs).
// Port of FtsLib `HtmlBlockTags.cs` (KitveiHakodesh, git HEAD).
//
// Which HTML tags end a word (block tags, `<sup>` / `<sub>` unless a
// transparent `<sup>`), shared by the scanner and the line view; public so a
// host that renders or highlights a line breaks words where the index does.

/// Returns true if the tag name is a block-level HTML element (acts as a word
/// separator). A leading `/` (closing tag) or `!` (comment/doctype) is skipped.
pub fn is_block_tag(name: &[char]) -> bool {
    let start = usize::from(matches!(name.first(), Some('/') | Some('!')));
    let name = &name[start.min(name.len())..];
    if name.is_empty() || name.len() > 10 {
        // longest block tag ("figcaption"/"blockquote") is 10 chars
        return false;
    }
    // ASCII-lowercase fold; a non-ASCII char can never match an ASCII tag name.
    let mut buf = [0u8; 10];
    for (i, &c) in name.iter().enumerate() {
        if !c.is_ascii() {
            return false;
        }
        buf[i] = (c as u8).to_ascii_lowercase();
    }
    matches!(
        &buf[..name.len()],
        b"p" | b"br"
            | b"hr"
            | b"li"
            | b"ul"
            | b"ol"
            | b"tr"
            | b"td"
            | b"th"
            | b"dd"
            | b"dt"
            | b"h1"
            | b"h2"
            | b"h3"
            | b"h4"
            | b"h5"
            | b"h6"
            | b"div"
            | b"pre"
            | b"nav"
            | b"main"
            | b"table"
            | b"aside"
            | b"header"
            | b"footer"
            | b"figure"
            | b"section"
            | b"article"
            | b"caption"
            | b"figcaption"
            | b"blockquote"
    )
}

/// Tags that END the current word: every block-level element, plus `sup`/`sub` —
/// their content (footnote and reference markers) is a separate logical token,
/// not part of the word they interrupt (the scanners make a `<sup>` that
/// [`is_transparent_sup`] accepts transparent instead). All other tags are TRANSPARENT: inline
/// formatting (`<b>`, `<i>`, `<small>`, `<span>`, …) interrupts words mid-letter
/// (emphasised letters, e.g. ורא<b>ה</b>), and breaking the word there would
/// index unfindable fragments.
pub fn is_word_break_tag(name: &[char]) -> bool {
    if is_block_tag(name) {
        return true;
    }
    let start = usize::from(matches!(name.first(), Some('/') | Some('!')));
    let name = &name[start.min(name.len())..];
    if name.len() != 3 {
        return false;
    }
    let c0 = name[0].to_ascii_lowercase();
    let c1 = name[1].to_ascii_lowercase();
    let c2 = name[2].to_ascii_lowercase();
    c0 == 's' && c1 == 'u' && (c2 == 'p' || c2 == 'b') // sup, sub
}

/// True for a `sup` or `sub` tag name (open or close; the scanners drop the `/`).
pub fn is_script_tag(name: &[char]) -> bool {
    let start = usize::from(matches!(name.first(), Some('/')));
    let name = &name[start.min(name.len())..];
    name.len() == 3
        && name[0].to_ascii_lowercase() == 's'
        && name[1].to_ascii_lowercase() == 'u'
        && matches!(name[2].to_ascii_lowercase(), 'p' | 'b')
}

fn is_letter_or_mark(c: char) -> bool {
    crate::tokenizer::character_classifier::is_hebrew_letter(c) || crate::tokenizer::character_classifier::is_attached_mark(c)
}

/// A Hebrew letter, or a presentation form that folds to one letter and its marks.
fn is_script_letter(c: char) -> bool {
    match crate::tokenizer::character_classifier::fold_presentation_form(c) {
        Some(folded) => {
            let mut folded = folded.chars();
            folded.next().is_some_and(crate::tokenizer::character_classifier::is_hebrew_letter)
                && folded.all(crate::tokenizer::character_classifier::is_attached_mark)
        }
        None => crate::tokenizer::character_classifier::is_hebrew_letter(c),
    }
}

/// Zero-width chars (bidi controls, CGJ, U+FB1E) that must not change how a
/// neighbouring `<sup>` / `<sub>` is classified.
fn is_script_invisible(c: char) -> bool {
    crate::tokenizer::character_classifier::is_invisible(c) || crate::tokenizer::character_classifier::is_grapheme_joiner(c) || c == '\u{FB1E}'
}

/// The tag name of a tag body (text between `<` and `>`): an optional `/`,
/// then an ASCII alphanumeric run of 1..=10 chars.
fn script_tag_name(body: &str) -> Option<(bool, &str)> {
    let (closing, name) = match body.strip_prefix('/') {
        Some(name) => (true, name),
        None => (false, body),
    };
    let len = name.bytes().take_while(u8::is_ascii_alphanumeric).count();
    (1..=10).contains(&len).then(|| (closing, &name[..len]))
}

/// An inline (transparent) tag body: neither a word-break tag nor sup/sub.
fn is_inline_tag(body: &str) -> bool {
    match script_tag_name(body) {
        Some((_, name)) => {
            let name: Vec<char> = name.chars().collect();
            !is_word_break_tag(&name)
        }
        None => true,
    }
}

fn trim_formatting_start(mut s: &str) -> &str {
    loop {
        s = s.trim_start_matches(is_script_invisible);
        let Some(body) = s.strip_prefix('<') else {
            break;
        };
        let Some(gt) = body.find('>') else { break };
        if !is_inline_tag(&body[..gt]) {
            break;
        }
        s = &body[gt + 1..];
    }
    s
}

fn trim_formatting_end(mut s: &str) -> &str {
    loop {
        s = s.trim_end_matches(is_script_invisible);
        let Some(body) = s.strip_suffix('>') else {
            break;
        };
        let Some(lt) = body.rfind('<') else { break };
        if body[lt + 1..].contains('>') || !is_inline_tag(&body[lt + 1..]) {
            break;
        }
        s = &body[..lt];
    }
    s
}

fn trim_context_end(mut s: &str) -> &str {
    loop {
        let t = trim_formatting_end(s).trim_end_matches(crate::tokenizer::character_classifier::is_word_mark);
        if t.len() == s.len() {
            return s;
        }
        s = t;
    }
}

fn trim_context_start(mut s: &str) -> &str {
    loop {
        let t = trim_formatting_start(s).trim_start_matches(crate::tokenizer::character_classifier::is_word_mark);
        if t.len() == s.len() {
            return s;
        }
        s = t;
    }
}

/// The word `footnote-marker` in a tag's attributes (case-insensitive, whole word).
fn marks_footnote(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    lower.match_indices("footnote-marker").any(|(i, f)| {
        !word(lower.as_bytes()[..i].last()) && !word(lower.as_bytes().get(i + f.len()))
    })
}

/// An open `<sup>` / `<sub>` whose `<` is at byte `lt` and `>` at byte `gt`
/// of `text` is TRANSPARENT (the word continues through it, like `<b>`) when
/// it sits between letters and wraps a hanging letter (issue #37, Otzaria
/// engine 5babbce `is_word_internal_script`):
/// - its attributes do not hold the word `footnote-marker` (always splits);
/// - before `<` (skipping marks, bidi / CGJ chars and inline tags) is a Hebrew
///   letter or a presentation form of one;
/// - its content (inline tags and zero-width chars skipped) is either ONE such
///   letter with optional marks (no mark required), or Hebrew letters and
///   marks with at least one mark (issue #2 H58, a vocalized letter run);
/// - the content ends at the matching close tag (`</sup>` / `</sub>`), and
///   after it (same skipping) comes a Hebrew letter.
///
/// Every other `<sup>` / `<sub>` ends the word. Same rule in FtsLib's
/// `HtmlBlockTags.IsTransparentSup`.
pub fn is_transparent_sup(text: &str, lt: usize, gt: usize) -> bool {
    let body = &text[lt + 1..gt];
    let Some((false, name)) = script_tag_name(body) else {
        return false;
    };
    if marks_footnote(body) {
        return false;
    }
    if !trim_context_end(&text[..lt])
        .chars()
        .next_back()
        .is_some_and(is_script_letter)
    {
        return false;
    }
    let content = trim_formatting_start(&text[gt + 1..]);
    let mut chars = content.chars();
    if !chars.next().is_some_and(is_script_letter) {
        return false;
    }
    // one hanging letter (marks optional) ...
    let mut rest = trim_context_start(chars.as_str());
    if !rest.starts_with('<') {
        // ... or a vocalized run of letters and marks (at least one mark)
        let Some(end) = content.find('<') else {
            return false;
        };
        let run = &content[..end];
        if !run
            .chars()
            .all(|c| is_letter_or_mark(c) || is_script_invisible(c))
            || !run.chars().any(crate::tokenizer::character_classifier::is_attached_mark)
        {
            return false;
        }
        rest = trim_context_start(&content[end..]);
    }
    let Some(close) = rest.strip_prefix('<') else {
        return false;
    };
    let Some(close_gt) = close.find('>') else {
        return false;
    };
    matches!(script_tag_name(&close[..close_gt]), Some((true, c)) if c.eq_ignore_ascii_case(name))
        && trim_context_start(&close[close_gt + 1..])
            .chars()
            .next()
            .is_some_and(is_script_letter)
}

/// Whether the tag `text[lt..=gt]` (`<` at byte `lt`, its first `>` at
/// `gt`) ends a word, decided as the scanner decides it at the `>`: the name
/// runs to the first space or tab, `/` dropped, at most `TAG_NAME_CAP`
/// chars; a `<sup>` breaks unless [`is_transparent_sup`], and its `</sup>`
/// follows the open tag (`sup_transparent` carries that between the two).
/// The line view uses it so that a line pattern sees a word boundary exactly
/// where the index does.
pub fn tag_breaks_word(text: &str, lt: usize, gt: usize, sup_transparent: &mut bool) -> bool {
    let mut name = ['\0'; crate::tokenizer::html_tokenizer::TAG_NAME_CAP];
    let mut len = 0usize;
    for c in text[lt + 1..gt].chars() {
        if c == ' ' || c == '\t' {
            break;
        }
        if len < name.len() && c != '/' {
            name[len] = c;
            len += 1;
        }
    }
    let name = &name[..len];
    if is_script_tag(name) {
        if text.as_bytes()[lt + 1] == b'/' {
            !std::mem::take(sup_transparent)
        } else {
            *sup_transparent = is_transparent_sup(text, lt, gt);
            !*sup_transparent
        }
    } else {
        is_word_break_tag(name)
    }
}

}

pub mod plain_text_tokenizer {
//! Otzaria's word rule on plain text, ported verbatim from
//! otzaria_search_engine v5.0.0 `hebrew_tokenizer.rs` (`next_token_boundaries`,
//! `paired_reading_after`, the token normalization of `advance`) and
//! `hebrew_query.rs` (`keep_second_of_paired_readings`).
//!
//! The production text scanner ([`crate::tokenizer::html_tokenizer`]) is a single-pass,
//! HTML-aware form of the same rule; this module is what the query parser
//! uses, and the test oracle of the scanner (`dev/engine-tests/units/tokenizer/html_tokenizer/reference.rs`) runs it
//! on the scanner's visible text.
//!
//! Word boundaries and paired-reading detection therefore exist twice:
//! here ([`next_token_boundaries`], [`paired_reading_after`]) and inside the
//! scanner's state machine (normalization is shared: [`Normalizer`]). A change
//! to either must be made in both; the scanner's property test against
//! `tokenizer/html_tokenizer/reference.rs` (dev/engine-tests) is the contract that catches drift.
//!
//! `wildcards`: the query parser's mode, where FtsLib's wildcard chars `*`
//! and `?` are word chars (in text `*` is transparent and `?` a separator).

use crate::tokenizer::character_classifier::{
    fold_presentation_form, is_attached_mark, is_geresh, is_gershayim, is_term_quote, is_transparent, is_word_mark,
    starts_word,
};

#[inline]
fn is_wild(c: char, wildcards: bool) -> bool {
    wildcards && (c == '*' || c == '?')
}

/// Otzaria `is_word_char` (plus the wildcard chars in query mode).
#[inline]
pub fn word_char(c: char, wildcards: bool) -> bool {
    crate::tokenizer::character_classifier::is_word_char(c) || is_wild(c, wildcards)
}

/// Otzaria `starts_token` (plus the wildcard chars in query mode).
#[inline]
pub fn starts(c: char, wildcards: bool) -> bool {
    starts_word(c) || is_wild(c, wildcards)
}

/// Otzaria `is_transparent` (`*` is a word char in query mode).
#[inline]
pub fn transparent(c: char, wildcards: bool) -> bool {
    is_transparent(c) && !is_wild(c, wildcards)
}

/// Otzaria `next_token_boundaries`: the next word at or after `start_byte`,
/// as byte offsets. A word starts at a [`starts`] char and runs over word
/// chars; a run of quotes and transparent chars between two word chars joins
/// them when it holds no quote, one or two gereshes, or one gershayim. At the
/// end of a word a geresh right after it (transparent chars allowed between)
/// belongs to it (a trailing geresh is kept); a gershayim does not.
pub fn next_token_boundaries(text: &str, start_byte: usize, wildcards: bool) -> Option<(usize, usize)> {
    let slice = &text[start_byte..];
    let tok_start_rel = slice.char_indices().find(|(_, c)| starts(*c, wildcards)).map(|(i, _)| i)?;
    let tok_start = start_byte + tok_start_rel;
    let s = &text[tok_start..];
    let mut pos = 0;
    let tok_end_rel = loop {
        pos += s[pos..].char_indices().find(|(_, c)| !word_char(*c, wildcards)).map(|(i, _)| i).unwrap_or(s.len() - pos);
        let mut geresh_n = 0usize;
        let mut gershayim_n = 0usize;
        let mut first_is_geresh = false;
        let mut first_quote_end = 0usize;
        let mut next: Option<(usize, char)> = None;
        for (i, c) in s[pos..].char_indices() {
            if is_geresh(c) || is_gershayim(c) {
                if geresh_n + gershayim_n == 0 {
                    first_quote_end = pos + i + c.len_utf8();
                    first_is_geresh = is_geresh(c);
                }
                if is_geresh(c) {
                    geresh_n += 1;
                } else {
                    gershayim_n += 1;
                }
            } else if !transparent(c, wildcards) {
                next = Some((pos + i, c));
                break;
            }
        }
        match next {
            Some((i, c)) if word_char(c, wildcards) => match (geresh_n, gershayim_n) {
                (0, 0) | (1, 0) | (2, 0) | (0, 1) => pos = i,
                _ => break pos,
            },
            _ => break if first_is_geresh { first_quote_end } else { pos },
        }
    };
    Some((tok_start, tok_start + tok_end_rel))
}

/// A paired reading `(X) [Y]` found after X: Y's span and the byte after `]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairedReading {
    pub second_start: usize,
    pub second_end: usize,
    pub after_pair: usize,
}

/// Otzaria `is_reading_suffix`: what may follow a reading inside its bracket
/// (punctuation, quotes, spaces), anything but a word char or a bracket.
#[inline]
pub fn is_reading_suffix(c: char) -> bool {
    !crate::tokenizer::character_classifier::is_word_char(c) && !matches!(c, '(' | ')' | '[' | ']' | '<' | '>')
}

/// Otzaria `paired_reading_after`: when the word X at `tok_start..tok_end`
/// opens a paired reading `(X) [Y]` (ketiv and qere), Y's span. Y then takes
/// X's position.
pub fn paired_reading_after(text: &str, tok_start: usize, tok_end: usize) -> Option<PairedReading> {
    if !text[..tok_start].ends_with('(') {
        return None;
    }
    let after_close = text[tok_end..].trim_start_matches(is_reading_suffix).strip_prefix(')')?;
    let after_open = after_close.trim_start().strip_prefix('[')?;
    let y_start = text.len() - after_open.len();
    let (start, end) = next_token_boundaries(text, y_start, false)?;
    if start != y_start {
        return None;
    }
    let after_pair = text[end..].trim_start_matches(is_reading_suffix).strip_prefix(']')?;
    Some(PairedReading { second_start: start, second_end: end, after_pair: text.len() - after_pair.len() })
}

/// Otzaria `keep_second_of_paired_readings` (its query sanitizer): every
/// `(X) [Y]` in the query becomes ` Y `.
pub fn keep_second_of_paired_readings(query: &str) -> std::borrow::Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    let mut pos = 0;
    while let Some((start, end)) = next_token_boundaries(query, pos, false) {
        pos = end;
        if let Some(pair) = paired_reading_after(query, start, end) {
            out.push_str(&query[copied..start - 1]);
            out.push(' ');
            out.push_str(&query[pair.second_start..pair.second_end]);
            out.push(' ');
            copied = pair.after_pair;
            pos = copied;
        }
    }
    if copied == 0 {
        return std::borrow::Cow::Borrowed(query);
    }
    out.push_str(&query[copied..]);
    std::borrow::Cow::Owned(out)
}

/// A word's normalized forms.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Normalized {
    /// The term: Otzaria's token text, lowercased (its `LowerCaser`).
    pub text: String,
    /// UTF-8 bytes of the token text before lowercasing, marks not counted:
    /// what Otzaria's `RemoveLongFilter` measures on its plain field. An
    /// index that keeps marks measures the same bytes, so it indexes exactly
    /// the words the mark-stripped index does (Otzaria's vocalized field
    /// measures with the marks: a named deviation, words of 128 bytes or
    /// more only).
    pub term_bytes: usize,
    /// UTF-16 length of the quote-free, mark-free term (FtsLib's term and
    /// `NormLen`): the word's visible width.
    pub letters: usize,
}

/// Builds a word's normalized forms one source char at a time: Otzaria's
/// `advance` (marks dropped unless kept, transparent chars dropped, a geresh
/// `'`, two gereshes `"`, a gershayim `"`, presentation forms folded), then
/// its `LowerCaser` (per char `to_lowercase`).
#[derive(Debug, Default)]
pub struct Normalizer {
    pub keep_marks: bool,
    pub wildcards: bool,
}

impl Normalizer {
    /// Appends source char `c` to `out`.
    #[inline]
    pub fn push(&self, out: &mut Normalized, c: char) {
        if is_word_mark(c) && c != '\u{FB1E}' {
            if self.keep_marks {
                out.push_mark(c);
            }
            return;
        }
        if transparent(c, self.wildcards) {
            return;
        }
        if is_geresh(c) {
            if out.text.ends_with('\'') {
                out.text.pop();
                out.term_bytes -= 1;
                push_gershayim_deduped(out);
            } else {
                out.text.push('\'');
                out.term_bytes += 1;
            }
        } else if is_gershayim(c) {
            push_gershayim_deduped(out);
        } else if let Some(folded) = fold_presentation_form(c) {
            for f in folded.chars() {
                if is_attached_mark(f) {
                    if self.keep_marks {
                        out.push_mark(f);
                    }
                } else {
                    push_lower(out, f);
                }
            }
        } else {
            push_lower(out, c);
        }
    }

    /// The normalized forms of a whole token text.
    pub fn normalize(&self, token: &str) -> Normalized {
        let mut out = Normalized { text: String::with_capacity(token.len()), ..Normalized::default() };
        for c in token.chars() {
            self.push(&mut out, c);
        }
        out
    }
}

impl Normalized {
    /// Appends a kept mark in canonical order among the marks of its letter
    /// ([`crate::tokenizer::character_classifier::push_mark_canonical`]); marks count neither in
    /// [`Normalized::term_bytes`] nor in [`Normalized::letters`].
    #[inline]
    pub fn push_mark(&mut self, mark: char) {
        crate::tokenizer::character_classifier::push_mark_canonical(&mut self.text, mark);
    }
}

#[inline]
fn push_gershayim_deduped(out: &mut Normalized) {
    if !out.text.ends_with('"') {
        out.text.push('"');
        out.term_bytes += 1;
    }
}

/// Pushes `c` lowercased (Otzaria's `LowerCaser`), counting its source bytes
/// and its lowercased UTF-16 width.
#[inline]
fn push_lower(out: &mut Normalized, c: char) {
    out.term_bytes += c.len_utf8();
    if c.is_ascii() {
        out.text.push(c.to_ascii_lowercase());
        out.letters += 1;
    } else if crate::tokenizer::character_classifier::is_hebrew_letter(c) {
        out.text.push(c);
        out.letters += 1;
    } else {
        for l in c.to_lowercase() {
            out.text.push(l);
            if !is_term_quote(l) {
                out.letters += l.len_utf16();
            }
        }
    }
}
}

pub mod index_tokenizer {
//! Tantivy [`Tokenizer`] built on the scanner ([`crate::tokenizer::html_tokenizer`]: FtsLib's
//! HTML layer, Otzaria's word rule).
//!
//! Registering this tokenizer on a text field indexes every word with its
//! position: marks stripped (kept by `hebrew_marked`), lowercased, quotes
//! normalized (`'` for a geresh, `"` for a gershayim or two gereshes; the
//! walks can treat them as transparent), presentation forms folded, inline
//! HTML tags transparent, block tags / entities / maqaf as separators. The
//! second reading of `(X) [Y]` shares X's position. A word whose term has
//! [`MAX_TERM_BYTES`](crate::tokenizer::character_classifier::MAX_TERM_BYTES) bytes or more is not a
//! term but keeps its position (Otzaria's `RemoveLongFilter`, FtsLib's
//! `Tokenizer.OnWord`).

use crate::tokenizer::character_classifier::is_indexable_len;
use crate::tokenizer::html_tokenizer;
use tantivy::tokenizer::{TextAnalyzer, Token, TokenStream, Tokenizer, TokenizerManager};

/// Name under which [`register_hebrew_tokenizer`] registers the
/// mark-stripping tokenizer.
pub const HEBREW_TOKENIZER_NAME: &str = "hebrew";

/// Name of the mark-keeping variant (nikud/te'amim preserved in terms); use
/// it for fields holding vocalized text. The walks can then opt in/out of
/// ignoring the marks per search.
pub const HEBREW_MARKED_TOKENIZER_NAME: &str = "hebrew_marked";

/// [`HEBREW_TOKENIZER_NAME`] over texts built of parts (opt-in per schema):
/// each part break ([`LINE_PART_BREAK`](crate::tokenizer::html_tokenizer::LINE_PART_BREAK))
/// skips [`LINE_PART_GAP`](crate::tokenizer::html_tokenizer::LINE_PART_GAP) positions,
/// so a document is one line with its parts: the words of all its parts are
/// its words (all / any / most words, exclusion, counts), and no phrase or
/// distance spans two parts.
pub const HEBREW_PARTS_TOKENIZER_NAME: &str = "hebrew_parts";

/// [`HEBREW_MARKED_TOKENIZER_NAME`] over texts built of parts.
pub const HEBREW_MARKED_PARTS_TOKENIZER_NAME: &str = "hebrew_marked_parts";

/// The tokenizer names of the line text field: (name, keeps marks, reads parts).
pub const TEXT_TOKENIZERS: [(&str, bool, bool); 4] = [
    (HEBREW_TOKENIZER_NAME, false, false),
    (HEBREW_MARKED_TOKENIZER_NAME, true, false),
    (HEBREW_PARTS_TOKENIZER_NAME, false, true),
    (HEBREW_MARKED_PARTS_TOKENIZER_NAME, true, true),
];

/// Tokenizer matching FtsLib's `HtmlWordScanner` (see module docs).
///
/// Token `text` is the normalized form; `offset_from`/`offset_to` are byte
/// offsets of the word's raw span in the source (including nikud and any
/// inline tags the word runs across).
#[derive(Clone, Default)]
pub struct HebrewTokenizer {
    keep_marks: bool,
    parts: bool,
    /// The current text's words, reused from text to text: indexing a line
    /// allocates nothing once the buffers have grown (issue #55 item 74).
    words: String,
    spans: Vec<WordAt>,
}

/// One word of [`HebrewTokenizer::words`]: its bytes there and its token
/// fields.
#[derive(Clone, Copy)]
struct WordAt {
    start: usize,
    end: usize,
    offset_from: usize,
    offset_to: usize,
    position: usize,
}

impl HebrewTokenizer {
    /// Variant that keeps nikud/te'amim in the indexed terms.
    pub fn keeping_marks() -> HebrewTokenizer {
        HebrewTokenizer { keep_marks: true, ..HebrewTokenizer::default() }
    }

    /// The variant for texts built of parts (see [`HEBREW_PARTS_TOKENIZER_NAME`]).
    pub fn reading_parts(keep_marks: bool) -> HebrewTokenizer {
        HebrewTokenizer { keep_marks, parts: true, ..HebrewTokenizer::default() }
    }
}

/// Token stream over the pre-scanned words of [`HebrewTokenizer`]: one
/// token, its text buffer reused for each word.
pub struct HebrewTokenStream<'a> {
    words: &'a str,
    spans: std::slice::Iter<'a, WordAt>,
    current: Token,
}

impl Tokenizer for HebrewTokenizer {
    type TokenStream<'a> = HebrewTokenStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> HebrewTokenStream<'a> {
        let HebrewTokenizer { keep_marks, parts, words, spans } = self;
        words.clear();
        spans.clear();
        html_tokenizer::scan_parts(text, *keep_marks, *parts, |word, span| {
            // A word whose term is too long is not a term but keeps its
            // position (Otzaria's RemoveLongFilter after its tokenizer).
            if !is_indexable_len(span.term_bytes) {
                return;
            }
            let start = words.len();
            words.push_str(word);
            spans.push(WordAt {
                start,
                end: words.len(),
                offset_from: span.byte_start,
                offset_to: span.byte_end,
                position: span.position,
            });
        });
        HebrewTokenStream {
            words: &**words,
            spans: spans.iter(),
            current: Token::default(),
        }
    }
}

impl TokenStream for HebrewTokenStream<'_> {
    fn advance(&mut self) -> bool {
        match self.spans.next() {
            Some(w) => {
                let t = &mut self.current;
                t.offset_from = w.offset_from;
                t.offset_to = w.offset_to;
                t.position = w.position;
                t.position_length = 1;
                t.text.clear();
                t.text.push_str(&self.words[w.start..w.end]);
                true
            }
            None => false,
        }
    }

    fn token(&self) -> &Token {
        &self.current
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.current
    }
}

/// Registers [`HebrewTokenizer`] as `"hebrew"` (marks stripped) and
/// `"hebrew_marked"` (marks kept) on a tokenizer manager (typically
/// `index.tokenizers()`).
pub fn register_hebrew_tokenizer(manager: &TokenizerManager) {
    manager.register(
        HEBREW_TOKENIZER_NAME,
        TextAnalyzer::from(HebrewTokenizer::default()),
    );
    manager.register(
        HEBREW_MARKED_TOKENIZER_NAME,
        TextAnalyzer::from(HebrewTokenizer::keeping_marks()),
    );
    manager.register(HEBREW_PARTS_TOKENIZER_NAME, TextAnalyzer::from(HebrewTokenizer::reading_parts(false)));
    manager.register(HEBREW_MARKED_PARTS_TOKENIZER_NAME, TextAnalyzer::from(HebrewTokenizer::reading_parts(true)));
}
}

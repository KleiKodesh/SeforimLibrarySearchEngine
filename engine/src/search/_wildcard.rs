//! Port of FtsLib `HebrewWildcardExpander.cs` as an FST walk.
//!
//! - `*` matches zero or more characters (prefix / suffix / infix).
//! - `?` makes the immediately preceding character optional
//!   (שלו?ם → שלום, שלם). A `?` with no preceding letter (position 0, or
//!   after another `?` or `*`) is dropped; a run of `?`s is one toggle.
//!
//!
//! No FtsLib limit (ENGINE-REFERENCE.md appendix F, a named difference
//! from FtsLib): any number of letters (one included), a `*` matches any
//! number of chars, any number of `?`s. The only limit is the walk's cap
//! (`max_expanded_terms`, default 2000, shortest first, one cap across all
//! segments), applied by the AutomatonWeight.
//! - Rejected ([`WildcardRejected::NoLetters`]): a pattern with no required
//!   letter (`*`, `?`, `*?`, or every letter optional): it would match every
//!   term. The caller skips that AND slot.
//!
//! Where FtsLib ran LIKE / range / FM-index scans and filtered afterwards,
//! here one automaton walks the term dictionary, shortest terms first.

use std::sync::Arc;

use tantivy::query::{EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight};
use tantivy::schema::Field;
use tantivy_fst::Automaton;

use crate::search::term_expansion::options_automaton::DEFAULT_MAX_EXPANDED_TERMS;

/// Why a pattern is not searchable. The caller skips the AND slot (FtsLib's
/// `rejected`), unlike a supported pattern that matches nothing, which makes
/// the whole query empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WildcardRejected {
    /// No required letter (only `*`, `?` and optional letters): the pattern
    /// would match every term.
    NoLetters,
}

#[derive(Debug, Clone)]
enum Token {
    Literal(Vec<u8>),
    /// One letter (with its typed marks) a `?` made optional.
    Optional(Vec<u8>),
    Star,
}

/// A parsed, supported wildcard pattern.
#[derive(Debug, Clone)]
pub struct WildcardPattern {
    tokens: Vec<Token>,
    /// The quote is transparent: quotes in indexed terms are zero-width and
    /// quotes in the pattern were dropped.
    ignore_quotes: bool,
    /// Vocalized matching (`match_nikud` / `match_teamim` on an index that
    /// keeps marks): the pattern carries the typed marks, required on their
    /// letters; every other mark of a term is free (zero width), and a char
    /// a `*` matches may carry any marks or none. False: the pattern has no
    /// mark (on a marks-keeping index the walk reads it through
    /// [`MarkFree`](crate::search::term_expansion::ignore_nikud::MarkFree)).
    free_marks: bool,
}

/// Splits the pattern into literals, optional letters and stars. A `?`
/// makes the letter right before it optional (with that letter's typed
/// marks); a `?` at position 0, after `*` or after another `?` is dropped.
fn tokenize(pattern: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut literal = String::new();
    let mut prev: Option<char> = None;
    for c in pattern.chars() {
        match c {
            '*' => {
                if !literal.is_empty() {
                    tokens.push(Token::Literal(std::mem::take(&mut literal).into_bytes()));
                }
                if !matches!(tokens.last(), Some(Token::Star)) {
                    tokens.push(Token::Star);
                }
            }
            '?' => {
                let has_target = matches!(prev, Some(p) if p != '?' && p != '*') && !literal.is_empty();
                if has_target {
                    // the last letter and the marks typed on it
                    let mut unit = Vec::new();
                    while let Some(ch) = literal.pop() {
                        unit.push(ch);
                        if !crate::tokenizer::character_classifier::is_term_mark(ch) {
                            break;
                        }
                    }
                    if !literal.is_empty() {
                        tokens.push(Token::Literal(std::mem::take(&mut literal).into_bytes()));
                    }
                    tokens.push(Token::Optional(unit.into_iter().rev().collect::<String>().into_bytes()));
                }
            }
            _ => literal.push(c),
        }
        prev = Some(c);
    }
    if !literal.is_empty() {
        tokens.push(Token::Literal(literal.into_bytes()));
    }
    tokens
}

/// True when a required (non-optional) token holds a letter (a typed mark
/// is no letter of its own).
fn has_required_letter(tokens: &[Token]) -> bool {
    tokens.iter().any(|t| match t {
        Token::Literal(bytes) => {
            std::str::from_utf8(bytes).is_ok_and(|s| s.chars().any(|c| !crate::tokenizer::character_classifier::is_term_mark(c)))
        }
        _ => false,
    })
}

impl WildcardPattern {
    /// Parses `pattern` (already normalized like an index term).
    pub fn parse(pattern: &str) -> Result<WildcardPattern, WildcardRejected> {
        let tokens = tokenize(pattern);
        if !has_required_letter(&tokens) {
            return Err(WildcardRejected::NoLetters);
        }
        Ok(WildcardPattern {
            tokens,
            ignore_quotes: false,
            free_marks: pattern.chars().any(crate::tokenizer::character_classifier::is_term_mark),
        })
    }

    /// True when the pattern carries typed marks it requires (vocalized
    /// matching, see [`crate::search::term_expansion::options_automaton::required_marks_form`]): its automaton
    /// then reads a term's marks itself, so it runs on the marked term.
    pub fn requires_marks(&self) -> bool {
        self.free_marks
    }

    /// True when the quote is transparent.
    pub fn ignore_quotes(&self) -> bool {
        self.ignore_quotes
    }

    /// Parses `pattern` with the quote transparent: quotes in the pattern are
    /// dropped and quotes in indexed terms are skipped.
    pub fn parse_ignoring_quotes(pattern: &str) -> Result<WildcardPattern, WildcardRejected> {
        let stripped: String = pattern.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect();
        let mut parsed = WildcardPattern::parse(&stripped)?;
        parsed.ignore_quotes = true;
        Ok(parsed)
    }
}

// ── The automaton ───────────────────────────────────────────────────────
//
// NFA config packed in a u64: held lead byte(8) | variant(8) | token(16) |
// literal offset(16) | star chars used(8) | pending continuation bytes(8).
// `variant` and `used` are always 0 since the `?` variants and the `*`
// budget are gone (appendix F); the layout is kept.
// The held byte (vocalized patterns only) is the lead byte of a two-byte
// char read but not resolved yet: with `pending` = [`HOLD_MARK`] a possible
// free mark, otherwise the char a star is consuming (a mark is not one).

/// `pending` value of a config holding the lead byte of a possible free mark.
const HOLD_MARK: u32 = 0xFE;
const HELD_SHIFT: u32 = 56;

#[inline]
fn pack(variant: usize, token: usize, offset: usize, used: u32, pending: u32) -> u64 {
    ((variant as u64) << 48)
        | ((token as u64) << 32)
        | ((offset as u64) << 16)
        | ((used as u64) << 8)
        | pending as u64
}
#[inline]
fn unpack(c: u64) -> (usize, usize, usize, u32, u32) {
    (
        ((c >> 48) & 0xFF) as usize,
        ((c >> 32) & 0xFFFF) as usize,
        ((c >> 16) & 0xFFFF) as usize,
        ((c >> 8) & 0xFF) as u32,
        (c & 0xFF) as u32,
    )
}
#[inline]
fn held(c: u64) -> u8 {
    (c >> HELD_SHIFT) as u8
}
#[inline]
fn with_held(c: u64, lead: u8) -> u64 {
    (c & !(0xFF << HELD_SHIFT)) | (u64::from(lead) << HELD_SHIFT)
}

/// UTF-8 sequence length from a lead byte (1 for ASCII).
#[inline]
fn utf8_len(lead: u8) -> u32 {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// Byte automaton for a [`WildcardPattern`].
#[derive(Debug, Clone)]
pub struct WildcardAutomaton {
    pattern: WildcardPattern,
}

impl WildcardAutomaton {
    /// Wraps a parsed pattern.
    pub fn new(pattern: WildcardPattern) -> WildcardAutomaton {
        WildcardAutomaton { pattern }
    }

    /// True when the pattern requires typed marks
    /// ([`WildcardPattern::requires_marks`]): it reads a term's marks itself.
    pub fn requires_marks(&self) -> bool {
        self.pattern.free_marks
    }

    /// True when the whole `term` matches the pattern.
    pub fn accepts(&self, term: &[u8]) -> bool {
        let mut state = self.start();
        for &b in term {
            if !self.can_match(&state) {
                return false;
            }
            state = self.accept(&state, b);
        }
        self.is_match(&state)
    }

    fn close_into(&self, config: u64, set: &mut Vec<u64>) {
        if set.contains(&config) {
            return;
        }
        set.push(config);
        let (v, t, off, used, pending) = unpack(config);
        let tokens = &self.pattern.tokens;
        // A star with no char in progress may also match nothing more, and
        // an optional letter not begun may be skipped.
        if pending == 0 && t < tokens.len() {
            match tokens[t] {
                Token::Star => self.close_into(pack(v, t + 1, 0, used, 0), set),
                Token::Optional(_) if off == 0 => self.close_into(pack(v, t + 1, 0, used, 0), set),
                _ => {}
            }
        }
    }

    fn step(&self, config: u64, byte: u8, out: &mut Vec<u64>) {
        let (v, t, off, used, pending) = unpack(config);
        let tokens = &self.pattern.tokens;
        if pending == HOLD_MARK {
            // a free mark: skipped, back where it began
            if crate::search::term_expansion::ignore_nikud::is_mark_char(held(config), byte) {
                self.close_into(pack(v, t, off, used, 0), out);
            }
            return;
        }
        if pending > 0 {
            // continuation byte of a char a star is consuming (a mark is
            // zero width, never a star's char: the free-mark path reads it)
            if byte & 0xC0 == 0x80 && !crate::search::term_expansion::ignore_nikud::is_mark_char(held(config), byte) {
                self.close_into(pack(v, t, 0, used, pending - 1), out);
            }
            return;
        }
        // Vocalized: any mark of the term may be free (a typed one is also
        // read by its literal below, as required).
        if self.pattern.free_marks && crate::search::term_expansion::ignore_nikud::is_mark_lead(byte) {
            let hold = with_held(pack(v, t, off, used, HOLD_MARK), byte);
            if !out.contains(&hold) {
                out.push(hold);
            }
        }
        let Some(token) = tokens.get(t) else {
            // A quote after the whole pattern (a trailing geresh is part of
            // its word) is zero-width when quotes are transparent.
            if crate::tokenizer::character_classifier::is_term_quote_byte(byte) && self.pattern.ignore_quotes {
                self.close_into(config, out);
            }
            return;
        };
        match token {
            Token::Literal(lit) | Token::Optional(lit) => {
                if lit[off] == byte {
                    if off + 1 == lit.len() {
                        self.close_into(pack(v, t + 1, 0, used, 0), out);
                    } else {
                        self.close_into(pack(v, t, off + 1, used, 0), out);
                    }
                } else if crate::tokenizer::character_classifier::is_term_quote_byte(byte) && self.pattern.ignore_quotes {
                    self.close_into(config, out); // zero-width quote inside the literal
                }
            }
            Token::Star => {
                if byte & 0xC0 == 0x80 {
                    return; // stray continuation byte
                }
                // The canonical quote is not a letter: FtsLib's terms carried none.
                if crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                    self.close_into(config, out);
                    return;
                }
                // no budget: a star matches any number of chars
                let len = utf8_len(byte);
                let next = pack(v, t, 0, used, len - 1);
                let next = if self.pattern.free_marks && len == 2 {
                    with_held(next, byte)
                } else {
                    next
                };
                self.close_into(next, out);
            }
        }
    }
}

impl Automaton for WildcardAutomaton {
    type State = Vec<u64>;

    fn start(&self) -> Vec<u64> {
        let mut set = Vec::new();
        self.close_into(pack(0, 0, 0, 0, 0), &mut set);
        set.sort_unstable();
        set
    }

    fn is_match(&self, state: &Vec<u64>) -> bool {
        state.iter().any(|&c| {
            let (_, t, _, _, pending) = unpack(c);
            pending == 0 && t == self.pattern.tokens.len()
        })
    }

    fn can_match(&self, state: &Vec<u64>) -> bool {
        !state.is_empty()
    }

    fn accept(&self, state: &Vec<u64>, byte: u8) -> Vec<u64> {
        let mut out = Vec::with_capacity(state.len());
        for &c in state {
            self.step(c, byte, &mut out);
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Tantivy query for one wildcard pattern, capped at
/// [`DEFAULT_MAX_EXPANDED_TERMS`] across all segments (shortest first).
#[derive(Debug, Clone)]
pub struct HebrewWildcardQuery {
    field: Field,
    pattern: WildcardPattern,
    matched_terms_sink: Option<MatchedTermsSink>,
    max_expansions: usize,
    /// The search's cancel flag: a cancelled search ends the dictionary walk.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The scope the cap counts terms in (see [`Self::set_term_scope`]).
    term_scope: Option<tantivy::query::TermScope>,
    /// The index keeps marks in its terms: they are read as zero width.
    marked_terms: bool,
}

impl HebrewWildcardQuery {
    /// Parses `pattern`; a rejected pattern means "skip this AND slot".
    pub fn new(field: Field, pattern: &str) -> Result<HebrewWildcardQuery, WildcardRejected> {
        Ok(HebrewWildcardQuery {
            field,
            pattern: WildcardPattern::parse(pattern)?,
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
            marked_terms: false,
        })
    }

    /// As [`new`](Self::new), with the quote transparent (התעלם מגרשיים).
    pub fn new_ignoring_quotes(field: Field, pattern: &str) -> Result<HebrewWildcardQuery, WildcardRejected> {
        Ok(HebrewWildcardQuery {
            field,
            pattern: WildcardPattern::parse_ignoring_quotes(pattern)?,
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
            marked_terms: false,
        })
    }

    /// Collects the matched forms into `sink` during the search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// Overrides the expansion cap.
    pub fn set_max_expansions(&mut self, cap: usize) {
        self.max_expansions = cap;
    }

    /// Ends the dictionary walk once `cancel` is cancelled (the search then
    /// reports [`crate::Error::Cancelled`]); None = not cancellable.
    pub fn set_cancel(&mut self, cancel: Option<&crate::CancelToken>) {
        self.cancel = cancel.map(|t| t.flag());
    }

    /// Under the cap, only the terms with a document in `scope` are kept and
    /// counted (the cap and truncation of a filtered search, NE-013).
    pub fn set_term_scope(&mut self, scope: tantivy::query::TermScope) {
        self.term_scope = Some(scope);
    }

    /// The expansion cap.
    pub fn max_expansions(&self) -> usize {
        self.max_expansions
    }

    /// The parsed pattern.
    pub fn pattern(&self) -> &WildcardPattern {
        &self.pattern
    }

    /// The automaton the walk runs (for verifying candidates found another way).
    pub fn automaton(&self) -> WildcardAutomaton {
        WildcardAutomaton::new(self.pattern.clone())
    }

    /// The index keeps marks in its terms (`keep_marks`): the pattern then
    /// reads them as zero width ([`crate::search::term_expansion::ignore_nikud::MarkFree`]), so it matches
    /// what it matches on the mark-stripped index. A pattern with typed
    /// (required) marks reads them itself ([`WildcardPattern::requires_marks`]).
    pub fn set_marked_terms(&mut self, marked_terms: bool) {
        self.marked_terms = marked_terms;
    }

    fn plan<'s>(&'s self, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search::term_expansion::ignore_nikud::WeightPlan<'s> {
        crate::search::term_expansion::ignore_nikud::WeightPlan {
            field: self.field,
            cancel: self.cancel.clone(),
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            scope: self.term_scope.clone(),
            segments,
            pinned: Vec::new(),
            marked_terms: self.marked_terms,
            // a vocalized pattern reads the marks itself
            mark_free: self.marked_terms && !self.pattern.free_marks,
            rank: None,
        }
    }

    /// This pattern as a span slot, capped across all segments.
    pub fn span_slot(&self, searcher: &tantivy::Searcher) -> tantivy::Result<Arc<dyn SpanTermSource>> {
        Ok(self.plan(Some(searcher.segment_readers())).span(self.automaton()))
    }
}

impl Query for HebrewWildcardQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(self.plan(enable_scoring.searcher().map(|s| s.segment_readers())).boxed(self.automaton()))
    }
}

//! Term expansion (word matching): how one query word is matched against the index, i.e.
//! expanded into the index terms it stands for.
//!
//! - [`word_terms`]: a typed word into its index terms.
//! - [`ignore_nikud`]: nikud and te'amim ignored or kept.
//! - [`ignore_quotes`]: quote marks ignored inside words.
//! - [`spelling_variants`]: full and defective spelling (ktiv male / haser).
//! - [`word_variants`]: variant forms of a word (typos, prefixes, suffixes).
//! - [`divine_name_placeholders`]: placeholder spellings of the divine names.
//! - [`options_automaton`]: the term automaton that applies these rules in the dictionary walk.
//! - [`term_set_automaton`]: an automaton over an explicit term set (exact terms of a word).

pub mod word_terms {
//! One word's terms: the text normalisation of a word given with its kind
//! as a flag (no query syntax: the library takes words + flags, each app
//! parses its own syntax, appendix H).
//!
//! Rules (Otzaria's word rule, FtsLib's scanner):
//! - A word is cut into pieces at every char that is not a word char, a
//!   quote, a transparent char or `?` / `%`; each piece is cut into
//!   sub-words by the text's word rule ([`crate::tokenizer::plain_text_tokenizer`]; `*` and `?`
//!   counting as word chars for a wildcard): other transparent chars
//!   (`. [ ] ~ ^ $ \ +`, bidi controls) join and vanish, quotes are kept as
//!   the index keeps them (`'`, `"`, a trailing geresh kept, a trailing
//!   gershayim dropped), typographic quotes and presentation forms fold,
//!   marks are stripped (kept with `keep_marks`), every script is lowercased
//!   and none splits from another.
//! - A literal of any length is a word, one letter or a digit run included.
//!   One whose term has [`MAX_TERM_BYTES`](crate::tokenizer::character_classifier::MAX_TERM_BYTES)
//!   bytes or more has no index term: it is [`QueryTerm::Unindexed`], a
//!   word that keeps its one position.

use crate::tokenizer::character_classifier::{is_indexable_len, is_quote, is_transparent, is_word_char};
use crate::tokenizer::plain_text_tokenizer::{next_token_boundaries, Normalizer};

/// What one word searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryTerm {
    /// A literal word (letters and digits, any length).
    Word(String),
    /// A literal whose term is too long to be indexed: it matches no term
    /// but keeps its one position (the text keeps such a word's position).
    Unindexed(String),
    /// A `*` / `?` pattern.
    Wildcard(String),
    /// A fuzzy word at an edit distance (the word's `fuzzy_distance` flag).
    Fuzzy { word: String, distance: u8 },
    /// FtsLib's grammar tables (prefixes and / or suffixes).
    Grammar { word: String, prefixes: bool, suffixes: bool },
}

/// A char that stays inside a piece: a word char, a quote, a transparent
/// char, or `?` / `%` (kept inside a typed word's text so its pieces stay
/// whole; `*` and `~` are transparent chars).
fn is_piece_char(c: char) -> bool {
    is_word_char(c) || is_quote(c) || is_transparent(c) || c == '?' || c == '%'
}

/// How one word given as flags ([`word_terms`]) searches: a plain literal, a
/// `*` / `?` pattern, or FtsLib's grammar tables (`%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    Plain,
    Wildcard,
    Grammar { prefixes: bool, suffixes: bool },
}

/// The terms of ONE word given with its kind as a flag (no query syntax: no
/// operator in `text` is read, no `|` or whitespace split). The word rule
/// cuts it into sub-words
/// (maqaf, punctuation; a sub-word with no letter is skipped); a sub-word
/// too long to be indexed is [`QueryTerm::Unindexed`]. `Wildcard`: a
/// sub-word holding `*` / `?` is a wildcard, the others literals (as the
/// FtsLib syntax's `a-b*`). The paired-reading reduction is the host's text helper,
/// not applied here. Empty when nothing can search.
pub fn word_terms(text: &str, kind: WordKind, keep_marks: bool) -> Vec<Option<QueryTerm>> {
    let wildcards = kind == WordKind::Wildcard;
    let (grammar, prefixes, suffixes) = match kind {
        WordKind::Grammar { prefixes, suffixes } => (true, prefixes, suffixes),
        _ => (false, false, false),
    };
    let mut out = Vec::new();
    for piece in text.split(|c: char| !is_piece_char(c)).filter(|t| !t.is_empty()) {
        out.extend(piece_terms(piece, grammar, prefixes, suffixes, wildcards, keep_marks).into_iter().map(Some));
    }
    out
}

/// The words of one piece with its operators already read.
fn piece_terms(
    text: &str,
    grammar: bool,
    prefixes: bool,
    suffixes: bool,
    wildcards: bool,
    keep_marks: bool,
) -> Vec<QueryTerm> {
    let plain = Normalizer { keep_marks: false, wildcards };
    let marked = Normalizer { keep_marks: true, wildcards };
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some((s, e)) = next_token_boundaries(text, pos, wildcards) {
        pos = e;
        let word = &text[s..e];
        // one normalization per word: the marked one on an index that keeps
        // marks (a `%` word then takes the plain one)
        let searched = if keep_marks { marked.normalize(word) } else { plain.normalize(word) };
        if wildcards && searched.text.contains(['*', '?']) {
            // A wildcard keeps its typed marks on an index that keeps them
            // (the engine keeps the required ones, or drops them all when
            // nikud / te'amim matching is off).
            out.push(QueryTerm::Wildcard(searched.text));
        } else if grammar {
            let word = if keep_marks { plain.normalize(word).text } else { searched.text };
            out.push(QueryTerm::Grammar { word, prefixes, suffixes });
        } else {
            out.push(if is_indexable_len(searched.term_bytes) {
                QueryTerm::Word(searched.text)
            } else {
                QueryTerm::Unindexed(searched.text)
            });
        }
    }
    out
}
}

pub mod ignore_nikud {
//! Marks (nikud, te'amim, combining accents) as zero-width characters of a
//! term automaton: the walks over an index that keeps marks.
//!
//! An index built with `keep_marks` stores every term with its marks, in
//! canonical order ([`crate::tokenizer::character_classifier::push_mark_canonical`]). A search that
//! does not match marks must return exactly what the mark-stripped index
//! returns, so every walk reads the marks of a term as zero-width: it walks
//! the term dictionary as if each term were its mark-free form. That is
//! [`MarkFree`]: it wraps ANY term automaton (word walk, wildcard, `%`,
//! fuzzy DFA, user regex) built on mark-free text and skips the mark
//! characters of the term it reads, as walk states (the wrapper's state is
//! the inner state plus a held lead byte). The expansion cap counts the
//! mark-free forms too: [`zero_width_chars`] gives tantivy the marks as
//! zero-width characters, so a vocalized term is as short as its letters and
//! all the vocalized spellings of one word share one slot.
//!
//! A search that matches marks (Otzaria's `match_nikud` / `match_teamim`)
//! is the word walk itself with the typed marks required on their letters
//! and every other mark free ([`crate::search::term_expansion::options_automaton`]).

use tantivy::termdict::ZeroWidthChars;
use tantivy_fst::Automaton;

use crate::tokenizer::character_classifier::{is_term_mark, TERM_MARK_RANGES};

/// The quote bytes the tokenizer keeps inside terms (`'` and `"`): zero
/// width on every index (\u{05E8}\u{05E9}"\u{05D9} is as short as
/// \u{05E8}\u{05E9}\u{05D9}, as in FtsLib whose terms carried no quotes).
pub const ZERO_WIDTH_QUOTES: ZeroWidthChars = ZeroWidthChars::new(b"\"'");

/// The quotes and the term marks ([`TERM_MARK_RANGES`]): the zero-width
/// characters of an index that keeps marks.
pub const ZERO_WIDTH_QUOTES_AND_MARKS: ZeroWidthChars = ZERO_WIDTH_QUOTES.with_ranges(&TERM_MARK_RANGES);

/// The zero-width characters of a dictionary: quotes, plus the marks when
/// its terms keep them.
pub fn zero_width_chars(marked_terms: bool) -> ZeroWidthChars {
    if marked_terms {
        ZERO_WIDTH_QUOTES_AND_MARKS
    } else {
        ZERO_WIDTH_QUOTES
    }
}

/// How a term automaton is turned into a tantivy weight: its field, sink,
/// cap, and whether the dictionary's terms keep marks.
#[derive(Clone)]
pub(crate) struct WeightPlan<'a> {
    pub field: tantivy::schema::Field,
    pub sink: Option<&'a tantivy::query::MatchedTermsSink>,
    /// The expansion cap, one cap over all `segments`; None or 0 =
    /// uncapped.
    pub cap: Option<usize>,
    /// The searcher's segments (the cap is global across them); None = per
    /// segment.
    pub segments: Option<&'a [tantivy::SegmentReader]>,
    /// Terms that always keep a slot under the cap (the exact word typed and
    /// its quote-free twin).
    pub pinned: Vec<Vec<u8>>,
    /// The dictionary's terms keep marks: the cap counts mark-free forms.
    pub marked_terms: bool,
    /// Wrap the automaton in [`MarkFree`] (a mark-free automaton over a
    /// dictionary that keeps marks).
    pub mark_free: bool,
    /// Which terms are best under the cap (lowest first, e.g. a fuzzy
    /// term's edit distance); None = shortest first.
    pub rank: Option<tantivy::query::ExpansionRank>,
    /// The search's cancel flag: once set the walk visits no further
    /// dictionary branch ([`Cancellable`]); None = not cancellable.
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Under the cap, only terms with a document in this scope count (NE-013).
    pub scope: Option<tantivy::query::TermScope>,
}

/// The exact typed form of `word` and its quote-free twin, as pinned terms
/// (public for the FM sidecar's expansion, which pins the same terms).
pub fn exact_forms(word: &str) -> Vec<Vec<u8>> {
    let mut forms = vec![word.as_bytes().to_vec()];
    let quote_free: String = word.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect();
    if quote_free != word && !quote_free.is_empty() {
        forms.push(quote_free.into_bytes());
    }
    forms
}

impl WeightPlan<'_> {
    fn weight<A>(&self, automaton: A) -> tantivy::query::AutomatonWeight<A>
    where
        A: Automaton + Send + Sync + 'static,
        A::State: Clone,
    {
        let mut weight = tantivy::query::AutomatonWeight::new(self.field, automaton);
        if let Some(sink) = self.sink {
            weight.set_matched_terms_sink(sink.clone());
        }
        if let Some(cap) = self.cap.filter(|&cap| cap > 0) {
            weight.set_max_expansions(cap);
            weight.set_pinned_terms(self.pinned.clone());
            if let Some(segments) = self.segments {
                weight.set_cap_across_segments(segments);
            }
            if let Some(scope) = &self.scope {
                weight.set_term_scope(scope.clone());
            }
        }
        weight.set_zero_width_chars(zero_width_chars(self.marked_terms));
        if let Some(rank) = &self.rank {
            weight.set_expansion_rank(rank.clone());
        }
        weight
    }

    /// The query weight of `automaton` (wrapped in [`MarkFree`] when asked,
    /// and in [`Cancellable`] when the search can be cancelled).
    pub fn boxed<A>(&self, automaton: A) -> Box<dyn tantivy::query::Weight>
    where
        A: Automaton + Send + Sync + 'static,
        A::State: Clone,
    {
        match (self.mark_free, self.cancel.clone()) {
            (true, Some(c)) => Box::new(self.weight(Cancellable::new(MarkFree::new(automaton), c))),
            (true, None) => Box::new(self.weight(MarkFree::new(automaton))),
            (false, Some(c)) => Box::new(self.weight(Cancellable::new(automaton, c))),
            (false, None) => Box::new(self.weight(automaton)),
        }
    }

    /// The span slot of `automaton` (wrapped as in [`Self::boxed`]).
    pub fn span<A>(&self, automaton: A) -> std::sync::Arc<dyn tantivy::query::SpanTermSource>
    where
        A: Automaton + Send + Sync + 'static,
        A::State: Clone,
    {
        match (self.mark_free, self.cancel.clone()) {
            (true, Some(c)) => std::sync::Arc::new(self.weight(Cancellable::new(MarkFree::new(automaton), c))),
            (true, None) => std::sync::Arc::new(self.weight(MarkFree::new(automaton))),
            (false, Some(c)) => std::sync::Arc::new(self.weight(Cancellable::new(automaton, c))),
            (false, None) => std::sync::Arc::new(self.weight(automaton)),
        }
    }
}

/// An automaton that stops the dictionary walk once its search is
/// cancelled: from then on no state can match, so the walk visits no further
/// branch and ends at once (the terms found so far stay; the search reports
/// [`crate::Error::Cancelled`] instead of its result). One relaxed atomic
/// load per visited state.
#[derive(Debug, Clone)]
pub struct Cancellable<A> {
    inner: A,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl<A> Cancellable<A> {
    pub fn new(inner: A, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Cancellable { inner, cancel }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl<A: Automaton> Automaton for Cancellable<A> {
    type State = A::State;

    fn start(&self) -> Self::State {
        self.inner.start()
    }

    fn is_match(&self, state: &Self::State) -> bool {
        !self.cancelled() && self.inner.is_match(state)
    }

    fn can_match(&self, state: &Self::State) -> bool {
        !self.cancelled() && self.inner.can_match(state)
    }

    fn will_always_match(&self, state: &Self::State) -> bool {
        !self.cancelled() && self.inner.will_always_match(state)
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        self.inner.accept(state, byte)
    }
}

/// A UTF-8 lead byte that can start a term mark: U+0300..U+036F (0xCC,
/// 0xCD) and U+0591..U+05C7 (0xD6, 0xD7).
#[inline]
pub(crate) fn is_mark_lead(byte: u8) -> bool {
    matches!(byte, 0xCC | 0xCD | 0xD6 | 0xD7)
}

/// Whether the two-byte character `lead`, `tail` is a term mark.
#[inline]
pub(crate) fn is_mark_char(lead: u8, tail: u8) -> bool {
    if tail & 0xC0 != 0x80 || !is_mark_lead(lead) {
        return false;
    }
    let code = (u32::from(lead & 0x1F) << 6) | u32::from(tail & 0x3F);
    char::from_u32(code).is_some_and(is_term_mark)
}

/// `term` (UTF-8 bytes) without its term marks.
pub fn strip_mark_bytes(term: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0;
    while i < term.len() {
        let mark = i + 1 < term.len() && is_mark_char(term[i], term[i + 1]);
        let len = if mark { 2 } else { 1 };
        match (&mut out, mark) {
            (None, true) => out = Some(term[..i].to_vec()),
            (Some(out), false) => out.push(term[i]),
            _ => {}
        }
        i += len;
    }
    match out {
        Some(out) => std::borrow::Cow::Owned(out),
        None => std::borrow::Cow::Borrowed(term),
    }
}

/// Wraps `A` (built on mark-free text): accepts a term when `A` accepts it
/// with its term marks removed. Each mark is a zero-width step: the lead
/// byte of a possible mark is held until its tail shows whether it is a
/// mark (skipped) or another character (fed to `A`).
#[derive(Debug, Clone)]
pub struct MarkFree<A> {
    inner: A,
}

impl<A> MarkFree<A> {
    pub fn new(inner: A) -> Self {
        MarkFree { inner }
    }

    /// The wrapped automaton.
    pub fn inner(&self) -> &A {
        &self.inner
    }
}

/// The inner state, and the held lead byte of a possible mark (0: none).
#[derive(Clone, Debug)]
pub struct MarkFreeState<S> {
    inner: S,
    held: u8,
}

impl<A: Automaton> Automaton for MarkFree<A>
where
    A::State: Clone,
{
    type State = MarkFreeState<A::State>;

    fn start(&self) -> Self::State {
        MarkFreeState { inner: self.inner.start(), held: 0 }
    }

    fn is_match(&self, state: &Self::State) -> bool {
        state.held == 0 && self.inner.is_match(&state.inner)
    }

    fn can_match(&self, state: &Self::State) -> bool {
        // With a held lead the inner state is the one before it: alive (a
        // mark keeps it), so the term may still match.
        self.inner.can_match(&state.inner)
    }

    fn will_always_match(&self, state: &Self::State) -> bool {
        state.held == 0 && self.inner.will_always_match(&state.inner)
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        if state.held != 0 {
            if is_mark_char(state.held, byte) {
                return MarkFreeState { inner: state.inner.clone(), held: 0 };
            }
            let after_lead = self.inner.accept(&state.inner, state.held);
            return MarkFreeState { inner: self.inner.accept(&after_lead, byte), held: 0 };
        }
        if is_mark_lead(byte) {
            return MarkFreeState { inner: state.inner.clone(), held: byte };
        }
        MarkFreeState { inner: self.inner.accept(&state.inner, byte), held: 0 }
    }
}
}

pub mod ignore_quotes {
//! Quote-free term matching at query time: Otzaria's `QuoteTransparent`
//! (otzaria_search_engine `rust/src/quote_expansion.rs`), ported.
//!
//! Otzaria's indexer once emitted, beside every word carrying a geresh or
//! gershayim (`רמב"ם`), a quote-free twin at the same position (`רמבם`), so a
//! query for `רמבם` matched both. Its schema 6 dropped the twin and gives the
//! same answers at query time: every term automaton is wrapped so that it
//! accepts an index term as written OR with all its quotes removed. Our index
//! never had a twin (bare-minimum index), so this wrapper is the whole feature.
//!
//! Semantics (exactly Otzaria's): a term is accepted when the inner automaton
//! accepts it as written, or accepts it with every quote byte removed, provided
//! that quote-free form has at least one letter. So `רמבם` finds `רמב"ם`, while
//! `רמב"ם` (quote typed) still needs the quote in the term, unless התעלם
//! מגרשיים strips it from the query. It composes with every other option: the
//! inner automaton (prefixes, suffixes, ktiv, …) runs on the quote-free bytes.

use tantivy_fst::Automaton;

use crate::tokenizer::character_classifier::is_term_quote_byte;

/// Wraps `A`: accepts a term `A` accepts as written or without its quotes.
/// With `enabled == false` it is `A` itself.
#[derive(Debug)]
pub struct QuoteFree<A> {
    inner: A,
    enabled: bool,
}

impl<A> QuoteFree<A> {
    pub fn new(inner: A, enabled: bool) -> Self {
        QuoteFree { inner, enabled }
    }
}

/// The literal run and the quote-free run of the inner automaton; a single
/// run until the first quote byte, which is the common case.
#[derive(Clone, Debug)]
pub enum QuoteFreeState<S> {
    /// No quote yet; `letters`: a non-quote byte was consumed.
    Same { state: S, letters: bool },
    Split {
        literal: Option<S>,
        bare: Option<S>,
        /// The quote-free run consumed a letter: an all-quote term has none.
        bare_letters: bool,
    },
}

impl<A: Automaton> Automaton for QuoteFree<A>
where
    A::State: Clone,
{
    type State = QuoteFreeState<A::State>;

    fn start(&self) -> Self::State {
        QuoteFreeState::Same {
            state: self.inner.start(),
            letters: false,
        }
    }

    fn is_match(&self, state: &Self::State) -> bool {
        match state {
            QuoteFreeState::Same { state, .. } => self.inner.is_match(state),
            QuoteFreeState::Split {
                literal,
                bare,
                bare_letters,
            } => {
                literal.as_ref().is_some_and(|s| self.inner.is_match(s))
                    || (*bare_letters && bare.as_ref().is_some_and(|s| self.inner.is_match(s)))
            }
        }
    }

    fn can_match(&self, state: &Self::State) -> bool {
        match state {
            QuoteFreeState::Same { state, .. } => self.inner.can_match(state),
            QuoteFreeState::Split { literal, bare, .. } => {
                literal.as_ref().is_some_and(|s| self.inner.can_match(s))
                    || bare.as_ref().is_some_and(|s| self.inner.can_match(s))
            }
        }
    }

    fn will_always_match(&self, state: &Self::State) -> bool {
        // Before any quote the term is read as written: the literal run alone
        // decides, so the inner automaton's answer holds.
        match state {
            QuoteFreeState::Same { state, .. } => self.inner.will_always_match(state),
            QuoteFreeState::Split { .. } => false,
        }
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        let alive = |s: A::State| self.inner.can_match(&s).then_some(s);
        match state {
            QuoteFreeState::Same { state, .. } if !self.enabled || !is_term_quote_byte(byte) => {
                QuoteFreeState::Same {
                    state: self.inner.accept(state, byte),
                    letters: true,
                }
            }
            QuoteFreeState::Same { state, letters } => QuoteFreeState::Split {
                literal: alive(self.inner.accept(state, byte)),
                bare: alive(state.clone()),
                bare_letters: *letters,
            },
            QuoteFreeState::Split {
                literal,
                bare,
                bare_letters,
            } => QuoteFreeState::Split {
                literal: literal.as_ref().and_then(|s| alive(self.inner.accept(s, byte))),
                bare: if is_term_quote_byte(byte) {
                    bare.clone()
                } else {
                    bare.as_ref().and_then(|s| alive(self.inner.accept(s, byte)))
                },
                bare_letters: *bare_letters || !is_term_quote_byte(byte),
            },
        }
    }
}
}

pub mod spelling_variants {
//! FtsLib's ktiv male / haser rules: a port, step for step, of
//! `FtsLib/Search/KetivExpander.cs` (KitveiHakodesh `71162c83`), the rule
//! set the walk uses with [`crate::KtivRules::FtsLib`]. The forms become core
//! forms of the walk's trie, exactly as Otzaria's ktiv forms do.
//!
//! Steps (`Expand(term, maxVariants = 40)`), on UTF-16 units as .NET:
//! 0. A term under 3 units has no variants.
//! 1. Strip the first preserved suffix (table order, longest first) that the
//!    term ends with and is longer than.
//! 2. A vav / yod at the stem's first or last index is consonantal.
//! 3. Skeleton = the stem without its non-consonantal vav / yod; the
//!    skeleton's consonant positions are its letters alef..tav other than
//!    vav / yod, plus the consonantal vav / yod.
//! 4. Each non-consonantal vav / yod deleted from the stem alone, + suffix
//!    (no cap check), if the result has >= 2 units and is not the term.
//! 5. Under 2 skeleton consonants: go to step 8.
//! 6. The bare skeleton + suffix (no cap check), then for each base-3 mask
//!    over the first min(gaps, 4) gaps (0 none, 1 vav, 2 yod), while the set
//!    holds fewer than the cap: skip a mask with no insertion or with two
//!    insertions after adjacent skeleton positions; insert after each chosen
//!    consonant, + suffix.
//! 7. (fall through)
//! 8. For each stem unit but the last that is a consonant, for vav then yod,
//!    while under the cap: unless the next unit is that same letter, insert it
//!    after the unit, + suffix, if not the term and >= 2 units.
//!
//! The set never holds the term itself; the cap counts distinct forms.

use std::collections::HashSet;

const YOD: u16 = 0x05D9;
const VAV: u16 = 0x05D5;

/// FtsLib's `KetivExpander.MaxVariants`.
pub const FTSLIB_KTIV_MAX_VARIANTS: usize = 40;

/// FtsLib's `PreservedSuffixes`, in its order (from the code's `\u` escapes).
pub const FTSLIB_PRESERVED_SUFFIXES: [&str; 15] = [
    "\u{05D5}\u{05D9}\u{05D5}\u{05EA}",
    "\u{05D9}\u{05D5}\u{05EA}",
    "\u{05D5}\u{05EA}",
    "\u{05D9}\u{05DF}",
    "\u{05D9}\u{05DD}",
    "\u{05D9}\u{05EA}",
    "\u{05D5}\u{05DF}",
    "\u{05EA}\u{05D9}",
    "\u{05E0}\u{05D5}",
    "\u{05DB}\u{05DD}",
    "\u{05DB}\u{05DF}",
    "\u{05D4}\u{05DD}",
    "\u{05D4}\u{05DF}",
    "\u{05DA}",
    "\u{05D4}",
];

fn is_hebrew_consonant(c: u16) -> bool {
    (0x05D0..=0x05EA).contains(&c) && c != VAV && c != YOD
}

/// Insertion-ordered set whose length is FtsLib's `HashSet.Count`.
struct Forms {
    seen: HashSet<Vec<u16>>,
    list: Vec<Vec<u16>>,
}

impl Forms {
    fn add(&mut self, v: Vec<u16>) {
        if self.seen.insert(v.clone()) {
            self.list.push(v);
        }
    }
    fn len(&self) -> usize {
        self.list.len()
    }
}

/// FtsLib's `KetivExpander.Expand(term, max)`: the variants of `term`, the
/// term itself left out, in generation order.
pub fn ftslib_ketiv_variants(term: &str, max_variants: usize) -> Vec<String> {
    let term_u: Vec<u16> = term.encode_utf16().collect();
    if term_u.len() < 3 {
        return Vec::new();
    }
    // Step 1
    let mut stem: &[u16] = &term_u;
    let mut suffix: Vec<u16> = Vec::new();
    for s in FTSLIB_PRESERVED_SUFFIXES {
        let s: Vec<u16> = s.encode_utf16().collect();
        if term_u.ends_with(&s) && term_u.len() > s.len() {
            stem = &term_u[..term_u.len() - s.len()];
            suffix = s;
            break;
        }
    }
    let with_suffix = |mut v: Vec<u16>| {
        v.extend_from_slice(&suffix);
        v
    };
    // Step 2
    let protected =
        |i: usize| (stem[i] == VAV || stem[i] == YOD) && (i == 0 || i == stem.len() - 1);
    // Step 3
    let mut skeleton: Vec<u16> = Vec::with_capacity(stem.len());
    let mut consonants: Vec<usize> = Vec::new();
    for (i, &c) in stem.iter().enumerate() {
        let vowel_letter = (c == VAV || c == YOD) && !protected(i);
        if !vowel_letter {
            let pos = skeleton.len();
            skeleton.push(c);
            if is_hebrew_consonant(c) || protected(i) {
                consonants.push(pos);
            }
        }
    }
    let mut forms = Forms {
        seen: HashSet::new(),
        list: Vec::new(),
    };
    // Step 4
    for i in 0..stem.len() {
        let c = stem[i];
        if (c != VAV && c != YOD) || protected(i) {
            continue;
        }
        let mut buf = stem[..i].to_vec();
        buf.extend_from_slice(&stem[i + 1..]);
        let deletion = with_suffix(buf);
        if deletion.len() >= 2 && deletion != term_u {
            forms.add(deletion);
        }
    }
    if consonants.len() >= 2 {
        let bare = with_suffix(skeleton.clone());
        if bare != term_u {
            forms.add(bare);
        }
        // Step 5 (FtsLib's numbering): skeleton insertion pass.
        let effective_gaps = (consonants.len() - 1).min(4);
        let total = 3usize.pow(effective_gaps as u32);
        let mut mask = 0;
        while mask < total && forms.len() < max_variants {
            let mut insertions: Vec<(usize, u16)> = Vec::with_capacity(effective_gaps);
            let mut m = mask;
            for g in 0..effective_gaps {
                match m % 3 {
                    1 => insertions.push((consonants[g], VAV)),
                    2 => insertions.push((consonants[g], YOD)),
                    _ => {}
                }
                m /= 3;
            }
            mask += 1;
            if insertions.is_empty() || insertions.windows(2).any(|w| w[1].0 == w[0].0 + 1) {
                continue;
            }
            let mut sb = skeleton.clone();
            for (offset, &(after, ch)) in insertions.iter().enumerate() {
                sb.insert(after + 1 + offset, ch);
            }
            let variant = with_suffix(sb);
            if variant != term_u {
                forms.add(variant);
            }
        }
    }
    // Step 6 (FtsLib's numbering): original stem insertion pass.
    let mut i = 0;
    while i + 1 < stem.len() && forms.len() < max_variants {
        if is_hebrew_consonant(stem[i]) {
            for ch in [VAV, YOD] {
                if forms.len() >= max_variants {
                    break;
                }
                if stem[i + 1] == ch {
                    continue;
                }
                let mut sb = stem.to_vec();
                sb.insert(i + 1, ch);
                let variant = with_suffix(sb);
                if variant != term_u && variant.len() >= 2 {
                    forms.add(variant);
                }
            }
        }
        i += 1;
    }
    forms
        .list
        .into_iter()
        .map(|v| String::from_utf16_lossy(&v))
        .collect()
}
}

pub mod word_variants {
//! Core-word variant generators for the Otzaria walk options.
//!
//! Each generator expands a set of word variants; the walk composes the
//! enabled generators and feeds the result into the core trie. The index walk
//! itself verifies existence, so over-generation only costs trie size.

use std::collections::{BTreeSet, HashSet};

// Every word reaching these generators is a normalized query word
// (`word_terms` folds each geresh / gershayim form to `'` / `"`), so the
// term quotes are the only quotes it can hold (test
// `query_words_hold_only_term_quotes`).
use crate::tokenizer::character_classifier::is_term_quote;

/// The default cap on כתיב מלא/חסר variants of one form (Otzaria
/// `MAX_SPELLING_BRANCHES`); a request sets its own (`ktiv_max_variants`).
pub const KTIV_VARIANTS_CAP: usize = 32;

/// כתיב מלא/חסר, a port of Otzaria's `generate_spelling_variations`
/// (hebrew_query.rs): up to `limit` variants by rule-based edits of י/ו, the
/// word first, then one edit, two edits, … (deletions before insertions,
/// in the word's order), so a cap keeps the closest forms.
///
/// * Deletion: only a י/ו that is not at the edge of the word, at most one
///   per run of the same letter (מצוות→מצות, never מצת); in a run touching
///   the edge its inner member may go (וורד→ורד). No deletion of the י/ו
///   before a final ה (מצוה ↛ מצה).
/// * Insertion: י or ו inside the word only, at most one per gap, and two
///   inserted letters never end up adjacent (מצת ↛ מצוות; מצות → מצוות is
///   fine: the new ו is next to an existing one). A word of three letters
///   only takes ו after its first letter (כהן→כוהן; שבת ↛ שבות/שבית);
///   shorter words take none.
/// * At most 3 edits of י and 3 of ו per variant; never the same letter both
///   deleted and inserted (קודש ↛ קדוש); a deletion never leaves fewer than 3
///   letters (quotes not counted).
/// * A geresh/gershayim may be dropped anywhere, uncounted (רמב"ם → רמבם).
pub fn ktiv_male_haser_variants_limited(word: &str, limit: usize) -> Vec<String> {
    const MIN_SPELLING_LETTERS: usize = 3;
    const MIN_SPELLING_INSERTION_LETTERS: usize = 4;
    const MAX_EDITS_PER_LETTER: usize = 3;
    const MAX_EDIT_CANDIDATES: usize = 24;

    #[derive(Clone, Copy)]
    enum Edit {
        Del(usize),
        Ins(usize, char),
    }

    if word.is_empty() {
        return vec![String::new()];
    }
    if limit == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    if n >= 64 {
        return vec![word.to_string()];
    }
    let letters = chars.iter().filter(|&&c| !is_term_quote(c)).count();

    let mut edits: Vec<Edit> = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            'י' | 'ו' => {
                let run_start = i == 0 || chars[i - 1] != c;
                if run_start {
                    if let Some(del_at) = (i..n)
                        .take_while(|&j| chars[j] == c)
                        .find(|&j| j > 0 && j + 1 < n)
                        .filter(|&j| !(j + 2 == n && chars[n - 1] == 'ה'))
                    {
                        edits.push(Edit::Del(del_at));
                    }
                }
            }
            c if is_term_quote(c) => edits.push(Edit::Del(i)),
            _ => {}
        }
    }
    if letters >= MIN_SPELLING_INSERTION_LETTERS {
        for gap in 1..n {
            edits.push(Edit::Ins(gap, 'ו'));
            edits.push(Edit::Ins(gap, 'י'));
        }
    } else if letters == MIN_SPELLING_LETTERS && n == letters {
        edits.push(Edit::Ins(1, 'ו'));
    }
    edits.truncate(MAX_EDIT_CANDIDATES);
    let m = edits.len();

    let valid = |idx: &[usize]| -> bool {
        let (mut yod, mut vav) = (0usize, 0usize);
        let mut deleted = [false; 64];
        let mut deleted_letters = 0usize;
        let mut gaps: Vec<usize> = Vec::new();
        let mut removed: Vec<char> = Vec::new();
        let mut added: Vec<char> = Vec::new();
        for &i in idx {
            match edits[i] {
                Edit::Del(pos) => {
                    deleted[pos] = true;
                    removed.push(chars[pos]);
                    match chars[pos] {
                        'י' => yod += 1,
                        'ו' => vav += 1,
                        _ => {}
                    }
                    if !is_term_quote(chars[pos]) {
                        deleted_letters += 1;
                    }
                }
                Edit::Ins(gap, letter) => {
                    gaps.push(gap);
                    added.push(letter);
                    if letter == 'י' {
                        yod += 1;
                    } else {
                        vav += 1;
                    }
                }
            }
        }
        if yod > MAX_EDITS_PER_LETTER || vav > MAX_EDITS_PER_LETTER {
            return false;
        }
        if removed.iter().any(|c| added.contains(c)) {
            return false;
        }
        if letters - deleted_letters < MIN_SPELLING_LETTERS {
            return false;
        }
        gaps.windows(2).all(|pair| {
            let (g1, g2) = (pair[0], pair[1]);
            g1 != g2 && !(g1..g2).all(|p| deleted[p])
        })
    };

    let apply = |idx: &[usize]| -> String {
        let mut deleted = [false; 64];
        let mut inserts: Vec<(usize, char)> = Vec::new();
        for &i in idx {
            match edits[i] {
                Edit::Del(pos) => deleted[pos] = true,
                Edit::Ins(gap, letter) => inserts.push((gap, letter)),
            }
        }
        let mut out = String::with_capacity(word.len() + inserts.len() * 2);
        for i in 0..=n {
            for &(gap, letter) in &inserts {
                if gap == i {
                    out.push(letter);
                }
            }
            if i < n && !deleted[i] {
                out.push(chars[i]);
            }
        }
        out
    };

    let mut out = vec![word.to_string()];
    let mut seen: HashSet<String> = HashSet::from([word.to_string()]);
    let max_k = m.min(2 * MAX_EDITS_PER_LETTER + 2);
    'sizes: for k in 1..=max_k {
        if out.len() >= limit {
            break;
        }
        let mut idx: Vec<usize> = (0..k).collect();
        loop {
            if valid(&idx) {
                let v = apply(&idx);
                if seen.insert(v.clone()) {
                    out.push(v);
                    if out.len() >= limit {
                        break 'sizes;
                    }
                }
            }
            let mut i = k;
            loop {
                if i == 0 {
                    continue 'sizes;
                }
                i -= 1;
                if idx[i] < m - k + i {
                    idx[i] += 1;
                    for j in i + 1..k {
                        idx[j] = idx[j - 1] + 1;
                    }
                    break;
                }
            }
        }
    }
    out
}

/// [`ktiv_male_haser_variants_limited`] at [`KTIV_VARIANTS_CAP`], as a set.
pub fn ktiv_male_haser_variants(word: &str) -> BTreeSet<String> {
    ktiv_male_haser_variants_limited(word, KTIV_VARIANTS_CAP)
        .into_iter()
        .collect()
}

/// סיומות ארמיות: ending equivalence — final ה↔א (מלכה↔מלכא) and final ם↔ן
/// (חכמים↔חכמין). Returns the word plus its alternate ending when applicable.
pub fn aramaic_ending_variants(word: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    out.insert(word.to_string());
    let mut chars: Vec<char> = word.chars().collect();
    if let Some(last) = chars.last().copied() {
        let alt = match last {
            'ה' => Some('א'),
            'א' => Some('ה'),
            'ם' => Some('ן'),
            'ן' => Some('ם'),
            _ => None,
        };
        if let Some(alt) = alt {
            *chars.last_mut().unwrap() = alt;
            out.insert(chars.iter().collect());
        }
    }
    out
}

// ── Otzaria's sampled typo list (hebrew_query.rs :1686-1820) ──

/// Otzaria `typo_substitutions`: the letter confusions a typo may make.
pub fn typo_substitutions(c: char) -> &'static [char] {
    match c {
        'א' => &['ע', 'ה'],
        'ע' => &['א', 'ה'],
        'ה' => &['א', 'ע', 'ח'],
        'ח' => &['ה'],
        'ו' => &['ב'],
        'ב' => &['ו'],
        'כ' => &['ק'],
        'ק' => &['כ'],
        'ט' => &['ת'],
        'ת' => &['ט'],
        'ס' => &['ש'],
        'ש' => &['ס'],
        'צ' => &['ז'],
        'ז' => &['צ'],
        _ => &[],
    }
}

/// Otzaria `INSERTION_LETTERS`: the letters its sampled list inserts
/// (ordered by frequency).
const TYPO_INSERTION_LETTERS: [char; 13] =
    ['ו', 'י', 'א', 'ה', 'פ', 'ל', 'מ', 'נ', 'ב', 'כ', 'ש', 'ת', 'ר'];

/// Otzaria `typo_letter_count`: letters a typo may change, quotes and
/// marks not counted.
pub fn typo_letter_count(word: &str) -> usize {
    word.chars()
        .filter(|&c| !is_term_quote(c) && !crate::tokenizer::character_classifier::is_nikud(c) && !crate::tokenizer::character_classifier::is_taam(c))
        .count()
}

/// Otzaria `generate_common_typo_variations`: the word, its letter
/// confusions, then its adjacent transpositions.
fn common_typo_variations(chars: &[char], out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let mut push = |v: String| {
        if seen.insert(v.clone()) {
            out.push(v);
        }
    };
    push(chars.iter().collect());
    for (i, &c) in chars.iter().enumerate() {
        for &sub in typo_substitutions(c) {
            let mut v = chars.to_vec();
            v[i] = sub;
            push(v.iter().collect());
        }
    }
    for i in 0..chars.len().saturating_sub(1) {
        if chars[i] != chars[i + 1] {
            let mut v = chars.to_vec();
            v.swap(i, i + 1);
            push(v.iter().collect());
        }
    }
}

/// The letter confusions of `word` ([`typo_substitutions`]): each letter
/// that has confusions replaced by one of them, one letter at a time.
pub fn typo_confusions(word: &str) -> BTreeSet<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut out = BTreeSet::new();
    for (i, &c) in chars.iter().enumerate() {
        for &sub in typo_substitutions(c) {
            let mut v = chars.clone();
            v[i] = sub;
            out.insert(v.iter().collect());
        }
    }
    out
}

/// Otzaria `generate_typo_variations`, original first, capped at `max`:
/// nothing for ≤2 letters, the letter confusions for 3, and for ≥4 the
/// confusions and transpositions, then single deletions, then single
/// insertions of [`TYPO_INSERTION_LETTERS`] (word start and end first, then
/// the interior). Quotes are characters a deletion may drop (רמב"ם → רמבם).
/// Its characters are Otzaria's graphemes on a mark-free word.
pub fn otzaria_typo_variations(word: &str, max: usize) -> Vec<String> {
    if word.is_empty() {
        return vec![String::new()];
    }
    let letters = typo_letter_count(word);
    if letters < 3 {
        return vec![word.to_string()];
    }
    let chars: Vec<char> = word.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if letters < 4 {
        out.push(word.to_string());
        seen.insert(word.to_string());
        for (i, &c) in chars.iter().enumerate() {
            for &sub in typo_substitutions(c) {
                let mut v = chars.clone();
                v[i] = sub;
                let v: String = v.iter().collect();
                if seen.insert(v.clone()) {
                    out.push(v);
                }
            }
        }
        out.truncate(max.max(1));
        return out;
    }
    let mut common = Vec::new();
    common_typo_variations(&chars, &mut common, &mut HashSet::new());
    let mut add = |v: String, out: &mut Vec<String>| -> bool {
        if v.is_empty() || seen.contains(&v) {
            return true;
        }
        seen.insert(v.clone());
        out.push(v);
        out.len() < max
    };
    for v in common {
        if !add(v, &mut out) {
            return out;
        }
    }
    for i in 0..chars.len() {
        let mut v = chars.clone();
        v.remove(i);
        if !v.is_empty() && !add(v.iter().collect(), &mut out) {
            return out;
        }
    }
    let mut positions = vec![0, chars.len()];
    positions.extend(1..chars.len());
    for pos in positions {
        for letter in TYPO_INSERTION_LETTERS {
            let mut v = chars.clone();
            v.insert(pos, letter);
            if !add(v.iter().collect(), &mut out) {
                return out;
            }
        }
    }
    out
}

/// Applies a generator to every member of a set, unioning the results.
pub fn expand_set(
    set: &BTreeSet<String>,
    generator: impl Fn(&str) -> BTreeSet<String>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for word in set {
        out.extend(generator(word));
    }
    out
}
}

pub mod divine_name_placeholders {
//! Placeholder spellings of the divine names (issue #39): a query word written
//! in one spelling of a name also searches its other spellings. Started as a
//! port of Otzaria's smart lexical rule (`otzaria_search_engine` 5babbce,
//! `rust/src/smart_query.rs` `alternative`), made symmetric and extended from
//! a survey of seforim.db (user's decision). Two classes:
//!
//! - Tetragrammaton: U+05D9 U+05D4 U+05D5 U+05D4 (full), U+05D9 U+05E7 U+05D5
//!   U+05E7, U+05D9 U+05D3 U+05D5 U+05D3 and the double yod U+05D9 U+05D9.
//! - Elohim: U+05D0 U+05DC [U+05D5] X U+05D9 + suffix, X = U+05D4 (full) or
//!   U+05E7 (placeholder), suffix one of [`ELOHIM_SUFFIXES`]; the optional vav
//!   stays as typed.
//!
//! A whole word only, after up to two prefix letters (U+05D5 U+05D1 U+05DB
//! U+05DC U+05DE U+05E9 U+05D4); marks stay on their letters. Some prefix +
//! form pairs are other real words and are excluded both ways
//! ([`EXCLUDED`]). Same table as FtsLib's `DivineNames.cs`.
//!
//! Always on (user's decision): the query words get these as alternatives in
//! their slot, so walks, phrases, snippets and highlights follow with no
//! index change.

use crate::tokenizer::character_classifier::is_term_mark;

const PREFIXES: [char; 7] = ['\u{05D5}', '\u{05D1}', '\u{05DB}', '\u{05DC}', '\u{05DE}', '\u{05E9}', '\u{05D4}'];
const YOD: char = '\u{05D9}';
const HE: char = '\u{05D4}';
const VAV: char = '\u{05D5}';
const QOF: char = '\u{05E7}';
const DALET: char = '\u{05D3}';

/// The tetragrammaton's spellings, in output order.
const TETRAGRAMMATON: [&[char]; 4] = [&[YOD, HE, VAV, HE], &[YOD, QOF, VAV, QOF], &[YOD, DALET, VAV, DALET], &[YOD, YOD]];

/// The Elohim suffixes after U+05D9 (none, final mem, final kaf, nun-vav,
/// kaf-final mem, he-final mem, vav, he, he-final nun, kaf-final nun).
pub const ELOHIM_SUFFIXES: [&str; 10] = [
    "",
    "\u{05DD}",
    "\u{05DA}",
    "\u{05E0}\u{05D5}",
    "\u{05DB}\u{05DD}",
    "\u{05D4}\u{05DD}",
    "\u{05D5}",
    "\u{05D4}",
    "\u{05D4}\u{05DF}",
    "\u{05DB}\u{05DF}",
];

/// (prefix letter right before the name, spelling): another real word, from
/// the survey: shin + the dalet placeholder; he / kaf + the double yod.
const EXCLUDED: [(char, &[char]); 3] = [('\u{05E9}', &[YOD, DALET, VAV, DALET]), (HE, &[YOD, YOD]), ('\u{05DB}', &[YOD, YOD])];

fn excluded(prefix: &[(char, &str)], core: &[char]) -> bool {
    prefix.last().is_some_and(|&(p, _)| EXCLUDED.iter().any(|&(q, form)| q == p && form == core))
}

/// The other spellings of `word` when it is a divine name in one spelling of
/// its class (with up to two prefixes), the word itself left out; empty
/// otherwise.
pub fn divine_name_alternatives(word: &str) -> Vec<String> {
    // letter clusters: a letter and the marks after it
    let mut clusters: Vec<(char, &str)> = Vec::new();
    let mut iter = word.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if is_term_mark(c) {
            return Vec::new(); // a mark with no letter before it
        }
        let start = i + c.len_utf8();
        let mut end = start;
        while let Some(&(j, m)) = iter.peek() {
            if !is_term_mark(m) {
                break;
            }
            end = j + m.len_utf8();
            iter.next();
        }
        clusters.push((c, &word[start..end]));
    }
    for p in 0..=2.min(clusters.len()) {
        if p > 0 && !PREFIXES.contains(&clusters[p - 1].0) {
            break;
        }
        let (prefix, core) = clusters.split_at(p);
        let letters: Vec<char> = core.iter().map(|c| c.0).collect();
        let found = tetragrammaton(prefix, core, &letters).or_else(|| elohim(prefix, core, &letters));
        if let Some(found) = found {
            return found;
        }
    }
    Vec::new()
}

fn render(prefix: &[(char, &str)], core: impl Iterator<Item = (char, String)>) -> String {
    let mut s: String = prefix.iter().map(|&(c, m)| format!("{c}{m}")).collect();
    for (c, m) in core {
        s.push(c);
        s.push_str(&m);
    }
    s
}

fn tetragrammaton(prefix: &[(char, &str)], core: &[(char, &str)], letters: &[char]) -> Option<Vec<String>> {
    if !TETRAGRAMMATON.contains(&letters) || excluded(prefix, letters) {
        return None;
    }
    let last = core.len() - 1;
    Some(
        TETRAGRAMMATON
            .iter()
            .filter(|&&form| form != letters && !excluded(prefix, form))
            .map(|&form| {
                let n = form.len() - 1;
                render(
                    prefix,
                    form.iter().enumerate().map(|(i, &c)| {
                        // marks by place; between lengths the first and last
                        // letters keep theirs
                        let m = if form.len() == core.len() {
                            core[i].1
                        } else if i == 0 {
                            core[0].1
                        } else if i == n {
                            core[last].1
                        } else {
                            ""
                        };
                        (c, m.to_string())
                    }),
                )
            })
            .collect(),
    )
}

fn elohim(prefix: &[(char, &str)], core: &[(char, &str)], letters: &[char]) -> Option<Vec<String>> {
    if letters.len() < 4 || letters[0] != '\u{05D0}' || letters[1] != '\u{05DC}' {
        return None;
    }
    let x = if letters[2] == VAV { 3 } else { 2 };
    if letters.len() < x + 2 || letters[x + 1] != YOD || !(letters[x] == HE || letters[x] == QOF) {
        return None;
    }
    let suffix: String = letters[x + 2..].iter().collect();
    if !ELOHIM_SUFFIXES.contains(&suffix.as_str()) {
        return None;
    }
    let other = if letters[x] == HE { QOF } else { HE };
    Some(vec![render(
        prefix,
        core.iter().enumerate().map(|(i, &(c, m))| (if i == x { other } else { c }, m.to_string())),
    )])
}
}

pub mod options_automaton {
//! The Otzaria walk: one configurable automaton covering every search option,
//! driving a single focused pass over tantivy's term dictionary.
//!
//! Structure: [optional prefix phase] → core word variants → [optional suffix
//! phase], where each phase is either a closed trie (grammatical
//! prefixes/suffixes, incl. Aramaic) or a counted any-letter run (advanced /
//! part-of-word). Core variants come from the enabled generators (ktiv
//! מלא/חסר, Aramaic endings); the typo option adds edit states to the core
//! phase (a lone word, or `TypoMode::FullEdit1`) or, by default, its
//! single-letter edits as core forms (their affixes derived from each edited
//! root; `TypoMode::SampledList` adds a sampled list first). The walk visits
//! only branches a candidate shape allows; the index itself verifies existence.
//!
//! Options (per the Otzaria spec):
//! - חלק ממילה: word inside a larger word, ≤3 any-letters per side (≤2 when
//!   the word has ≥4 letters). ספר ↔ מספרים.
//! - כתיב מלא/חסר: Otzaria's י/ו rules (`word_variants::ktiv_male_haser_variants_limited`):
//!   מצות ↔ מצוות but not מצת, אותו ↛ אות, שבת ↛ שבות (≤32 variants, or the
//!   request's `ktiv_max_variants`).
//! - קידומות דקדוקיות: Otzaria's three optional slots (`prefix_group`):
//!   one of ו מ דא כש כ ב ש ל ה ד, then one of כש כ ב ש ל ה ד, then ה
//!   (והתורה, ושבכשה…); with Aramaic the first slot also takes א
//!   (ודמלכתא). A root under 3 letters takes none (ית ↛ בית) unless an
//!   abbreviation (ר' → ור'). Composes with the advanced prefix window
//!   (Otzaria's lead is the union of both).
//! - סיומות דקדוקיות: Otzaria's table (`GRAM_SUFFIXES`), past-tense endings
//!   for 3–4 letter roots; a final letter takes its base form (מלך → מלכים) and
//!   a final ה turns to ת/ות (תורה → תורתו); a root under 3 letters takes
//!   none (אב ↛ אבות) unless an abbreviation (ר' → ר'ים).
//! - סיומות ארמיות: ending equivalence ה↔א, ם↔ן on the root.
//! - Always (unless `exact_quotes`): an index term also matches by its
//!   quote-free form, רמבם ↔ רמב"ם (Otzaria's quote-free twin, at query time).
//! - קידומות/סיומות מתקדם: ANY letters — before the word ≤5 letters for a word of up
//!   to 3 letters, else ≤3; after it ≤7 / ≤5 (or the caller's `prefix_max_letters` /
//!   `suffix_max_letters`); both together ≡ חלק ממילה.
//! - התעלם מגרשיים: the canonical '"' is transparent anywhere.
//! - שגיאות כתיב (Otzaria's typo option, `generate_typo_variations` /
//!   its Levenshtein-1 scan): a typed word of ≥4 letters (quotes and marks
//!   not counted) takes edit distance 1 — one substitution, deletion,
//!   insertion or adjacent transposition — as edit states of this walk;
//!   a 3-letter word only Otzaria's letter-confusion substitutions
//!   (`typo_substitutions`); ≤2 letters nothing.

use std::collections::BTreeSet;
use std::sync::Arc;
use crate::tokenizer::character_classifier::is_term_quote;

use tantivy::query::{
    EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight,
};
use tantivy::schema::Field;
use tantivy_fst::Automaton;

use crate::search::term_expansion::ignore_quotes::QuoteFree;
use crate::search::term_expansion::term_set_automaton::SetAutomaton;
use crate::search::term_expansion::word_variants;

/// A word with ≤ this many letters counts as "short" (part of word: 3 letters
/// on each side instead of 2).
pub const SHORT_WORD_MAX_LETTERS: usize = 3;

/// Which rule set the ktiv male / haser option uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KtivRules {
    /// The vav / yod rules (Otzaria's, `word_variants::ktiv_male_haser_variants_limited`).
    #[default]
    VavYod,
    /// FtsLib's `KetivExpander` rules (`spelling_variants::ftslib_ketiv_variants`,
    /// cap 40): the word and its variants as core forms.
    FtsLib,
}

/// How the typo option (שגיאות כתיב) expands a word.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TypoMode {
    /// Default: edit distance 1. A word of 4+ letters that is the query's
    /// only word with typo as its only expansion option takes the edit
    /// states of the walk; otherwise every single-letter edit of the typed
    /// form is a core form of its own (see [`typo_edit_roots`]: its affixes
    /// derived from the edited root), composed with the other options (the
    /// FM sidecar finds their terms by substring). 3 letters: the letter
    /// confusions ([`word_variants::typo_substitutions`]) as core forms; ≤2
    /// letters nothing. A cap that overflows keeps the forms without a typo
    /// first.
    #[default]
    EditRoots,
    /// Otzaria 7.0.1's typo search: as [`TypoMode::EditRoots`], plus its
    /// sampled list before the edits (`generate_typo_variations`:
    /// confusions, transpositions, deletions, insertions of 13 letters; at
    /// most [`WalkOptions::typo_list_max`], default 128), whose forms also
    /// fan through ktiv; the edits ending in a changed or added last letter
    /// take the plain affix rules (Otzaria's wildcard letter: no
    /// final-letter base form, no final-he stems); a cap that overflows
    /// keeps the forms without a typo, then the list, then the edits.
    SampledList,
    /// Edit distance 1 for every word of ≥4 letters in every combination
    /// (confusions only for 3 letters, nothing for ≤2).
    FullEdit1,
}

/// Search options, mirroring Otzaria's checkboxes. All off = exact word.
#[derive(Debug, Clone, Copy, Default)]
pub struct WalkOptions {
    /// קידומות דקדוקיות
    pub grammar_prefixes: bool,
    /// סיומות דקדוקיות
    pub grammar_suffixes: bool,
    /// קידומות ארמיות (implies grammar prefixes, with ד/דא/א forms)
    pub aramaic_prefixes: bool,
    /// סיומות ארמיות (ending equivalence ה↔א, ם↔ן; adds rare יא/תא suffixes)
    pub aramaic_suffixes: bool,
    /// כתיב מלא/חסר
    pub ktiv_male_haser: bool,
    /// Which rules [`Self::ktiv_male_haser`] uses.
    pub ktiv_rules: KtivRules,
    /// חלק ממילה
    pub part_of_word: bool,
    /// קידומות (מתקדם) — up to N Hebrew letters (and quotes) before the word
    /// (see `prefix_max_letters`)
    pub advanced_prefixes: bool,
    /// סיומות (מתקדם) — up to N Hebrew letters (and quotes) after the word
    /// (see `suffix_max_letters`)
    pub advanced_suffixes: bool,
    /// התעלם מגרשיים
    pub ignore_quotes: bool,
    /// Off (default, Otzaria): an index term also matches by its quote-free
    /// form, so `רמבם` finds `רמב"ם` (Otzaria's quote-free twin token, done at
    /// query time by [`crate::search::term_expansion::ignore_quotes::QuoteFree`]). On: index terms must
    /// match as written.
    pub exact_quotes: bool,
    /// שגיאות כתיב (Otzaria's typo option), expanded per [`TypoMode`].
    pub spelling_errors: bool,
    /// Which typo behaviour [`Self::spelling_errors`] uses.
    pub typo_mode: TypoMode,
    /// The word is one of several in the query (no edit states for its
    /// typos unless [`TypoMode::FullEdit1`]). Set by the engine.
    pub phrase_word: bool,
    /// Otzaria's `match_nikud` (its nikud option): every nikud mark typed in the word
    /// (vowels, dagesh, rafe, shin / sin dots, qamatz qatan) is required on
    /// its letter; marks not typed are free. Off (default): typed nikud is
    /// dropped and every mark is free. Matters on an index that keeps marks.
    pub match_nikud: bool,
    /// Otzaria's `match_taamim` (its te'amim option): the same for te'amim (cantillation,
    /// meteg, upper / lower dots), independently of nikud.
    pub match_teamim: bool,
    /// Set by the engine: the index keeps marks in its terms (its
    /// `keep_marks` layout). The walk then reads every mark as zero width
    /// ([`crate::search::term_expansion::ignore_nikud::MarkFree`]) unless the word requires typed marks.
    pub marked_terms: bool,

    // ── Limits, set by the caller. None = the defaults below. ──
    /// קידומות (מתקדם): max letters before the word. Default 5 for a word of
    /// up to [`SHORT_WORD_MAX_LETTERS`] letters, else 3.
    pub prefix_max_letters: Option<u32>,
    /// סיומות (מתקדם): max letters after the word. Default 7 for a word of
    /// up to [`SHORT_WORD_MAX_LETTERS`] letters, else 5.
    pub suffix_max_letters: Option<u32>,
    /// חלק ממילה: max letters on each side. Default 3, or 2 for a word of
    /// ≥4 letters.
    pub part_of_word_max_letters: Option<u32>,
    /// קידומות דקדוקיות: optional cap on the letters of a stacked prefix.
    /// None (default) = Otzaria's full three-slot set (up to 5 letters).
    pub grammar_prefix_max_letters: Option<u32>,
    /// כתיב מלא/חסר (vav / yod rules): the most variants of one form.
    /// None = [`word_variants::KTIV_VARIANTS_CAP`] (32).
    pub ktiv_max_variants: Option<u32>,
    /// [`TypoMode::SampledList`]: the sampled list's length. None = 128.
    pub typo_list_max: Option<u32>,
    /// Part of word (or advanced prefixes and suffixes together) without
    /// `part_of_word_max_letters`: the window per core form, from the form's
    /// own letters (3 a side for a form of up to [`SHORT_WORD_MAX_LETTERS`]
    /// letters, else 2; mixed sets keep each form to its own window). Off
    /// (default): one window for every form, from the typed word's letters.
    /// Either way the capped walk keeps the best-ranked forms, so the window
    /// is a bound on the letters, not the result's size.
    pub window_per_form: bool,
}

/// First slot of the grammatical prefix (Otzaria `GRAM_PREFIX_ALTS_A`).
const GRAM_PREFIX_A: [&str; 10] = ["ו", "מ", "דא", "כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// First slot under Aramaic prefixes (Otzaria `ARAMAIC_PREFIX_ALTS_A`).
const ARAMAIC_PREFIX_A: [&str; 11] = ["ו", "מ", "דא", "א", "כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// Second slot (Otzaria `GRAM_PREFIX_ALTS_B`).
const GRAM_PREFIX_B: [&str; 7] = ["כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// Last slot, the definite article (Otzaria `HE_ALTS`).
const HE_PREFIX: [&str; 1] = ["ה"];

/// סיומות דקדוקיות: Otzaria's `GRAM_SUFFIX_ALTS` (hebrew_query.rs), possessive,
/// plural and the rare יות/יא/תא endings. Not FtsLib's `%` table
/// ([`forms::SUFFIXES`](crate::search::_grammar::forms::SUFFIXES)), which stays FtsLib's.
const GRAM_SUFFIXES: [&str; 32] = [
    "ותי", "ותיך", "ותיו", "ותיה", "ותינו", "ותיכם", "ותיכן", "ותיהם", "ותיהן", "יות", "יי",
    "יך", "יו", "יה", "יא", "תא", "ינו", "יכם", "יכן", "יהם", "יהן", "י", "ך", "ו", "ה", "נו",
    "כם", "כן", "ם", "ן", "ים", "ות",
];
/// Past-tense person endings (Otzaria `VERB_SUFFIX_ALTS`), only for a
/// verb-sized root: see [`takes_verb_suffixes`].
const VERB_SUFFIXES: [&str; 4] = ["תי", "ת", "תם", "תן"];
/// A root ending in ה drops it before a suffix: ת or ות (Otzaria `HE_STEM_ALTS`).
const HE_STEMS: [&str; 2] = ["ות", "ת"];
/// Grammatical prefixes and suffixes need a root of this many letters
/// (Otzaria `MIN_GRAM_PREFIX_ROOT_LETTERS` / `MIN_GRAM_SUFFIX_ROOT_LETTERS`);
/// abbreviations (a quote inside: ר', רמב"ם) are exempt.
const MIN_GRAM_ROOT_LETTERS: usize = 3;

// Tags of a core form (its trie node's flags): what may follow it.
/// The form may end the term.
const CORE_BARE: u8 = SetAutomaton::MATCH;
/// Grammatical suffixes may follow.
const CORE_GRAM: u8 = 2;
/// The past-tense endings may follow too.
const CORE_VERB: u8 = 4;
/// The advanced any-letter suffix window may follow.
const CORE_WINDOW: u8 = 8;
/// The form takes grammatical prefixes (root long enough, or an abbreviation).
const CORE_PREFIXABLE: u8 = 16;
/// Part of a word with per-form windows ([`HebrewWalkAutomaton::narrow_window`]): the form's
/// root takes the wide window (Otzaria `partial_word_window`: 3 letters for a root of at
/// most 3 letters); untagged forms take the narrow one.
const CORE_WIDE: u8 = 32;

/// The closed prefix set: Otzaria's `prefix_group`, three optional slots
/// `(A)?(B)?(ה)?` with A = [`GRAM_PREFIX_A`] (or [`ARAMAIC_PREFIX_A`]),
/// B = [`GRAM_PREFIX_B`]. The bare (empty) prefix is the walk's direct path
/// to the core. `max_letters`: the caller's optional cap.
fn closed_prefixes(aramaic: bool, max_letters: Option<usize>) -> BTreeSet<String> {
    let first: &[&str] = if aramaic { &ARAMAIC_PREFIX_A } else { &GRAM_PREFIX_A };
    let slot = |alts: &'static [&'static str]| std::iter::once("").chain(alts.iter().copied());
    let mut out = BTreeSet::new();
    for a in std::iter::once("").chain(first.iter().copied()) {
        for b in slot(&GRAM_PREFIX_B) {
            for h in slot(&HE_PREFIX) {
                let p = format!("{a}{b}{h}");
                if !p.is_empty() && max_letters.is_none_or(|m| p.chars().count() <= m) {
                    out.insert(p);
                }
            }
        }
    }
    out
}

/// Otzaria's typo tolerance by the typed word's length
/// (`MIN_TYPO_SUBSTITUTION_LETTERS` / `MIN_TYPO_EDIT_LETTERS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Typo {
    Off,
    /// 3 letters: one [`typo_substitutions`] substitution.
    Confusions,
    /// ≥4 letters: edit distance 1 (substitution, deletion, insertion,
    /// adjacent transposition; Otzaria's `FuzzyTermQuery(.., 1, true)`).
    Full,
}

/// Letters of a form, marks not counted (Otzaria `base_len`).
fn form_letters(form: &str) -> usize {
    form.chars()
        .filter(|&c| !crate::tokenizer::character_classifier::is_nikud(c) && !crate::tokenizer::character_classifier::is_taam(c))
        .count()
}

/// Byte index and char of the form's last letter, marks skipped.
fn last_letter(form: &str) -> Option<(usize, char)> {
    form.char_indices()
        .rev()
        .find(|&(_, c)| !crate::tokenizer::character_classifier::is_nikud(c) && !crate::tokenizer::character_classifier::is_taam(c))
}

/// The base form of a final letter (מלך → מלכ־ before a suffix).
fn base_form_of_final(c: char) -> Option<char> {
    match c {
        'ך' => Some('כ'),
        'ם' => Some('מ'),
        'ן' => Some('נ'),
        'ף' => Some('פ'),
        'ץ' => Some('צ'),
        _ => None,
    }
}

/// Otzaria `takes_verb_suffixes`: a 3–4 letter root, not an abbreviation,
/// not ending in ה or ת (whose past forms change shape).
fn takes_verb_suffixes(form: &str, letters: usize) -> bool {
    (3..=4).contains(&letters)
        && !form.contains(is_term_quote)
        && last_letter(form).is_some_and(|(_, c)| c != 'ה' && c != 'ת')
}

/// The tagged core forms of one root form: a port of Otzaria's
/// `affix_arms` root-length rule and `suffix_sides` (hebrew_query.rs).
/// Before a suffix a final letter takes its base form (מלך → מלכים, never
/// מלךים) and a final ה gives way to ת/ות (תורה → תורתו/תורות, never
/// תורהו); a root of fewer than 3 letters takes no grammatical affix
/// (אב ↛ אבות, מה ↛ מות, ית ↛ בית) unless it is an abbreviation (ר' → ר'ים).
fn tagged_forms(form: &str, options: &WalkOptions, window: bool, out: &mut Vec<(String, u8)>) {
    let letters = form_letters(form);
    let Some((at, last)) = last_letter(form) else {
        return;
    };
    let long_enough = form.contains(is_term_quote) || letters >= MIN_GRAM_ROOT_LETTERS;
    let prefixable = if long_enough { CORE_PREFIXABLE } else { 0 };
    let gram = options.grammar_suffixes && long_enough;
    let gram_tags = if gram {
        CORE_GRAM
            | if takes_verb_suffixes(form, letters) {
                CORE_VERB
            } else {
                0
            }
    } else {
        0
    };
    let window_tag = if window { CORE_WINDOW } else { 0 };
    if !window && !gram {
        out.push((form.to_string(), CORE_BARE | prefixable));
        return;
    }
    let head = &form[..at];
    let tail = &form[at + last.len_utf8()..];
    if let Some(base) = base_form_of_final(last) {
        out.push((form.to_string(), CORE_BARE | prefixable));
        out.push((format!("{head}{base}{tail}"), window_tag | gram_tags | prefixable));
        return;
    }
    if last == 'ה' && gram {
        out.push((form.to_string(), CORE_BARE | window_tag | prefixable));
        for stem in HE_STEMS {
            out.push((format!("{head}{stem}"), CORE_BARE | gram_tags | prefixable));
        }
        return;
    }
    out.push((form.to_string(), CORE_BARE | window_tag | gram_tags | prefixable));
}

/// Builds the core word-variant set from the enabled generators, in
/// Otzaria's order (`build_word_regex` → `word_to_pattern`): typo variants,
/// each with its Aramaic final-letter swap, each fanned into its כתיב
/// מלא/חסר variants.
fn core_variants(word: &str, options: &WalkOptions, edits: bool) -> BTreeSet<String> {
    // Strip from the query word whatever the walk will treat as transparent:
    // the self-loops then do the matching against the index.
    let word: String = word
        .chars()
        .filter(|&c| !(options.ignore_quotes && crate::tokenizer::character_classifier::is_term_quote(c)))
        .collect();
    // Vocalized matching (typed marks required): the variants come from the
    // letters; the typed form itself keeps its marks (Otzaria's
    // `vocalized_token_pattern`), every other variant changes letters and
    // matches with free marks (its `vocalized_free_pattern`).
    let stripped = crate::tokenizer::character_classifier::strip_term_marks(&word);
    if stripped.len() != word.len() {
        let stripped = stripped.into_owned();
        let mut set = core_variants(&stripped, options, false);
        set.remove(&stripped);
        set.insert(word);
        // 7.0.1 edits of the mark-free base, matched with free marks; no
        // Aramaic swap (`word_to_pattern_vocalized` has none)
        if edits && typo_plan(&stripped, options).edits() {
            set.extend(typo_edit_roots(&stripped, false));
            if !typo_plan(&stripped, options).wild_tagged() {
                set.extend(typo_edit_wild_roots(&stripped));
            }
        }
        return set;
    }
    let mut set = BTreeSet::new();
    // Otzaria's order: the typo roots first, each through the other options.
    let plan = typo_plan(&word, options);
    match plan {
        TypoPlan::List(cap) | TypoPlan::ListAndEdits(cap) => {
            set.extend(word_variants::otzaria_typo_variations(&word, cap))
        }
        TypoPlan::Confusions => {
            set.insert(word.clone());
            set.extend(word_variants::typo_confusions(&word));
        }
        _ => {
            set.insert(word.clone());
        }
    }
    if options.aramaic_suffixes {
        set = word_variants::expand_set(&set, word_variants::aramaic_ending_variants);
    }
    if options.ktiv_male_haser && options.ktiv_rules == KtivRules::FtsLib {
        // FtsLib's ExpandGroup: the word, then KetivExpander.Expand(word).
        set = word_variants::expand_set(&set, |w| {
            let mut forms: BTreeSet<String> = crate::search::term_expansion::spelling_variants::ftslib_ketiv_variants(
                w,
                crate::search::term_expansion::spelling_variants::FTSLIB_KTIV_MAX_VARIANTS,
            )
            .into_iter()
            .collect();
            forms.insert(w.to_string());
            forms
        });
    } else if options.ktiv_male_haser {
        // one limit for every option set (a host wanting a tighter one
        // through the grammatical arms, as Otzaria's `spelling_limit`, sends it)
        let limit = crate::search::options::ktiv_limit(options.ktiv_max_variants);
        set = word_variants::expand_set(&set, |w| {
            word_variants::ktiv_male_haser_variants_limited(w, limit)
                .into_iter()
                .collect()
        });
    }
    // 7.0.1 `typo_edit_branches`: the edits after the other forms, each its
    // own root without spelling (so no ktiv variant), its affixes derived
    // from the edited root itself; by default the edits of the last letter
    // too (the sampled list mode tags them apart: [`tagged_wild_form`])
    if edits && plan.edits() {
        set.extend(typo_edit_roots(&word, options.aramaic_suffixes));
        if !plan.wild_tagged() {
            let wild = typo_edit_wild_roots(&word);
            set.extend(if options.aramaic_suffixes {
                word_variants::expand_set(&wild, word_variants::aramaic_ending_variants)
            } else {
                wild
            });
        }
    }
    set
}

/// The core forms of `word` without the ktiv option: the forms a ktiv
/// variant is counted from ([`ktiv_changes`]).
fn ktiv_bases(word: &str, options: &WalkOptions, edits: bool) -> BTreeSet<String> {
    core_variants(word, &WalkOptions { ktiv_male_haser: false, ..*options }, edits)
}

/// How many ktiv changes (a letter added or dropped; ktiv adds or drops
/// vav / yod / quotes) turn the nearest of `bases` into `form`: the
/// insert / delete distance |a| + |b| - 2 LCS, 0 for a base form itself.
fn ktiv_changes(bases: &BTreeSet<String>, form: &str) -> usize {
    if bases.contains(form) {
        return 0;
    }
    let f: Vec<char> = form.chars().collect();
    bases
        .iter()
        .map(|b| {
            let b: Vec<char> = b.chars().collect();
            let mut row = vec![0usize; f.len() + 1];
            for &cb in &b {
                let mut diag = 0;
                for j in 0..f.len() {
                    let up = row[j + 1];
                    row[j + 1] = if cb == f[j] { diag + 1 } else { up.max(row[j]) };
                    diag = up;
                }
            }
            b.len() + f.len() - 2 * row[f.len()]
        })
        .min()
        .unwrap_or(0)
}

/// The most ktiv changes any core form of `word` carries (0 without ktiv).
fn ktiv_max_changes(word: &str, options: &WalkOptions) -> usize {
    if !options.ktiv_male_haser {
        return 0;
    }
    let bases = ktiv_bases(word, options, true);
    core_variants(word, options, true).iter().map(|f| ktiv_changes(&bases, f)).max().unwrap_or(0)
}

/// Otzaria `typo_letters`: the letters a 7.0.1 typo edit substitutes or
/// inserts (`typo_substitute` / `TYPO_ANY_LETTER`).
fn typo_letters() -> impl Iterator<Item = char> {
    ('\u{05D0}'..='\u{05EA}').chain('\u{05F0}'..='\u{05F2}')
}

/// Otzaria 7.0.1 `generate_typo_edits` of `word` (4+ letters): each letter
/// substituted by any other Hebrew letter (any letter for a non-letter),
/// a Hebrew letter inserted at every position, each adjacent pair of
/// different characters swapped, each character deleted. With `aramaic`,
/// each edited root also takes its Aramaic ending swap (`word_to_pattern`
/// applies `aramaic_root_variants` to the root it gets).
fn typo_edit_roots(word: &str, aramaic: bool) -> BTreeSet<String> {
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    let mut out = BTreeSet::new();
    let edit = |at: usize, len: usize, with: &[char]| -> String {
        chars[..at]
            .iter()
            .chain(with)
            .chain(&chars[at + len..])
            .collect()
    };
    // the last character substituted and a letter inserted at the end are
    // wildcard-ended roots: [`typo_edit_wild_roots`]
    for i in 0..n.saturating_sub(1) {
        for l in typo_letters().filter(|&l| l != chars[i]) {
            out.insert(edit(i, 1, &[l]));
        }
    }
    for i in 0..n {
        for l in typo_letters() {
            out.insert(edit(i, 0, &[l]));
        }
    }
    for i in 0..n.saturating_sub(1) {
        if chars[i] != chars[i + 1] {
            out.insert(edit(i, 2, &[chars[i + 1], chars[i]]));
        }
    }
    for i in 0..n {
        let deleted = edit(i, 1, &[]);
        if !deleted.is_empty() {
            out.insert(deleted);
        }
    }
    if aramaic {
        out = word_variants::expand_set(&out, word_variants::aramaic_ending_variants);
    }
    out
}

/// The 7.0.1 edits whose last character is Otzaria's typo wildcard (the
/// last character substituted, `TYPO_OTHER_LETTER`, or a letter inserted at
/// the end, `TYPO_ANY_LETTER`), spelled out letter by letter. Otzaria's affix
/// rules read the root's last character, and a wildcard is no letter: no
/// final-letter base form, no final-he stems, verb suffixes allowed, no
/// Aramaic ending swap. [`tagged_wild_form`] tags them so.
fn typo_edit_wild_roots(word: &str) -> BTreeSet<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut out = BTreeSet::new();
    if let Some((&last, head)) = chars.split_last() {
        for l in typo_letters().filter(|&l| l != last) {
            out.insert(head.iter().chain([&l]).collect());
        }
    }
    for l in typo_letters() {
        out.insert(chars.iter().chain([&l]).collect());
    }
    out
}

/// The word the 7.0.1 edits start from ([`core_variants`]' preparation:
/// quotes stripped under ignore-quotes, the mark-free base), when its
/// typo plan takes them with the wildcard-ended edits tagged apart
/// ([`TypoMode::SampledList`]).
fn typo_edit_word(word: &str, options: &WalkOptions) -> Option<String> {
    let word: String = word
        .chars()
        .filter(|&c| !(options.ignore_quotes && crate::tokenizer::character_classifier::is_term_quote(c)))
        .collect();
    let base = crate::tokenizer::character_classifier::strip_term_marks(&word).into_owned();
    typo_plan(&base, options).wild_tagged().then_some(base)
}

/// [`tagged_forms`] for a root ending in Otzaria's typo wildcard: the
/// last character is no letter, so the root takes the plain arm (Otzaria
/// `suffix_sides` without a final-letter or final-he rule; verb suffixes
/// for a 3-4 letter root without quotes, as `takes_verb_suffixes` passes a
/// wildcard).
fn tagged_wild_form(form: &str, options: &WalkOptions, window: bool, out: &mut Vec<(String, u8)>) {
    let letters = form_letters(form);
    let quoted = form.contains(is_term_quote);
    let long_enough = quoted || letters >= MIN_GRAM_ROOT_LETTERS;
    let prefixable = if long_enough { CORE_PREFIXABLE } else { 0 };
    let gram = options.grammar_suffixes && long_enough;
    let gram_tags = if gram {
        CORE_GRAM
            | if (3..=4).contains(&letters) && !quoted {
                CORE_VERB
            } else {
                0
            }
    } else {
        0
    };
    let window_tag = if window { CORE_WINDOW } else { 0 };
    out.push((
        form.to_string(),
        CORE_BARE | window_tag | gram_tags | prefixable,
    ));
}

/// How the typo option expands this word.
enum TypoPlan {
    Off,
    /// Edit states in the walk's core phase.
    Automaton(Typo),
    /// The letter confusions as core forms (a 3-letter word).
    Confusions,
    /// Every single-letter edit as a core form ([`typo_edit_roots`] and
    /// [`typo_edit_wild_roots`], plain affix rules).
    Edits,
    /// Otzaria's sampled list (cap) as core forms of the walk's trie.
    List(usize),
    /// The sampled list plus the 7.0.1 edit roots ([`typo_edit_roots`]),
    /// all core forms (a 4+-letter word in a phrase or with other options),
    /// the wildcard-ended edits tagged apart ([`tagged_wild_form`]).
    ListAndEdits(usize),
}

impl TypoPlan {
    /// The single-letter edits are core forms.
    fn edits(&self) -> bool {
        matches!(self, TypoPlan::Edits | TypoPlan::ListAndEdits(_))
    }

    /// The edits ending in a changed or added last letter take the plain
    /// affix rules ([`tagged_wild_form`]), not the edited root's own.
    fn wild_tagged(&self) -> bool {
        matches!(self, TypoPlan::ListAndEdits(_))
    }
}

/// Otzaria `WordFlags::expands_beyond_typo`.
fn expands_beyond_typo(o: &WalkOptions) -> bool {
    o.advanced_prefixes
        || o.advanced_suffixes
        || o.grammar_prefixes
        || o.grammar_suffixes
        || o.ktiv_male_haser
        || o.part_of_word
        || o.aramaic_prefixes
        || o.aramaic_suffixes
}

fn typo_plan(word: &str, options: &WalkOptions) -> TypoPlan {
    if !options.spelling_errors {
        return TypoPlan::Off;
    }
    let letters = word_variants::typo_letter_count(word);
    match options.typo_mode {
        TypoMode::FullEdit1 => match letters {
            0..=2 => TypoPlan::Off,
            3 => TypoPlan::Automaton(Typo::Confusions),
            _ => TypoPlan::Automaton(Typo::Full),
        },
        TypoMode::EditRoots => match letters {
            0..=2 => TypoPlan::Off,
            3 => TypoPlan::Confusions,
            _ if !options.phrase_word && !expands_beyond_typo(options) => TypoPlan::Automaton(Typo::Full),
            _ => TypoPlan::Edits,
        },
        TypoMode::SampledList => {
            if letters < 3 {
                TypoPlan::Off
            } else if letters >= 4 && !options.phrase_word && !expands_beyond_typo(options) {
                TypoPlan::Automaton(Typo::Full)
            } else {
                // `typo_variations` (Otzaria's SINGLE_WORD_BUDGET 128; its
                // PHRASE_BUDGET 64 is the host's value), then (7.0.1
                // `typo_edit_branches`) the full edits from 4 letters.
                let cap = options.typo_list_max.map_or(128, |m| m as usize);
                if letters >= 4 {
                    TypoPlan::ListAndEdits(cap)
                } else {
                    TypoPlan::List(cap)
                }
            }
        }
    }
}

// ── Composite automaton ──────────────────────────────────────────────────

/// NFA configuration, packed: tag(3) | pending-kind(3) | value(32).
/// Tags: 0 = closed-prefix trie node, 1 = any-prefix letter count,
/// 2 = core trie node, 3 = closed-suffix trie node, 4 = any-suffix count.
/// Pending kinds: 0 = none; 1 = saw a Hebrew letter lead byte (0xD7) in an
/// any-letter phase; 2 = saw a possible mark lead 0xD6 (skipping a
/// nikud/ta'am); 3 = saw a possible 0xD7-encoded nikud (shin/sin dots,
/// qamatz qatan).
pub type Config = u64;

const TAG_PRE: u64 = 0;
const TAG_PRE_ANY: u64 = 1;
const TAG_CORE: u64 = 2;
const TAG_POST: u64 = 3;
const TAG_POST_ANY: u64 = 4;
/// Closed-suffix trie node of the grammatical + past-tense suffix set.
const TAG_POST_VERB: u64 = 5;

/// A core config reached through a grammatical prefix (bit 38): its form
/// must be tagged [`CORE_PREFIXABLE`] to end or take a suffix.
const PREFIXED: u64 = 1 << 38;
/// Per-form windows: the letters the any-letter window before the root read (bits 57..59),
/// carried by the core configs so the form's own window is checked where it ends.
const PRE_COUNT_SHIFT: u32 = 57;
const PRE_COUNT: u64 = 0b11 << PRE_COUNT_SHIFT;
/// Per-form windows: an any-letter suffix window of a narrow form (bit 59).
const NARROW_POST: u64 = 1 << 59;

const PEND_NONE: u64 = 0;
const PEND_LETTER: u64 = 1;
/// Vocalized matching: read the lead byte (data bits) of a possible free
/// mark; its tail decides.
const PEND_MARK: u64 = 2;
/// Typo edit in the core: read the lead byte (kept in the data bits) of a
/// two-byte character.
const PEND_EDIT_LEAD: u64 = 4;
/// Typo transposition: the swapped-out character (data bits, as a
/// [`char_key`]) must come next, then the walk resumes at the value node.
const PEND_OWE: u64 = 5;
/// The same, its lead byte already read: the tail byte (data bits) is owed.
const PEND_OWE_TAIL: u64 = 6;

/// A core config that has used its one typo edit (bit 39).
const EDITED: u64 = 1 << 39;
/// Data bits of the typo pending kinds (bits 40..56).
const DATA_SHIFT: u32 = 40;
/// Vocalized matching with a typo edit (bit 56): a core config that passed
/// one of the typed form's required marks without reading it. Such a path
/// matches only once edited (Otzaria matches its typo variants with free
/// marks); unedited it is the typed form, whose marks are required.
const FREE: u64 = 1 << 56;
/// The bits a core config carries through every step.
const CORE_BITS: u64 = PREFIXED | EDITED | FREE | PRE_COUNT | NARROW_POST;

#[inline]
fn data(c: Config) -> u16 {
    (c >> DATA_SHIFT) as u16
}
#[inline]
fn with_data(c: Config, d: u16) -> Config {
    c | ((d as u64) << DATA_SHIFT)
}

/// A one- or two-byte UTF-8 character as one number (lead << 8 | tail).
#[inline]
fn char_key(lead: u8, tail: Option<u8>) -> u16 {
    match tail {
        None => lead as u16,
        Some(tail) => ((lead as u16) << 8) | tail as u16,
    }
}
#[inline]
fn is_two_byte_lead(b: u8) -> bool {
    (0xC2..=0xDF).contains(&b)
}
#[inline]
fn is_continuation(b: u8) -> bool {
    (0x80..=0xBF).contains(&b)
}
fn key_char(key: u16) -> Option<char> {
    let bytes = if key < 0x80 {
        vec![key as u8]
    } else {
        vec![(key >> 8) as u8, key as u8]
    };
    std::str::from_utf8(&bytes).ok()?.chars().next()
}

#[inline]
fn pack(tag: u64, pending: u64, value: u32) -> Config {
    (tag << 35) | (pending << 32) | value as u64
}
#[inline]
fn tag(c: Config) -> u64 {
    (c >> 35) & 0b111
}
#[inline]
fn pending(c: Config) -> u64 {
    (c >> 32) & 0b111
}
#[inline]
fn value(c: Config) -> u32 {
    c as u32
}

/// Lead byte of a UTF-8 Hebrew letter (U+05D0..U+05EA = 0xD7 0x90..0xAA,
/// U+05F0..U+05F2 = 0xD7 0xB0..0xB2).
const HEBREW_LEAD: u8 = 0xD7;
/// Otzaria `AFFIX_LETTER`, the two-byte part (after [`HEBREW_LEAD`]): the
/// Hebrew letters U+05D0..U+05EA and the Yiddish ligatures U+05F0..U+05F2.
#[inline]
fn is_affix_tail(b: u8) -> bool {
    (0x90..=0xAA).contains(&b) || (0xB0..=0xB2).contains(&b)
}

/// The composite walk automaton. State = sorted set of NFA configs; empty =
/// dead.
#[derive(Debug)]
pub struct HebrewWalkAutomaton {
    core: SetAutomaton,
    prefixes: Option<SetAutomaton>,
    any_prefix_max: u32,
    suffixes: Option<SetAutomaton>,
    /// Grammatical suffixes plus the past-tense endings (verb-sized roots).
    verb_suffixes: Option<SetAutomaton>,
    any_suffix_max: u32,
    /// Part of a word, Otzaria's windows: each root takes the window of its own letters
    /// (`partial_word_window(base_len(root))`), so a typo edit or a ktiv form shorter than
    /// the word may take the wider one. Some(narrow) when the roots differ: both windows are
    /// then the wide one for forms tagged [`CORE_WIDE`] and `narrow` for the others.
    narrow_window: Option<u32>,
    /// A grammatical prefix needs a core form tagged [`CORE_PREFIXABLE`].
    /// Off under Aramaic prefixes: Otzaria's Aramaic arm has no root floor.
    gate_prefixes: bool,
    /// שגיאות כתיב: the one edit the core may take.
    typo: Typo,
    /// No phase, edit or transparency besides the core trie: walk the trie
    /// alone ([`WalkState::Trie`]).
    trie_only: bool,
    transparent_quotes: bool,
    /// Vocalized matching: the word carries required marks (its typed form
    /// in the core trie keeps them) and every mark of the term the trie does
    /// not ask for is free (a zero-width self-loop, in every phase).
    free_marks: bool,
}

/// The marks of `word` a vocalized search requires: the typed nikud when
/// `match_nikud`, the typed te'amim when `match_teamim` (Otzaria's
/// `VocalizedFlags::requires`); every other mark is dropped (Otzaria drops a
/// typed mark of a disabled class and never requires a general combining
/// mark U+0300..U+036F). The word keeps its letters and quotes, its marks
/// in canonical order.
pub fn required_marks_form(word: &str, match_nikud: bool, match_teamim: bool) -> String {
    // the index keeps marks in canonical order; typed input may not be
    crate::tokenizer::character_classifier::canonical_marks(word)
        .chars()
        .filter(|&c| {
            !crate::tokenizer::character_classifier::is_term_mark(c)
                || (match_nikud && crate::tokenizer::character_classifier::is_nikud(c))
                || (match_teamim && crate::tokenizer::character_classifier::is_taam(c))
        })
        .collect()
}

impl HebrewWalkAutomaton {
    /// Builds the automaton for `word` under `options`. `word` must already be
    /// normalized the way the index normalizes (lowercase, canonical '"',
    /// marks in canonical order). Marks left in `word` are REQUIRED on their
    /// letters (vocalized matching; see [`required_marks_form`]) and every
    /// other mark of a term is free. A word without marks matches mark-free
    /// terms only: on an index that keeps marks, wrap it in
    /// [`MarkFree`](crate::search::term_expansion::ignore_nikud::MarkFree) ([`HebrewWalkQuery`] does).
    pub fn new(word: &str, options: &WalkOptions) -> HebrewWalkAutomaton {
        Self::build(word, options, true)
    }

    /// [`Self::new`]; `edits` false leaves out the 7.0.1 edit roots (the
    /// overflow rank's middle tier).
    fn build(word: &str, options: &WalkOptions, edits: bool) -> HebrewWalkAutomaton {
        Self::build_ktiv_tier(word, options, edits, None)
    }

    /// [`Self::build`] keeping only the core forms at most `ktiv_max` ktiv
    /// changes away from a form without ktiv ([`ktiv_changes`]; None = all):
    /// the ktiv rank's tiers.
    fn build_ktiv_tier(
        word: &str,
        options: &WalkOptions,
        edits: bool,
        ktiv_max: Option<usize>,
    ) -> HebrewWalkAutomaton {
        let free_marks = word.chars().any(crate::tokenizer::character_classifier::is_term_mark);
        let letters = word.chars().filter(|&c| crate::tokenizer::character_classifier::starts_word(c)).count(); // letters and digits, marks not

        let grammar_prefixes = options.grammar_prefixes || options.aramaic_prefixes;

        // Advanced any-letter sides; both together ≡ part-of-word per spec.
        // Every limit is the caller's when set; the defaults are Otzaria's.
        let part_of_word_max = options
            .part_of_word_max_letters
            .unwrap_or(if letters >= 4 { 2 } else { 3 });
        let (mut any_pre, mut any_post) = (0u32, 0u32);
        if options.part_of_word || (options.advanced_prefixes && options.advanced_suffixes) {
            any_pre = part_of_word_max;
            any_post = part_of_word_max;
        } else {
            // by the typed word's letters (a host with windows by the root's length,
            // as Otzaria's `user_prefix_window` / `user_suffix_window`, sends them)
            let short = letters <= SHORT_WORD_MAX_LETTERS;
            let (pre, post) = if short { (5, 7) } else { (3, 5) };
            if options.advanced_prefixes {
                any_pre = options.prefix_max_letters.unwrap_or(pre);
            }
            if options.advanced_suffixes {
                any_post = options.suffix_max_letters.unwrap_or(post);
            }
        }
        let grammar_prefix_max = options.grammar_prefix_max_letters.map(|m| m as usize);
        let typo = match typo_plan(word, options) {
            TypoPlan::Automaton(t) => t,
            _ => Typo::Off,
        };

        // Otzaria's lead is the union of the prefix window and the
        // grammatical prefix group (`affix_arms`), so both may run.
        let prefixes = if grammar_prefixes {
            Some(SetAutomaton::from_strings(
                &closed_prefixes(options.aramaic_prefixes, grammar_prefix_max),
            ))
        } else {
            None
        };
        // Otzaria composes the suffix window with the grammatical suffixes
        // (`affix_arms`: the trail is the union of the selected options).
        let (suffixes, verb_suffixes) = if options.grammar_suffixes {
            (
                Some(SetAutomaton::from_strings(GRAM_SUFFIXES)),
                Some(SetAutomaton::from_strings(GRAM_SUFFIXES.iter().chain(&VERB_SUFFIXES))),
            )
        } else {
            (None, None)
        };
        let mut tagged = Vec::new();
        // `window_per_form` (Otzaria applies the part-of-word window per root,
        // `affix_arms(root)`): from each form's own letters, marks not counted
        // (`base_len`): forms of at most 3 letters take 3 letters on each side,
        // longer ones 2. One window for every form when the caller set it.
        let per_form = options.window_per_form
            && (options.part_of_word || (options.advanced_prefixes && options.advanced_suffixes))
            && options.part_of_word_max_letters.is_none();
        let wide = |form: &str| per_form && form_letters(form) <= SHORT_WORD_MAX_LETTERS;
        let mut wide_forms = 0usize;
        let mut forms = 0usize;
        let mut push = |tagged: &mut Vec<(String, u8)>, from: usize, form: &str| {
            forms += 1;
            if wide(form) {
                wide_forms += 1;
                for (_, flags) in &mut tagged[from..] {
                    *flags |= CORE_WIDE;
                }
            }
        };
        let bases = ktiv_max.map(|_| ktiv_bases(word, options, edits));
        for form in core_variants(word, options, edits) {
            if let (Some(max), Some(bases)) = (ktiv_max, &bases) {
                if ktiv_changes(bases, &form) > max {
                    continue;
                }
            }
            let from = tagged.len();
            tagged_forms(&form, options, any_post > 0, &mut tagged);
            push(&mut tagged, from, &form);
        }
        if let Some(base) = typo_edit_word(word, options).filter(|_| edits) {
            for form in typo_edit_wild_roots(&base) {
                let from = tagged.len();
                tagged_wild_form(&form, options, any_post > 0, &mut tagged);
                push(&mut tagged, from, &form);
            }
        }
        let mut narrow_window = None;
        if per_form && forms > 0 {
            let (wide_max, narrow) = (3, 2);
            if wide_forms == forms {
                (any_pre, any_post) = (wide_max, wide_max);
            } else if wide_forms == 0 {
                (any_pre, any_post) = (narrow, narrow);
            } else {
                (any_pre, any_post) = (wide_max, wide_max);
                narrow_window = Some(narrow);
            }
        }
        if narrow_window.is_none() {
            for (_, flags) in &mut tagged {
                *flags &= !CORE_WIDE;
            }
        }

        let prefixes_none = prefixes.is_none();
        HebrewWalkAutomaton {
            core: SetAutomaton::from_tagged(tagged),
            prefixes,
            any_prefix_max: any_pre,
            suffixes,
            verb_suffixes,
            any_suffix_max: any_post,
            narrow_window,
            gate_prefixes: !options.aramaic_prefixes,
            typo,
            trie_only: prefixes_none
                && any_pre == 0
                && !options.grammar_suffixes
                && any_post == 0
                && typo == Typo::Off
                && !free_marks
                && !options.ignore_quotes,
            transparent_quotes: options.ignore_quotes,
            free_marks,
        }
    }

    /// ε-closure: phase-boundary spawns.
    fn close_into(&self, config: Config, set: &mut Vec<Config>) {
        if set.contains(&config) {
            return;
        }
        set.push(config);
        if pending(config) != PEND_NONE {
            return;
        }
        match tag(config) {
            TAG_PRE => {
                if let Some(prefixes) = &self.prefixes {
                    if prefixes.node_is_match(value(config)) {
                        let gate = if self.gate_prefixes { PREFIXED } else { 0 };
                        self.close_into(
                            pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT) | gate,
                            set,
                        );
                    }
                }
            }
            TAG_PRE_ANY => {
                let count = if self.narrow_window.is_some() {
                    (value(config) as u64) << PRE_COUNT_SHIFT
                } else {
                    0
                };
                self.close_into(pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT) | count, set);
            }
            TAG_CORE => {
                // Typo deletion: skip one character of the core form.
                if self.typo == Typo::Full && config & EDITED == 0 {
                    let gate = config & (PREFIXED | PRE_COUNT);
                    self.for_each_child_char(value(config), |_, target| {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, set);
                    });
                }
                // Vocalized matching with typos: a required mark of the
                // typed form may be passed unread (FREE), for an edited path
                // (letters changed: its marks are free).
                if self.free_marks && self.typo != Typo::Off {
                    let bits = config & CORE_BITS;
                    self.for_each_child_mark(value(config), |target| {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | bits | FREE, set);
                    });
                }
                if config & FREE != 0 && config & EDITED == 0 {
                    // unedited and missing a required mark: no suffix may follow
                    return;
                }
                let flags = self.core_flags(config);
                if flags & CORE_GRAM != 0 {
                    if flags & CORE_VERB != 0 && self.verb_suffixes.is_some() {
                        self.close_into(pack(TAG_POST_VERB, PEND_NONE, SetAutomaton::ROOT), set);
                    } else if self.suffixes.is_some() {
                        self.close_into(pack(TAG_POST, PEND_NONE, SetAutomaton::ROOT), set);
                    }
                }
                if flags & CORE_WINDOW != 0 && self.any_suffix_max > 0 {
                    let narrow = if self.narrow_window.is_some() && flags & CORE_WIDE == 0 {
                        NARROW_POST
                    } else {
                        0
                    };
                    self.close_into(pack(TAG_POST_ANY, PEND_NONE, 0) | narrow, set);
                }
            }
            _ => {}
        }
    }

    fn start_configs(&self) -> Vec<Config> {
        let mut set = Vec::new();
        if self.prefixes.is_some() {
            self.close_into(pack(TAG_PRE, PEND_NONE, SetAutomaton::ROOT), &mut set);
        }
        if self.any_prefix_max > 0 {
            self.close_into(pack(TAG_PRE_ANY, PEND_NONE, 0), &mut set);
        }
        self.close_into(pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT), &mut set);
        set.sort_unstable();
        set
    }

    /// Successors of one config on `byte`, with closure, into `out`.
    /// The tags of the core form ending at a core config (0: none ends
    /// here, or it was reached through a grammatical prefix it cannot take).
    fn core_flags(&self, config: Config) -> u8 {
        let flags = self.core.node_flags(value(config));
        if config & PREFIXED != 0 && flags & CORE_PREFIXABLE == 0 {
            return 0;
        }
        // a narrow form read through more window letters before it than its window allows
        if let Some(narrow) = self.narrow_window {
            if flags & CORE_WIDE == 0 && ((config & PRE_COUNT) >> PRE_COUNT_SHIFT) as u32 > narrow {
                return 0;
            }
        }
        flags
    }

    /// Calls `f(char_key, node)` for every one- or two-byte character the
    /// core trie spells from `node`.
    fn for_each_child_char(&self, node: u32, mut f: impl FnMut(u16, u32)) {
        for &(b, t) in self.core.edges(node) {
            if b < 0x80 {
                f(char_key(b, None), t);
            } else if is_two_byte_lead(b) {
                for &(b2, t2) in self.core.edges(t) {
                    // a typed (required) mark is not a character to edit
                    if !crate::search::term_expansion::ignore_nikud::is_mark_char(b, b2) {
                        f(char_key(b, Some(b2)), t2);
                    }
                }
            }
        }
    }

    /// Calls `f(node)` for every mark the core trie spells from `node`.
    fn for_each_child_mark(&self, node: u32, mut f: impl FnMut(u32)) {
        for &(b, t) in self.core.edges(node) {
            if crate::search::term_expansion::ignore_nikud::is_mark_lead(b) {
                for &(b2, t2) in self.core.edges(t) {
                    if crate::search::term_expansion::ignore_nikud::is_mark_char(b, b2) {
                        f(t2);
                    }
                }
            }
        }
    }

    /// The typo edits once the term has shown a whole character `read` at
    /// the unedited core config `config`: insertion (the character is extra),
    /// substitution (it replaces one of the form's), transposition (it is
    /// the form's next-but-one, swapped with the next).
    fn typo_after_char(&self, config: Config, read: u16, out: &mut Vec<Config>) {
        let node = value(config);
        let gate = config & (PREFIXED | PRE_COUNT);
        match self.typo {
            Typo::Off => {}
            Typo::Confusions => {
                let Some(r) = key_char(read) else { return };
                self.for_each_child_char(node, |k, target| {
                    if key_char(k).is_some_and(|k| word_variants::typo_substitutions(k).contains(&r)) {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, out);
                    }
                });
            }
            Typo::Full => {
                self.close_into(pack(TAG_CORE, PEND_NONE, node) | gate | EDITED, out);
                self.for_each_child_char(node, |k, target| {
                    if k == read {
                        return;
                    }
                    self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, out);
                    let mut after = None;
                    self.for_each_child_char(target, |k2, t2| {
                        if k2 == read {
                            after = Some(t2);
                        }
                    });
                    if let Some(t2) = after {
                        let owe = with_data(pack(TAG_CORE, PEND_OWE, t2) | gate | EDITED, k);
                        if !out.contains(&owe) {
                            out.push(owe);
                        }
                    }
                });
            }
        }
    }

    fn step_config(&self, config: Config, byte: u8, out: &mut Vec<Config>) {
        let t = tag(config);
        // The prefix gate, the used typo edit and a passed required mark
        // travel with the core configs.
        let gate = config & CORE_BITS;
        match pending(config) {
            PEND_EDIT_LEAD => {
                // a free mark is never a typo edit (Otzaria counts letters)
                if is_continuation(byte) && !(self.free_marks && crate::search::term_expansion::ignore_nikud::is_mark_char(data(config) as u8, byte)) {
                    let base = pack(TAG_CORE, PEND_NONE, value(config)) | gate;
                    self.typo_after_char(base, char_key(data(config) as u8, Some(byte)), out);
                }
                return;
            }
            PEND_OWE => {
                let owed = data(config);
                let resume = pack(TAG_CORE, PEND_NONE, value(config)) | gate | EDITED;
                if owed < 0x80 {
                    if byte as u16 == owed {
                        self.close_into(resume, out);
                    }
                } else if byte as u16 == owed >> 8 {
                    let next = with_data(
                        pack(TAG_CORE, PEND_OWE_TAIL, value(config)) | gate | EDITED,
                        owed & 0xFF,
                    );
                    if !out.contains(&next) {
                        out.push(next);
                    }
                }
                return;
            }
            PEND_OWE_TAIL => {
                if byte as u16 == data(config) {
                    self.close_into(pack(TAG_CORE, PEND_NONE, value(config)) | gate | EDITED, out);
                }
                return;
            }
            // Resolving a possible free mark: <lead> <tail>.
            PEND_MARK => {
                if crate::search::term_expansion::ignore_nikud::is_mark_char(data(config) as u8, byte) {
                    // Mark skipped; back to where we were.
                    self.close_into(pack(t, PEND_NONE, value(config)) | gate, out);
                }
                return;
            }
            // Second byte of a Hebrew letter in an any-letter phase.
            PEND_LETTER => {
                if is_affix_tail(byte) {
                    self.close_into(pack(t, PEND_NONE, value(config) + 1) | (config & NARROW_POST), out);
                }
                return;
            }
            _ => {}
        }

        // Free marks apply in every phase once a letter was read: a mark may begin here (the core
        // trie may also read it: a typed, required mark). A free mark
        // follows a letter: never where no letter has been read yet (the
        // start of a phase that begins the term, the window before the root
        // before its first letter, the core root). Otzaria's vocalized
        // window is `[0-9]*(?:letter marks*)*`, so a mark never sits before,
        // between or right after the glued footnote digits. A letter that
        // was read (a prefix, a window letter) keeps its marks through its
        // own phase, which then closes into the core again.
        let no_letter_yet = match t {
            TAG_PRE_ANY => value(config) == 0,
            TAG_PRE => value(config) == SetAutomaton::ROOT,
            TAG_CORE => value(config) == SetAutomaton::ROOT && config & EDITED == 0,
            _ => false,
        };
        if self.free_marks && !no_letter_yet && crate::search::term_expansion::ignore_nikud::is_mark_lead(byte) {
            let pend = with_data(pack(t, PEND_MARK, value(config)) | gate, byte as u16);
            if !out.contains(&pend) {
                out.push(pend);
            }
        }

        match t {
            TAG_PRE => {
                if let Some(prefixes) = &self.prefixes {
                    if let Some(next) = prefixes.step(value(config), byte) {
                        self.close_into(pack(TAG_PRE, PEND_NONE, next), out);
                    }
                }
            }
            TAG_PRE_ANY | TAG_POST_ANY => {
                let narrow = config & NARROW_POST;
                let (count, max) = (
                    value(config),
                    if t == TAG_PRE_ANY {
                        self.any_prefix_max
                    } else if narrow != 0 {
                        self.narrow_window.unwrap_or(self.any_suffix_max)
                    } else {
                        self.any_suffix_max
                    },
                );
                if count < max {
                    // Otzaria `AFFIX_LETTER`, single-byte part: a geresh / gershayim in
                    // the index form; an any-letter window adds only these and Hebrew letters
                    if crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                        self.close_into(pack(t, PEND_NONE, count + 1) | narrow, out);
                    } else if byte == HEBREW_LEAD {
                        self.close_into(pack(t, PEND_LETTER, count) | narrow, out);
                    }
                }
                // Otzaria `NOTE_DIGITS` (`[0-9]*` before the window's
                // letters): a footnote number glued to the word, only in the
                // window before the root, free of the letter budget.
                if t == TAG_PRE_ANY && count == 0 && byte.is_ascii_digit() {
                    self.close_into(pack(t, PEND_NONE, 0), out);
                }
            }
            TAG_CORE => {
                let edited = config & EDITED;
                if let Some(next) = self.core.step(value(config), byte) {
                    self.close_into(pack(TAG_CORE, PEND_NONE, next) | gate | edited, out);
                }
                // The typo edits, as walk states: one per core path.
                if self.typo != Typo::Off && edited == 0 {
                    if byte < 0x80 {
                        self.typo_after_char(config, char_key(byte, None), out);
                    } else if is_two_byte_lead(byte) {
                        let lead = with_data(
                            pack(TAG_CORE, PEND_EDIT_LEAD, value(config)) | gate,
                            byte as u16,
                        );
                        if !out.contains(&lead) {
                            out.push(lead);
                        }
                    }
                }
                if self.transparent_quotes && crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                    self.close_into(config, out);
                }
            }
            TAG_POST | TAG_POST_VERB => {
                let suffixes = if t == TAG_POST {
                    &self.suffixes
                } else {
                    &self.verb_suffixes
                };
                if let Some(suffixes) = suffixes {
                    if let Some(next) = suffixes.step(value(config), byte) {
                        self.close_into(pack(t, PEND_NONE, next), out);
                    }
                }
            }
            _ => {}
        }
    }

    fn config_is_match(&self, config: Config) -> bool {
        if pending(config) != PEND_NONE {
            return false;
        }
        match tag(config) {
            // Zero suffix: the word may simply end here (unless it passed a
            // required mark unread without an edit).
            TAG_CORE => {
                self.core_flags(config) & CORE_BARE != 0 && (config & FREE == 0 || config & EDITED != 0)
            }
            TAG_POST => self
                .suffixes
                .as_ref()
                .is_some_and(|s| s.node_is_match(value(config))),
            TAG_POST_VERB => self
                .verb_suffixes
                .as_ref()
                .is_some_and(|s| s.node_is_match(value(config))),
            TAG_POST_ANY => value(config) >= 1,
            _ => false,
        }
    }

}

/// A walk state. A query whose options only add core forms (none, ktiv,
/// Aramaic endings, Otzaria's typo list) walks the core trie alone, as a
/// plain term set: no option checks and no config sets per byte. Every
/// other query walks the composite NFA.
#[derive(Clone, Debug)]
pub enum WalkState {
    /// Core trie node; None = dead.
    Trie(Option<u32>),
    /// Sorted NFA config set; empty = dead.
    Nfa(Vec<Config>),
}

impl Automaton for HebrewWalkAutomaton {
    type State = WalkState;

    fn start(&self) -> WalkState {
        if self.trie_only {
            WalkState::Trie(Some(SetAutomaton::ROOT))
        } else {
            WalkState::Nfa(self.start_configs())
        }
    }

    fn is_match(&self, state: &WalkState) -> bool {
        match state {
            WalkState::Trie(node) => node.is_some_and(|n| self.core.node_flags(n) & CORE_BARE != 0),
            WalkState::Nfa(configs) => configs.iter().any(|&c| self.config_is_match(c)),
        }
    }

    fn accept(&self, state: &WalkState, byte: u8) -> WalkState {
        match state {
            WalkState::Trie(node) => WalkState::Trie(node.and_then(|n| self.core.step(n, byte))),
            WalkState::Nfa(configs) => {
                let mut out = Vec::with_capacity(configs.len());
                for &config in configs {
                    self.step_config(config, byte, &mut out);
                }
                out.sort_unstable();
                out.dedup();
                WalkState::Nfa(out)
            }
        }
    }

    fn can_match(&self, state: &WalkState) -> bool {
        match state {
            WalkState::Trie(node) => node.is_some(),
            WalkState::Nfa(configs) => !configs.is_empty(),
        }
    }

    fn will_always_match(&self, _state: &WalkState) -> bool {
        false
    }
}

/// FtsLib's cap on how many index terms one query word may expand to
/// (`HebrewWildcardExpander.DefaultMaxExpandedTerms`,
/// `FuzzyExpander.DefaultMaxExpandedTerms`).
pub const DEFAULT_MAX_EXPANDED_TERMS: usize = 2000;

/// Tantivy query running the Otzaria walk for one word.
#[derive(Debug, Clone)]
pub struct HebrewWalkQuery {
    field: Field,
    word: String,
    options: WalkOptions,
    matched_terms_sink: Option<MatchedTermsSink>,
    max_expansions: usize,
    /// The search's cancel flag: a cancelled search ends the dictionary walk.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The scope the cap counts terms in (see [`Self::set_term_scope`]).
    term_scope: Option<tantivy::query::TermScope>,
}

impl HebrewWalkQuery {
    /// `word`: normalized base word. `options`: the enabled walk options.
    /// The expansion is capped at [`DEFAULT_MAX_EXPANDED_TERMS`] (shortest
    /// forms first, then most frequent), as in FtsLib.
    pub fn new(field: Field, word: impl Into<String>, options: WalkOptions) -> HebrewWalkQuery {
        HebrewWalkQuery {
            field,
            word: word.into(),
            options,
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
        }
    }

    /// Collects the indexed forms this walk matches into `sink` during the
    /// search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// Overrides the expansion cap (one cap across all segments; 0 = uncapped).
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

    /// The word's automaton, and whether it must read marks as zero width
    /// ([`MarkFree`](crate::search::term_expansion::ignore_nikud::MarkFree)): on an index that keeps marks,
    /// a word with no required mark (see [`required_marks_form`]) matches
    /// every vocalization, exactly what the mark-stripped index matches; a
    /// word with required marks walks them itself (vocalized matching).
    fn automaton(&self) -> (QuoteFree<HebrewWalkAutomaton>, bool) {
        let o = &self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let automaton = QuoteFree::new(HebrewWalkAutomaton::new(&typed, o), !o.exact_quotes);
        (automaton, self.mark_free())
    }

    /// Whether the word's automaton reads marks as zero width (see
    /// [`Self::automaton`]), without building it.
    fn mark_free(&self) -> bool {
        let o = &self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        o.marked_terms && !typed.chars().any(crate::tokenizer::character_classifier::is_term_mark)
    }

    fn plan<'s>(&'s self, mark_free: bool, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search::term_expansion::ignore_nikud::WeightPlan<'s> {
        crate::search::term_expansion::ignore_nikud::WeightPlan {
            field: self.field,
            cancel: self.cancel.clone(),
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            scope: self.term_scope.clone(),
            segments,
            pinned: crate::search::term_expansion::ignore_nikud::exact_forms(&self.word),
            marked_terms: self.options.marked_terms,
            mark_free,
            rank: self.overflow_rank(mark_free),
        }
    }

    /// A typo word whose typos are core forms: when its expansion
    /// overflows the cap, the forms the other options match without a typo
    /// come first (rank 0), then the typos (1); [`TypoMode::SampledList`]
    /// as Otzaria 7.0.1 (`collect_in_branch_order`): the sampled typo list
    /// (1), then the single-letter edits (2). Within a rank the cap's own
    /// order. None for any other word (shortest first only).
    ///
    /// A ktiv word (appendix G): the forms with the typed spelling first
    /// (rank 0), then by the fewest ktiv changes (rank k = the form needs k
    /// added or dropped letters, [`ktiv_changes`]); within a rank the cap's
    /// own order (shortest, then doc count). The tiers' automata are built
    /// on the first ranked term only (the rank runs only when the cap
    /// overflows).
    fn overflow_rank(&self, mark_free: bool) -> Option<tantivy::query::ExpansionRank> {
        let o = &self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let plain = crate::tokenizer::character_classifier::strip_term_marks(&typed);
        let tiers = match typo_plan(&plain, o) {
            TypoPlan::ListAndEdits(_) => 3,
            TypoPlan::Confusions | TypoPlan::Edits => 2,
            _ => return self.ktiv_rank(mark_free),
        };
        let quote_free = !o.exact_quotes;
        // The tiers' automata are built on the first ranked term only: the
        // rank runs only when the cap overflows (issue #55 item 29).
        type Accepts = Box<dyn Fn(&[u8]) -> bool + Send + Sync>;
        let accepts = move |a: QuoteFree<HebrewWalkAutomaton>| -> Accepts {
            if mark_free {
                let a = crate::search::term_expansion::ignore_nikud::MarkFree::new(a);
                Box::new(move |t| run(&a, t))
            } else {
                Box::new(move |t| run(&a, t))
            }
        };
        let o = *o;
        let built: std::sync::OnceLock<(Accepts, Option<Accepts>)> = std::sync::OnceLock::new();
        Some(Arc::new(move |key: &[u8]| {
            let (exact, list) = built.get_or_init(|| {
                let exact = QuoteFree::new(HebrewWalkAutomaton::new(&typed, &WalkOptions { spelling_errors: false, ..o }), quote_free);
                let list = (tiers == 3).then(|| accepts(QuoteFree::new(HebrewWalkAutomaton::build(&typed, &o, false), quote_free)));
                (accepts(exact), list)
            });
            if exact(key) {
                0
            } else if list.as_ref().map_or(true, |list| list(key)) {
                1
            } else {
                2
            }
        }))
    }

    /// The ktiv rank of [`Self::overflow_rank`]; None without ktiv changes.
    fn ktiv_rank(&self, mark_free: bool) -> Option<tantivy::query::ExpansionRank> {
        let o = self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let max = ktiv_max_changes(&typed, &o);
        if max == 0 {
            return None;
        }
        type Accepts = Box<dyn Fn(&[u8]) -> bool + Send + Sync>;
        let tiers: std::sync::OnceLock<Vec<Accepts>> = std::sync::OnceLock::new();
        let quote_free = !o.exact_quotes;
        Some(Arc::new(move |key: &[u8]| {
            let tiers = tiers.get_or_init(|| {
                (0..max)
                    .map(|k| {
                        let a = QuoteFree::new(
                            HebrewWalkAutomaton::build_ktiv_tier(&typed, &o, true, Some(k)),
                            quote_free,
                        );
                        if mark_free {
                            let a = crate::search::term_expansion::ignore_nikud::MarkFree::new(a);
                            Box::new(move |t: &[u8]| run(&a, t)) as Accepts
                        } else {
                            Box::new(move |t: &[u8]| run(&a, t)) as Accepts
                        }
                    })
                    .collect()
            });
            tiers.iter().position(|accepts| accepts(key)).unwrap_or(max) as u32
        }))
    }

    /// The cap's rank of this walk ([`Self::overflow_rank`], None = shortest
    /// first), for the FM sidecar's expansion, which must cut in the walk's
    /// order.
    pub fn expansion_rank(&self) -> Option<tantivy::query::ExpansionRank> {
        self.overflow_rank(self.mark_free())
    }

    /// The core forms every term this walk matches is built around, for an
    /// index that finds candidate terms by substring (the FM sidecar):
    /// every accepted term holds one of these forms, its last letter
    /// (the trie's tagged forms: a final letter's base form, a final ה's
    /// stems, the Aramaic ending swap, the ktiv variants), contiguous once
    /// quotes and marks are dropped. Some only
    /// for the open-letter options (advanced prefixes / suffixes, part of
    /// word), whose walk visits wide dictionary branches; their typos are
    /// core forms too (the edit roots, the confusions, the sampled list). None for a typo
    /// word walked with edit states (no core form) and for every other
    /// option set (the walk is cheap there).
    pub fn substring_cores(&self) -> Option<Vec<String>> {
        let o = &self.options;
        if !(o.part_of_word || o.advanced_prefixes || o.advanced_suffixes) {
            return None;
        }
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        // typos as edit states of the automaton have no forms (open-letter options never
        // take that plan: their typos are core forms, the edit roots and the sampled list)
        if matches!(typo_plan(&typed, o), TypoPlan::Automaton(_)) {
            return None;
        }
        // window = true: a superset of the trie's forms whatever the sides; the same core
        // forms as the automaton (`HebrewWalkAutomaton::build`, edits included)
        let mut tagged = Vec::new();
        for form in core_variants(&typed, o, true) {
            tagged_forms(&form, o, true, &mut tagged);
        }
        if let Some(base) = typo_edit_word(&typed, o) {
            for form in typo_edit_wild_roots(&base) {
                tagged_wild_form(&form, o, true, &mut tagged);
            }
        }
        let mut forms: Vec<String> = tagged.into_iter().map(|(f, _)| f).collect();
        forms.sort_unstable();
        forms.dedup();
        Some(forms)
    }

    /// [`Self::accepts`] with the automaton built once, for checking many
    /// terms (candidates found by substring).
    pub fn acceptor(&self) -> Box<dyn Fn(&[u8]) -> bool + Send + Sync> {
        let (automaton, mark_free) = self.automaton();
        if mark_free {
            let automaton = crate::search::term_expansion::ignore_nikud::MarkFree::new(automaton);
            Box::new(move |term| run(&automaton, term))
        } else {
            Box::new(move |term| run(&automaton, term))
        }
    }

    /// Whether the walk matches the dictionary term `term` (tests, checks).
    pub fn accepts(&self, term: &[u8]) -> bool {
        let (automaton, mark_free) = self.automaton();
        if mark_free {
            run(&crate::search::term_expansion::ignore_nikud::MarkFree::new(automaton), term)
        } else {
            run(&automaton, term)
        }
    }

    /// This walk as a slot of a [`SpanQuery`](tantivy::query::SpanQuery):
    /// "any word this walk matches", with positions. The sink, if set, still
    /// collects the matched forms. The expansion cap is one cap across all
    /// segments.
    pub fn span_slot(&self, searcher: &tantivy::Searcher) -> tantivy::Result<Arc<dyn SpanTermSource>> {
        let (automaton, mark_free) = self.automaton();
        Ok(self.plan(mark_free, Some(searcher.segment_readers())).span(automaton))
    }
}

/// Runs `automaton` over `term`.
pub(crate) fn run<A: Automaton>(automaton: &A, term: &[u8]) -> bool {
    let mut state = automaton.start();
    for &b in term {
        if !automaton.can_match(&state) {
            return false;
        }
        state = automaton.accept(&state, b);
    }
    automaton.is_match(&state)
}

impl Query for HebrewWalkQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let (automaton, mark_free) = self.automaton();
        Ok(self.plan(mark_free, enable_scoring.searcher().map(|s| s.segment_readers())).boxed(automaton))
    }
}
}

pub mod term_set_automaton {
//! A [`tantivy_fst::Automaton`] that matches exactly a finite set of byte
//! strings, as a byte trie.
//!
//! Driving tantivy's term-dictionary walk with it visits only the FST branches
//! that spell one of the set's strings — the walk IS the existence check, and
//! with a `MatchedTermsSink` attached the surviving forms come back with the
//! search.

use tantivy_fst::Automaton;

#[derive(Debug, Clone, Copy)]
struct TrieNode {
    /// Start of this node's edges in `edges`.
    edges_start: u32,
    /// Number of edges.
    edges_len: u32,
    /// OR of the tags of the set's strings that end at this node; 0 = none
    /// ends here. Plain sets tag every string [`SetAutomaton::MATCH`].
    flags: u8,
}

/// Byte-trie automaton over a finite string set. Cheap to clone is not needed
/// (tantivy wraps automatons in `Arc`), but construction is O(total bytes).
#[derive(Debug)]
pub struct SetAutomaton {
    nodes: Vec<TrieNode>,
    /// Flat, per-node-sorted edge list: (byte, target node index).
    edges: Vec<(u8, u32)>,
    /// When true, the canonical quote byte `"` is transparent: from any
    /// state it is skipped (self-loop), so indexed terms match with or
    /// without geresh/gershayim (התעלם מגרשיים).
    transparent_quotes: bool,
}

impl SetAutomaton {
    /// Builds the trie from the given strings.
    pub fn from_strings<S: AsRef<str>>(strings: impl IntoIterator<Item = S>) -> SetAutomaton {
        Self::from_bytes(strings.into_iter().map(|s| s.as_ref().as_bytes().to_vec()))
    }

    /// Builds the trie from byte strings.
    pub fn from_bytes<B: AsRef<[u8]>>(strings: impl IntoIterator<Item = B>) -> SetAutomaton {
        Self::from_tagged_bytes(strings.into_iter().map(|s| (s, Self::MATCH)))
    }

    /// Builds the trie from strings that each carry a non-zero tag; a node
    /// where several strings end holds the OR of their tags (composite walks
    /// read them with [`SetAutomaton::node_flags`]). As an automaton on its
    /// own, a node matches when its tags include [`SetAutomaton::MATCH`].
    pub fn from_tagged<S: AsRef<str>>(strings: impl IntoIterator<Item = (S, u8)>) -> SetAutomaton {
        Self::from_tagged_bytes(
            strings
                .into_iter()
                .map(|(s, tag)| (s.as_ref().as_bytes().to_vec(), tag)),
        )
    }

    fn from_tagged_bytes<B: AsRef<[u8]>>(strings: impl IntoIterator<Item = (B, u8)>) -> SetAutomaton {
        // Build with per-node edge vecs first, then flatten.
        struct Building {
            edges: Vec<(u8, u32)>,
            flags: u8,
        }
        let mut building: Vec<Building> = vec![Building {
            edges: Vec::new(),
            flags: 0,
        }];
        for (s, tag) in strings {
            let mut node = 0usize;
            for &b in s.as_ref() {
                node = match building[node].edges.iter().find(|(eb, _)| *eb == b) {
                    Some(&(_, target)) => target as usize,
                    None => {
                        let target = building.len();
                        building[node].edges.push((b, target as u32));
                        building.push(Building {
                            edges: Vec::new(),
                            flags: 0,
                        });
                        target
                    }
                };
            }
            building[node].flags |= tag;
        }
        let mut nodes = Vec::with_capacity(building.len());
        let mut edges = Vec::new();
        for b in &mut building {
            b.edges.sort_unstable_by_key(|&(byte, _)| byte);
            nodes.push(TrieNode {
                edges_start: edges.len() as u32,
                edges_len: b.edges.len() as u32,
                flags: b.flags,
            });
            edges.extend_from_slice(&b.edges);
        }
        SetAutomaton {
            nodes,
            edges,
            transparent_quotes: false,
        }
    }

    /// Makes the canonical quote byte `"` transparent (skipped from any
    /// state): רמבם matches the indexed רמב"ם and vice versa. The index's
    /// tokenizer normalizes all quote forms (" ' ׳ ״) to '"', so only this
    /// one byte needs skipping. Candidate strings should be quote-stripped
    /// when this is on.
    pub fn with_transparent_quotes(mut self) -> SetAutomaton {
        self.transparent_quotes = true;
        self
    }

    /// Root node index (for composite walks).
    pub(crate) const ROOT: u32 = 0;

    /// The tag of a plain set's strings.
    pub const MATCH: u8 = 1;

    /// Whether `node` completes one of the set's strings (tag [`Self::MATCH`]).
    #[inline]
    pub(crate) fn node_is_match(&self, node: u32) -> bool {
        self.nodes[node as usize].flags & Self::MATCH != 0
    }

    /// The OR of the tags of the strings ending at `node` (0: none).
    #[inline]
    pub(crate) fn node_flags(&self, node: u32) -> u8 {
        self.nodes[node as usize].flags
    }

    /// The outgoing edges of `node`, sorted by byte (for composite walks
    /// that step by whole characters, e.g. the typo edits).
    #[inline]
    pub(crate) fn edges(&self, node: u32) -> &[(u8, u32)] {
        let n = self.nodes[node as usize];
        &self.edges[n.edges_start as usize..(n.edges_start + n.edges_len) as usize]
    }

    #[inline]
    pub(crate) fn step(&self, node: u32, byte: u8) -> Option<u32> {
        let n = self.nodes[node as usize];
        let edges =
            &self.edges[n.edges_start as usize..(n.edges_start + n.edges_len) as usize];
        edges
            .binary_search_by_key(&byte, |&(b, _)| b)
            .ok()
            .map(|i| edges[i].1)
    }
}

impl Automaton for SetAutomaton {
    /// Current trie node; `None` is the dead state.
    type State = Option<u32>;

    fn start(&self) -> Option<u32> {
        Some(0)
    }

    fn is_match(&self, state: &Option<u32>) -> bool {
        state.is_some_and(|node| self.node_is_match(node))
    }

    fn accept(&self, state: &Option<u32>, byte: u8) -> Option<u32> {
        state.and_then(|node| {
            self.step(node, byte).or({
                if self.transparent_quotes && crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                    Some(node)
                } else {
                    None
                }
            })
        })
    }

    fn can_match(&self, state: &Option<u32>) -> bool {
        state.is_some()
    }

    fn will_always_match(&self, _state: &Option<u32>) -> bool {
        false
    }
}

pub mod explicit_terms {
//! A query over an explicit list of index terms (already expanded and
//! capped elsewhere, e.g. through the FM-index sidecar). Runs as the same
//! [`AutomatonWeight`] the walks use, over a [`SetAutomaton`] of the terms,
//! so the sink reports exactly these terms and it serves as a span slot.

use std::sync::Arc;

use tantivy::query::{AutomatonWeight, EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight};
use tantivy::schema::Field;

use crate::SetAutomaton;

/// "Any of these exact terms".
#[derive(Debug, Clone)]
pub struct ExactTermsQuery {
    field: Field,
    terms: Vec<Vec<u8>>,
    matched_terms_sink: Option<MatchedTermsSink>,
}

impl ExactTermsQuery {
    /// `terms`: index term bytes (UTF-8 of the normalized words).
    pub fn new(field: Field, terms: Vec<Vec<u8>>) -> ExactTermsQuery {
        ExactTermsQuery {
            field,
            terms,
            matched_terms_sink: None,
        }
    }

    /// Collects the terms present in the index into `sink` during the search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// The terms.
    pub fn terms(&self) -> &[Vec<u8>] {
        &self.terms
    }

    fn automaton_weight(&self) -> AutomatonWeight<SetAutomaton> {
        let automaton = SetAutomaton::from_bytes(self.terms.iter().map(|t| t.as_slice()));
        let mut weight = AutomatonWeight::new(self.field, automaton);
        if let Some(sink) = &self.matched_terms_sink {
            weight.set_matched_terms_sink(sink.clone());
        }
        weight
    }

    /// This list as a span slot.
    pub fn span_slot(&self) -> Arc<dyn SpanTermSource> {
        Arc::new(self.automaton_weight())
    }
}

impl Query for ExactTermsQuery {
    fn weight(&self, _enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(self.automaton_weight()))
    }
}
}
}

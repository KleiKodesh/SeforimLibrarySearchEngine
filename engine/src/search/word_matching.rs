//! Word matching: how one query word is matched against the index.
//!
//! - [`word_terms`]: a typed word into its index terms.
//! - [`ignore_nikud`]: nikud and te'amim ignored or kept.
//! - [`ignore_quotes`]: quote marks ignored inside words.
//! - [`spelling_variants`]: full and defective spelling (ktiv male / haser).
//! - [`word_variants`]: variant forms of a word (typos, prefixes, suffixes).
//! - [`divine_name_placeholders`]: placeholder spellings of the divine names.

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
        let normalised = plain.normalize(word).text;
        if wildcards && normalised.contains(['*', '?']) {
            // A wildcard keeps its typed marks on an index that keeps them
            // (the engine keeps the required ones, or drops them all when
            // nikud / te'amim matching is off).
            out.push(QueryTerm::Wildcard(if keep_marks { marked.normalize(word).text } else { normalised }));
        } else if grammar {
            out.push(QueryTerm::Grammar { word: normalised, prefixes, suffixes });
        } else {
            let searched = if keep_marks { marked.normalize(word) } else { plain.normalize(word) };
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
//! and every other mark free ([`crate::search::options_automaton`]).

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
        }
        weight.set_zero_width_chars(zero_width_chars(self.marked_terms));
        if let Some(rank) = &self.rank {
            weight.set_expansion_rank(rank.clone());
        }
        weight
    }

    /// The query weight of `automaton` (wrapped in [`MarkFree`] when asked).
    pub fn boxed<A>(&self, automaton: A) -> Box<dyn tantivy::query::Weight>
    where
        A: Automaton + Send + Sync + 'static,
        A::State: Clone,
    {
        if self.mark_free {
            Box::new(self.weight(MarkFree::new(automaton)))
        } else {
            Box::new(self.weight(automaton))
        }
    }

    /// The span slot of `automaton` (wrapped in [`MarkFree`] when asked).
    pub fn span<A>(&self, automaton: A) -> std::sync::Arc<dyn tantivy::query::SpanTermSource>
    where
        A: Automaton + Send + Sync + 'static,
        A::State: Clone,
    {
        if self.mark_free {
            std::sync::Arc::new(self.weight(MarkFree::new(automaton)))
        } else {
            std::sync::Arc::new(self.weight(automaton))
        }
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

/// Cap on כתיב מלא/חסר variants of one form (Otzaria `MAX_SPELLING_BRANCHES`).
pub const KTIV_VARIANTS_CAP: usize = 32;

/// The same cap when the variants fan through grammatical prefixes/suffixes or
/// Aramaic prefixes (Otzaria `MAX_GRAMMATICAL_SPELLING_BRANCHES`).
pub const KTIV_GRAMMATICAL_VARIANTS_CAP: usize = 16;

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

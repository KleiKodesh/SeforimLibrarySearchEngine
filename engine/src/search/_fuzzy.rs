//! Fuzzy (Levenshtein) query with FtsLib's expansion rules.
//!
//! The same Levenshtein DFA tantivy's `FuzzyTermQuery` uses, run through an
//! [`AutomatonWeight`] configured the FtsLib way: capped at
//! [`DEFAULT_MAX_EXPANDED_TERMS`] across all segments, closest (edit distance) first,
//! then shortest (the intra-word quote is zero-width, and the marks on an
//! index that keeps them, see [`crate::search::term_expansion::ignore_nikud::zero_width_chars`]), then most
//! frequent. With a [`MatchedTermsSink`]
//! attached the matched forms come back with the search.
//!
//! tantivy's own DFA wrapper cannot be built from outside the crate, so this
//! module carries its own (identical) one.

use std::sync::{Arc, OnceLock};

pub use levenshtein_automata::Distance;
use levenshtein_automata::{LevenshteinAutomatonBuilder, DFA};
use tantivy::query::{
    EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight,
};
use tantivy::schema::Field;
use tantivy_fst::Automaton;

use crate::search::term_expansion::ignore_quotes::QuoteFree;
use crate::search::term_expansion::options_automaton::DEFAULT_MAX_EXPANDED_TERMS;

/// A Levenshtein DFA as a tantivy automaton. With `transparent_quotes` the
/// canonical quote byte `"` is skipped (the state does not move), so an
/// indexed רש"י is as far from the word as רשי: FtsLib's terms carried no
/// quotes, and the ignore-gershayim option makes every other walk do the same.
pub struct LevenshteinDfa {
    dfa: DFA,
    transparent_quotes: bool,
    /// [`Self::distance`] skips the term's marks (an index that keeps marks;
    /// the walk itself runs the DFA inside [`MarkFree`]).
    transparent_marks: bool,
    /// The fewest edits a match takes: 1 for a vocalized fuzzy word (its
    /// exact form is matched with its typed marks by a word walk, see
    /// [`HebrewFuzzyQuery`]), else 0.
    min_distance: u8,
    /// Otzaria's `QuoteTransparent` rule (quotes not ignored): a term is as
    /// far as the closer of its form as written and its quote-free form (with
    /// at least one letter). The walk wraps the DFA in
    /// [`QuoteFree`](crate::search::term_expansion::ignore_quotes::QuoteFree) for the same rule.
    quote_free_terms: bool,
}

impl LevenshteinDfa {
    /// The edit distance of `term` from the query word (`AtLeast` for
    /// non-matches), quotes skipped when they are transparent, marks when
    /// the index keeps them (FtsLib's Levenshtein ran on mark-free terms).
    pub fn distance(&self, term: &[u8]) -> Distance {
        // (a quote is one ASCII byte: never part of a two-byte mark)
        let quoted = term.iter().any(|&b| crate::tokenizer::character_classifier::is_term_quote_byte(b));
        if !quoted || !(self.transparent_quotes || self.quote_free_terms) {
            // the common case, measured as the term is read (no mark-free copy)
            return self.eval_without_marks(term);
        }
        let unmarked;
        let term = if self.transparent_marks {
            unmarked = crate::search::term_expansion::ignore_nikud::strip_mark_bytes(term);
            unmarked.as_ref()
        } else {
            term
        };
        let quoted = term.iter().any(|&b| crate::tokenizer::character_classifier::is_term_quote_byte(b));
        if !quoted || !(self.transparent_quotes || self.quote_free_terms) {
            return self.dfa.eval(term);
        }
        let stripped: Vec<u8> = term.iter().copied().filter(|&b| !crate::tokenizer::character_classifier::is_term_quote_byte(b)).collect();
        if self.transparent_quotes {
            return self.dfa.eval(stripped);
        }
        // as written, or quote-free (an all-quote term has no quote-free form)
        let literal = self.dfa.eval(term);
        if stripped.is_empty() {
            return literal;
        }
        closer(literal, self.dfa.eval(stripped))
    }

    /// The DFA's distance of `term`, its marks skipped when the index keeps
    /// them: the same as [`DFA::eval`] on
    /// [`strip_mark_bytes`](crate::search::term_expansion::ignore_nikud::strip_mark_bytes)`(term)`.
    fn eval_without_marks(&self, term: &[u8]) -> Distance {
        if !self.transparent_marks {
            return self.dfa.eval(term);
        }
        let mut state = self.dfa.initial_state();
        let mut i = 0;
        while i < term.len() {
            if i + 1 < term.len() && crate::search::term_expansion::ignore_nikud::is_mark_char(term[i], term[i + 1]) {
                i += 2;
                continue;
            }
            state = self.dfa.transition(state, term[i]);
            i += 1;
        }
        self.dfa.distance(state)
    }

    /// The fewest edits a match takes (1: typo variants only).
    pub fn min_distance(&self) -> u8 {
        self.min_distance
    }
}

/// The closer of two distances (`Exact` before `AtLeast`).
fn closer(a: Distance, b: Distance) -> Distance {
    match (a, b) {
        (Distance::Exact(x), Distance::Exact(y)) => Distance::Exact(x.min(y)),
        (Distance::Exact(x), Distance::AtLeast(_)) | (Distance::AtLeast(_), Distance::Exact(x)) => Distance::Exact(x),
        (Distance::AtLeast(x), Distance::AtLeast(y)) => Distance::AtLeast(x.min(y)),
    }
}

impl Automaton for LevenshteinDfa {
    type State = u32;

    fn start(&self) -> Self::State {
        self.dfa.initial_state()
    }

    fn is_match(&self, state: &Self::State) -> bool {
        match self.dfa.distance(*state) {
            Distance::Exact(d) => d >= self.min_distance,
            Distance::AtLeast(_) => false,
        }
    }

    fn can_match(&self, state: &u32) -> bool {
        *state != levenshtein_automata::SINK_STATE
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        if self.transparent_quotes && crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
            return *state;
        }
        self.dfa.transition(*state, byte)
    }
}

/// One DFA shared by the walk (inside [`MarkFree`]) and the cap's rank.
struct SharedDfa(Arc<LevenshteinDfa>);

impl Automaton for SharedDfa {
    type State = u32;

    fn start(&self) -> u32 {
        self.0.start()
    }

    fn is_match(&self, state: &u32) -> bool {
        self.0.is_match(state)
    }

    fn can_match(&self, state: &u32) -> bool {
        self.0.can_match(state)
    }

    fn accept(&self, state: &u32, byte: u8) -> u32 {
        self.0.accept(state, byte)
    }
}

/// Fuzzy query for one word: every indexed term within `distance` edits
/// (insert, delete, substitute, and a swap of two adjacent letters as ONE
/// edit: Otzaria's `FuzzyTermQuery(.., true)`, FtsLib's `Levenshtein.Distance`).
///
/// A word that carries marks is a VOCALIZED fuzzy word (`match_nikud` /
/// `match_teamim` on an index that keeps marks; the marks left are the
/// required ones, see [`crate::search::term_expansion::options_automaton::required_marks_form`]): Otzaria's rule,
/// the typo variants match mark-free (marks never count as edits), and the
/// exact typed form needs its typed marks. This query then matches the typo
/// variants only (one edit or more, measured on the mark-free forms); the
/// exact form is the word walk with the typed marks required, ORed with it
/// in the same slot by the engine.
#[derive(Debug, Clone)]
pub struct HebrewFuzzyQuery {
    field: Field,
    word: String,
    distance: u8,
    matched_terms_sink: Option<MatchedTermsSink>,
    max_expansions: usize,
    /// The search's cancel flag: a cancelled search ends the dictionary walk.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The scope the cap counts terms in (see [`Self::set_term_scope`]).
    term_scope: Option<tantivy::query::TermScope>,
    ignore_quotes: bool,
    /// Index terms match as written or by their quote-free form (Otzaria's
    /// `QuoteTransparent`); off with `exact_quotes`. No effect with
    /// `ignore_quotes`, which already measures on quote-free forms.
    quote_free_terms: bool,
    /// The index keeps marks in its terms: they are read as zero width.
    marked_terms: bool,
}

/// FtsLib's `FuzzyExpander.MaxAllowedDistance`.
pub const MAX_FUZZY_DISTANCE: u8 = 3;

impl HebrewFuzzyQuery {
    /// `distance`: 0..=[`MAX_FUZZY_DISTANCE`] (clamped, as FtsLib's
    /// `ExpandFuzzy`; the query syntax gives 1 and up, 0 is Otzaria's
    /// distance-0 fuzzy word: the word itself, quotes as configured). The expansion is capped at
    /// [`DEFAULT_MAX_EXPANDED_TERMS`] across all segments, closest first.
    pub fn new(field: Field, word: impl Into<String>, distance: u8) -> HebrewFuzzyQuery {
        HebrewFuzzyQuery {
            field,
            word: word.into(),
            distance: distance.min(MAX_FUZZY_DISTANCE),
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
            ignore_quotes: false,
            quote_free_terms: false,
            marked_terms: false,
        }
    }

    /// The index keeps marks in its terms (`keep_marks`): distances are
    /// measured on the mark-free forms ([`MarkFree`]).
    pub fn set_marked_terms(&mut self, marked_terms: bool) {
        self.marked_terms = marked_terms;
    }

    /// Makes the quote transparent (התעלם מגרשיים): distances are measured
    /// on the quote-free forms, as FtsLib's quote-free terms were.
    pub fn set_ignore_quotes(&mut self, ignore: bool) {
        self.ignore_quotes = ignore;
    }

    /// True when the quote is transparent.
    pub fn ignore_quotes(&self) -> bool {
        self.ignore_quotes
    }

    /// Otzaria's quote rule for a word whose quotes are not ignored (the
    /// default unless `exact_quotes`): the word is measured as typed, quote
    /// included, against each index term as written OR without its quotes
    /// (Otzaria's `QuoteTransparent` around its fuzzy DFA), the closer wins.
    /// For a quote-free word this equals measuring on the quote-free terms.
    pub fn set_quote_free_terms(&mut self, on: bool) {
        self.quote_free_terms = on;
    }

    /// True when terms also match by their quote-free form.
    pub fn quote_free_terms(&self) -> bool {
        self.quote_free_terms && !self.ignore_quotes
    }

    /// Collects the indexed forms this query matches into `sink` during the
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

    /// The query word.
    pub fn word(&self) -> &str {
        &self.word
    }

    /// The (clamped) edit distance.
    pub fn distance_limit(&self) -> u8 {
        self.distance
    }

    /// The expansion cap.
    pub fn max_expansions(&self) -> usize {
        self.max_expansions
    }

    /// The Levenshtein DFA for this word (builder cached per distance, as
    /// in tantivy).
    pub fn automaton(&self) -> LevenshteinDfa {
        static BUILDERS: [OnceLock<LevenshteinAutomatonBuilder>; 4] =
            [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
        let builder = BUILDERS[self.distance as usize]
            .get_or_init(|| LevenshteinAutomatonBuilder::new(self.distance, true));
        let vocalized = self.is_vocalized();
        let word: String = self
            .word
            .chars()
            .filter(|&c| {
                !(self.ignore_quotes && crate::tokenizer::character_classifier::is_term_quote(c)) && !crate::tokenizer::character_classifier::is_term_mark(c)
            })
            .collect();
        LevenshteinDfa {
            dfa: builder.build_dfa(&word),
            transparent_quotes: self.ignore_quotes,
            transparent_marks: self.marked_terms,
            min_distance: u8::from(vocalized),
            quote_free_terms: self.quote_free_terms(),
        }
    }

    /// True for a vocalized fuzzy word (it carries required marks): only
    /// its typo variants match here (see [`HebrewFuzzyQuery`]).
    pub fn is_vocalized(&self) -> bool {
        self.word.chars().any(crate::tokenizer::character_classifier::is_term_mark)
    }

    /// The word without marks: the form the distances are measured from.
    pub fn mark_free_word(&self) -> String {
        crate::tokenizer::character_classifier::strip_term_marks(&self.word).into_owned()
    }

    /// The walk plan: the shared weight setup of every walk (sink, cap,
    /// pinned exact forms, cap across segments, zero-width chars, the
    /// mark-free wrap), ranked closest first by the edit distance.
    fn plan<'a>(&'a self, dfa: &Arc<LevenshteinDfa>, segments: Option<&'a [tantivy::SegmentReader]>) -> crate::search::term_expansion::ignore_nikud::WeightPlan<'a> {
        let dfa = dfa.clone();
        crate::search::term_expansion::ignore_nikud::WeightPlan {
            field: self.field,
            cancel: self.cancel.clone(),
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            scope: self.term_scope.clone(),
            segments,
            pinned: crate::search::term_expansion::ignore_nikud::exact_forms(&self.mark_free_word()),
            marked_terms: self.marked_terms,
            mark_free: self.marked_terms,
            rank: Some(Arc::new(move |key: &[u8]| match dfa.distance(key) {
                Distance::Exact(d) | Distance::AtLeast(d) => d as u32,
            })),
        }
    }

    /// This query as a slot of a [`SpanQuery`](tantivy::query::SpanQuery):
    /// "any word within the distance", with positions. Same cap, rank and
    /// sink as the plain query.
    pub fn span_slot(
        &self,
        searcher: &tantivy::Searcher,
    ) -> tantivy::Result<Arc<dyn SpanTermSource>> {
        let dfa = Arc::new(self.automaton());
        let walk = QuoteFree::new(SharedDfa(dfa.clone()), self.quote_free_terms());
        Ok(self.plan(&dfa, Some(searcher.segment_readers())).span(walk))
    }
}

impl Query for HebrewFuzzyQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let dfa = Arc::new(self.automaton());
        let walk = QuoteFree::new(SharedDfa(dfa.clone()), self.quote_free_terms());
        Ok(self.plan(&dfa, enable_scoring.searcher().map(|s| s.segment_readers())).boxed(walk))
    }
}

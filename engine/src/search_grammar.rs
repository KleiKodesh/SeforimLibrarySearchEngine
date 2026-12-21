//! A tantivy query for Hebrew grammar expansion (`%word`, `word%`, `%word%`).
//!
//! The candidate forms ([`crate::search_grammar_forms::build_candidates`]) are compiled
//! into a byte-trie automaton; tantivy's term-dictionary walk then visits only
//! branches spelling a candidate, so the index itself verifies which forms
//! exist — FtsLib's generate-then-verify, in one focused walk. Attach a
//! [`MatchedTermsSink`] to also receive the surviving forms with the results.

use tantivy::query::{EnableScoring, MatchedTermsSink, Query, Weight};
use tantivy::schema::Field;

use crate::search_grammar_forms::build_candidates;
use crate::search_term_set_automaton::SetAutomaton;

/// Matches every indexed form of a Hebrew base word under grammatical
/// prefix/suffix expansion (תחיליות/סופיות), per FtsLib's GrammarExpander.
#[derive(Debug, Clone)]
pub struct HebrewGrammarQuery {
    field: Field,
    word: String,
    expand_prefixes: bool,
    expand_suffixes: bool,
    matched_terms_sink: Option<MatchedTermsSink>,
    ignore_quotes: bool,
    /// The index keeps marks in its terms: they are read as zero width.
    marked_terms: bool,
    max_expansions: usize,
}

impl HebrewGrammarQuery {
    /// Makes the canonical quote transparent (התעלם מגרשיים): the word's own
    /// quotes are dropped and indexed terms match with or without them, as
    /// FtsLib's quote-free terms did.
    pub fn set_ignore_quotes(&mut self, ignore: bool) {
        self.ignore_quotes = ignore;
    }

    /// `word` is the normalized base word (no `%` markers).
    /// `expand_prefixes` ⇔ leading `%`, `expand_suffixes` ⇔ trailing `%`.
    /// The bare word itself always matches too.
    pub fn new(
        field: Field,
        word: impl Into<String>,
        expand_prefixes: bool,
        expand_suffixes: bool,
    ) -> HebrewGrammarQuery {
        HebrewGrammarQuery {
            field,
            word: word.into(),
            expand_prefixes,
            expand_suffixes,
            matched_terms_sink: None,
            ignore_quotes: false,
            marked_terms: false,
            max_expansions: crate::search_options_automaton::DEFAULT_MAX_EXPANDED_TERMS,
        }
    }

    /// Overrides the expansion cap (0 = uncapped).
    pub fn set_max_expansions(&mut self, cap: usize) {
        self.max_expansions = cap;
    }

    /// The index keeps marks in its terms (`keep_marks`): the forms then
    /// match whatever marks a term carries ([`crate::search_ignore_nikud::MarkFree`]).
    pub fn set_marked_terms(&mut self, marked_terms: bool) {
        self.marked_terms = marked_terms;
    }

    /// Collects the indexed forms this query matches into `sink` while the
    /// search runs.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }
}

impl HebrewGrammarQuery {
    /// This expansion as a span slot, capped across all segments.
    pub fn span_slot(
        &self,
        searcher: &tantivy::Searcher,
    ) -> tantivy::Result<std::sync::Arc<dyn tantivy::query::SpanTermSource>> {
        Ok(self.plan(Some(searcher.segment_readers())).span(self.automaton()))
    }

    fn plan<'s>(&'s self, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search_ignore_nikud::WeightPlan<'s> {
        crate::search_ignore_nikud::WeightPlan {
            field: self.field,
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            segments,
            pinned: crate::search_ignore_nikud::exact_forms(&self.word),
            marked_terms: self.marked_terms,
            mark_free: self.marked_terms,
            rank: None,
        }
    }

    fn automaton(&self) -> SetAutomaton {
        let word: String = if self.ignore_quotes {
            self.word.chars().filter(|&c| !crate::text_hebrew_chars::is_term_quote(c)).collect()
        } else {
            self.word.clone()
        };
        let candidates = build_candidates(&word, self.expand_prefixes, self.expand_suffixes);
        let mut automaton = SetAutomaton::from_strings(&candidates);
        if self.ignore_quotes {
            automaton = automaton.with_transparent_quotes();
        }
        automaton
    }
}

impl Query for HebrewGrammarQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(self.plan(enable_scoring.searcher().map(|s| s.segment_readers())).boxed(self.automaton()))
    }
}

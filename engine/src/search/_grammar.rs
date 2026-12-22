//! A tantivy query for Hebrew grammar expansion (`%word`, `word%`, `%word%`).
//!
//! The candidate forms ([`crate::search::_grammar::forms::build_candidates`]) are compiled
//! into a byte-trie automaton; tantivy's term-dictionary walk then visits only
//! branches spelling a candidate, so the index itself verifies which forms
//! exist — FtsLib's generate-then-verify, in one focused walk. Attach a
//! [`MatchedTermsSink`] to also receive the surviving forms with the results.

use tantivy::query::{EnableScoring, MatchedTermsSink, Query, Weight};
use tantivy::schema::Field;

use crate::search::_grammar::forms::build_candidates;
use crate::search::term_expansion::term_set_automaton::SetAutomaton;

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
    /// The search's cancel flag: a cancelled search ends the dictionary walk.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The scope the cap counts terms in (see [`Self::set_term_scope`]).
    term_scope: Option<tantivy::query::TermScope>,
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
            max_expansions: crate::search::term_expansion::options_automaton::DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
        }
    }

    /// Overrides the expansion cap (0 = uncapped).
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

    /// The index keeps marks in its terms (`keep_marks`): the forms then
    /// match whatever marks a term carries ([`crate::search::term_expansion::ignore_nikud::MarkFree`]).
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

    fn plan<'s>(&'s self, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search::term_expansion::ignore_nikud::WeightPlan<'s> {
        crate::search::term_expansion::ignore_nikud::WeightPlan {
            field: self.field,
            cancel: self.cancel.clone(),
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            scope: self.term_scope.clone(),
            segments,
            pinned: crate::search::term_expansion::ignore_nikud::exact_forms(&self.word),
            marked_terms: self.marked_terms,
            mark_free: self.marked_terms,
            rank: None,
        }
    }

    fn automaton(&self) -> SetAutomaton {
        let word: String = if self.ignore_quotes {
            self.word.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect()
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

pub mod forms {
//! Port of FtsLib `GrammarExpander.cs` (KitveiHakodesh, git HEAD) — candidate
//! generation only.
//!
//! FtsLib generates prefix/suffix candidate forms and verifies each with an
//! exact lookup against its term index. Here the candidates feed a byte-trie
//! automaton instead ([`crate::search::term_expansion::term_set_automaton::SetAutomaton`]), and the
//! verification is the FST walk itself: the term dictionary yields exactly the
//! candidates that exist in the index.
//!
//! Syntax (as parsed by FtsLib's QueryParser):
//!   `%word`  — prefix expansion only:  {prefix+word} ∪ {word}
//!   `word%`  — suffix expansion only:  {word+suffix} ∪ {word}
//!   `%word%` — full expansion: {prefix+word} ∪ {word+suffix} ∪
//!              {prefix+word+suffix} ∪ {word}

use std::collections::BTreeSet;

/// All valid stacked Hebrew grammatical prefixes (תחיליות), longest-first.
///
/// Sources: standard Biblical/Rabbinic Hebrew grammar.
///   Single: ו ב כ ל מ ש ה + ד for Aramaic; doubles, triples and quads as in
///   FtsLib. The definite article ה assimilates in speech but is written
///   separately in unvocalised text, so all ה-combinations are included.
pub const PREFIXES: [&str; 34] = [
    // quad
    "ולכש", "ומהש", "ובשה", // triple
    "ובש", "ולש", "וכש", "ומש", "ולכ", "ומה", "ושה", "ולה", "וכה", "מהש", "לכש",
    // double
    "וב", "וכ", "ול", "ומ", "וש", "וה", "מה", "שה", "לה", "כש", "מש", "לכ",
    // single
    "ד", "מ", "ש", "ה", "ו", "כ", "ל", "ב",
];

/// Pronominal, plural/gender, construct and verbal suffixes (סופיות),
/// longest-first (as in FtsLib).
pub const SUFFIXES: [&str; 32] = [
    // length 4 (bytes: 3 letters)
    "יכם", "יכן", "יהם", "יהן", // length 3
    "ימו", "ינו", "ותי", "ותם", "ותן", "יות", "כם", "כן", "הם", "הן", "תם", "תן",
    // length 2
    "ים", "ות", "ין", "ית", "ון", "יו", "יה", "יך", "יי", "תי", "נו", // length 1
    "י", "ך", "ו", "ה", "ת",
];

/// If the last character is a Hebrew sofit (final) letter, replaces it with
/// the corresponding regular form: ך→כ ם→מ ן→נ ף→פ ץ→צ. A suffix always
/// continues the word — e.g. זקן + ה = זקנה (not זקןה).
pub fn normalize_final_letter(word: &str) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    if let Some(last) = chars.last_mut() {
        let replacement = match *last {
            '\u{05DA}' => '\u{05DB}', // ך → כ
            '\u{05DD}' => '\u{05DE}', // ם → מ
            '\u{05DF}' => '\u{05E0}', // ן → נ
            '\u{05E3}' => '\u{05E4}', // ף → פ
            '\u{05E5}' => '\u{05E6}', // ץ → צ
            _ => return word.to_string(),
        };
        *last = replacement;
    }
    chars.into_iter().collect()
}

/// Generates all candidate forms. Always includes the bare word itself.
///
/// When appending suffixes, the word's final letter is normalised from its
/// sofit form to its regular form before concatenation (see
/// [`normalize_final_letter`]); prefix-only forms keep the original word.
pub fn build_candidates(
    word: &str,
    expand_prefixes: bool,
    expand_suffixes: bool,
) -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    if word.is_empty() {
        return candidates;
    }
    candidates.insert(word.to_string());

    // Stem used when appending suffixes.
    let stem = if expand_suffixes {
        normalize_final_letter(word)
    } else {
        word.to_string()
    };

    if expand_prefixes {
        for prefix in PREFIXES {
            candidates.insert(format!("{prefix}{word}"));
        }
    }
    if expand_suffixes {
        for suffix in SUFFIXES {
            candidates.insert(format!("{stem}{suffix}"));
        }
    }
    if expand_prefixes && expand_suffixes {
        for prefix in PREFIXES {
            for suffix in SUFFIXES {
                candidates.insert(format!("{prefix}{stem}{suffix}"));
            }
        }
    }

    candidates
}
}

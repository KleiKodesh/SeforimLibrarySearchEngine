//! The public search API: one [`SearchOptions`] object.
//!
//! The query is a list of words with their flags ([`SearchOptions::terms`],
//! appendix H): the library reads no query syntax, each app parses its own
//! into words + flags. Every word option is a plain field that applies to
//! every word, and a word's own flags override any of them for that word and
//! add alternative words for its slot: Otzaria's `wordOptions` /
//! `alternativeWords`. The engine builds the walks itself, one per word with
//! all its options; callers never pick walks or slot kinds.
//!
//! [`SearchOptions::to_request`] lowers it to the low-level
//! [`SearchRequest`] (kept for hosts that build slots themselves).
//!
//! Also holds the low-level request types: [`SearchRequest`], its slots
//! ([`GroupSpec`]) and their walk options ([`WalkOptionsSpec`], [`TypoModeSpec`],
//! [`KtivRulesSpec`]), [`ProximitySpec`] and [`ExcludeSpec`].

use crate::search::term_expansion::options_automaton::required_marks_form;
use crate::{QueryTerm, WordKind, DEFAULT_CONTEXT_WORDS};
use serde::{Deserialize, Serialize};

use crate::search::order::ResultsOrder;
use crate::search::searcher::PositionSet;
use crate::{Proximity, WalkOptions};
use crate::{Error, Result};

/// Otzaria's `LEXICAL_FUZZY_PHRASE_SLOP`: the words a quoted phrase of its
/// lexical fuzzy mode allows between neighbours.
pub(crate) const LEXICAL_FUZZY_PHRASE_SLOP: u32 = 1;

/// A search: its words with their flags and the options of every word.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    /// The words of the search with their flags (appendix H): no query
    /// syntax is read. Each entry is one typed word (its place = the index
    /// [`ProximitySpec`] gaps count by), AND-ed; its flags override the word
    /// options below. Words with `exclude` form the negative query.
    pub terms: Vec<WordSpec>,
    /// A line regex (a pattern crossing spaces, or with `^` / `$` / `\b`;
    /// Otzaria's user regex Line kind, decided by the app): the whole query,
    /// matched on each line's text over the library (see
    /// `SearchRequest::line_regex`); `terms` and the word options are unused.
    pub line_regex: Option<String>,

    // ── Word options: every word, unless the word's own flags override ──
    /// קידומות דקדוקיות.
    pub grammar_prefixes: bool,
    /// סיומות דקדוקיות.
    pub grammar_suffixes: bool,
    /// קידומות ארמיות.
    pub aramaic_prefixes: bool,
    /// סיומות ארמיות.
    pub aramaic_suffixes: bool,
    /// כתיב מלא/חסר.
    pub ktiv_male_haser: bool,
    /// Which rules `ktiv_male_haser` uses: Otzaria's (default) or FtsLib's
    /// `KetivExpander`. JSON `"otzaria"` / `"ftslib"`.
    pub ktiv_rules: KtivRulesSpec,
    /// חלק ממילה.
    pub part_of_word: bool,
    /// קידומות (any letters before).
    pub advanced_prefixes: bool,
    /// סיומות (any letters after).
    pub advanced_suffixes: bool,
    /// התעלם מגרשיים (also applies to wildcard / fuzzy / `%` words).
    pub ignore_quotes: bool,
    /// Index terms must match as written (off: also by their quote-free
    /// form; for a wildcard or `%` word quotes are then zero width).
    pub exact_quotes: bool,
    /// שגיאות כתיב, expanded per `typo_mode`.
    pub spelling_errors: bool,
    /// Otzaria's `match_nikud`: the nikud typed in a word is required on its
    /// letter, marks not typed are free; the search then sees only lines
    /// that carry a mark (Otzaria's vocalized field). Off: every mark is
    /// ignored. Needs an index built with `keep_marks`.
    pub match_nikud: bool,
    /// Otzaria's `match_taamim`: the same for te'amim.
    pub match_teamim: bool,
    pub typo_mode: TypoModeSpec,
    /// Limits. None = the walk's defaults: advanced prefixes 5 letters before
    /// a word of up to 3 letters, else 3; advanced suffixes 7 / 5; part of
    /// word 3 a side, 2 for a word of 4+ letters; grammatical prefixes the
    /// whole three-slot set. A host with windows by the root's length sends
    /// them per word.
    pub prefix_max_letters: Option<u32>,
    pub suffix_max_letters: Option<u32>,
    pub part_of_word_max_letters: Option<u32>,
    pub grammar_prefix_max_letters: Option<u32>,
    /// The most כתיב מלא/חסר variants of one form (the vav / yod rules,
    /// closest forms first). None = 32. Per word too.
    pub ktiv_max_variants: Option<u32>,
    /// [`TypoModeSpec::SampledList`]: the length of the sampled typo list.
    /// None = 128. Per word too.
    pub typo_list_max: Option<u32>,
    /// Part of word (or advanced prefixes and suffixes together) with no
    /// `part_of_word_max_letters`: the window is decided per core form of
    /// the word (each ktiv variant, typo root, ending swap) from that form's
    /// own letters, 3 a side for a form of up to 3 letters, else 2 (mixed
    /// sets keep each form to its own window). Off (default): one window
    /// for every form, from the typed word's letters.
    pub window_per_form: bool,

    // ── Query-level ──
    /// FtsLib's word distance: max words between the matched words. None = no limit.
    pub max_word_distance: Option<usize>,
    /// FtsLib: the words in query order.
    pub require_ordered: bool,
    /// Partial matching as a slot count: a line needs this many of the
    /// slots. None = all. `word_match` wins when set.
    pub min_groups: Option<usize>,
    /// Partial matching (Otzaria's wordMatchMode), counted by the engine
    /// over the slots it searches (see [`WordMatchSpec`]). None = `min_groups`.
    pub word_match: Option<WordMatchSpec>,
    /// Words of context per side of the snippet.
    pub context_words: usize,
    /// Otzaria's proximity (in order with per-pair gaps, or any order),
    /// given per TYPED word: `gaps[i]` is between typed words i and i+1,
    /// dropped words included; the engine cuts the dropped words out and
    /// merges the gaps around them (see `Slots::lower`). When set,
    /// `max_word_distance` / `require_ordered` are not used.
    pub proximity: Option<ProximitySpec>,
    /// The negative query's rules (Otzaria's negative query): its words are
    /// the `terms` with `exclude`; they take the word options above as their
    /// default and have their own flags. Their distance / order rule is
    /// their own (`ExcludeOptions`): none = anywhere in the line, whatever
    /// the positive query's rule.
    pub exclude: Option<ExcludeOptions>,
    /// Filtered search: only these book ids. None = every book.
    pub books: Option<Vec<u64>>,
    /// Whole phrases ORed with the query (Otzaria's acronym expansion).
    pub phrase_alternatives: Vec<PhraseOptions>,
    /// The order of the hits (Otzaria's `ResultsOrder`): `"catalog"`
    /// (default, costs nothing), `"relevance"` or `"generation"`.
    pub order: ResultsOrder,
    /// For `"generation"`: `[[book_id, generation_order], ...]` from the
    /// host (Otzaria's per-book `generationOrder`); books absent come last.
    pub book_generations: Vec<(u64, u32)>,
    /// For `"relevance"`: the base book ids (the host's `isBaseBook`), first
    /// within each tier (issue #6). Ignored by the other orders.
    pub base_books: Vec<u64>,
    /// For `"relevance"`: the scoring parameters (`tier_boosts`,
    /// `fuzzy_exact`, ...), each optional; unset = the default ranking.
    pub relevance_params: crate::search::order::RelevanceParams,
    /// Cross-line matching: a match may continue from the end of a line onto
    /// the start of the next line of the same book (see
    /// `SearchRequest::cross_line`). Off by default (FtsLib).
    pub cross_line: bool,
    /// Otzaria's SameSection scope for the query (see
    /// `SearchRequest::same_section`). Off by default.
    pub same_section: bool,
    /// Word-level descriptors (see `SearchRequest::word_windows`). Off by
    /// default (costs nothing).
    pub word_windows: bool,
    /// Resume (FtsLib's `afterPosition`): only lines at catalog positions
    /// strictly after this one (see `SearchRequest::after_position`).
    /// None = from the start.
    pub after_position: Option<u64>,
    /// The order identity the resume continues (see
    /// `SearchRequest::resume_stamp`): the first page's `order_stamp`.
    pub resume_stamp: Option<String>,
    /// The expansion cap: how many index terms one query word (walk,
    /// wildcard, fuzzy, `%`, regex word) may expand to, one cap across all
    /// segments, shortest first (the exact word typed always kept). Default
    /// 2000 (FtsLib's); 0 = uncapped. Hitting it sets the truncated flag.
    pub max_expanded_terms: usize,
    /// Otzaria's fuzzy mode with its magic dictionary loaded (see
    /// `SearchRequest::lexical_fuzzy`): the relevance score of its lexical
    /// fuzzy query. A quoted phrase then keeps each word's own slot (fuzzy,
    /// dictionary forms) instead of the literal word, in order, at most one
    /// word between neighbours (Otzaria's lexical fuzzy phrase); off, a
    /// quoted phrase is literal and adjacent.
    pub lexical_fuzzy: bool,
    /// Filtered search by catalog position: inclusive `[first, last]`
    /// ranges (see `SearchRequest::position_ranges`). None = every position.
    pub position_ranges: Option<Vec<(u64, u64)>>,
    /// Filtered search by lines of a book (an in-book search): inclusive
    /// `(book_id, first_line, last_line)` ranges, a line counted from 0 in
    /// its book's position order (a library book: seforim.db's `lineIndex`;
    /// a user document: its line). The index resolves them into position
    /// ranges over itself and its attached peers before the search
    /// ([`crate::LineIndex::search_options`] and the other `*_options`
    /// calls), so `max_hits` and paging count only lines in range. ANDed
    /// with `books` and `position_ranges`; a book with no live line, or an
    /// empty list, gives no hits. None = no line filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_ranges: Option<Vec<(u64, u64, u64)>>,
    /// Catalog positions the caller already holds (see
    /// `SearchRequest::skip_positions`). None = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_positions: Option<crate::search::searcher::PositionSet>,
    /// Decline instead of truncating (see `SearchRequest::decline_over_cap`).
    pub decline_over_cap: bool,
    /// The expansion cap counts only terms found in the book filter /
    /// position ranges (see `SearchRequest::cap_in_scope`, NE-013).
    pub cap_in_scope: bool,
    /// FtsLib's substring query (`FindSubstringCandidates`, issue G-K1):
    /// every positive word of `terms` is cut into terms by the indexer's
    /// own tokenizer and each term becomes one slot of EVERY dictionary term
    /// containing it (no affix budget); all slots required, in any order and
    /// distance, on one line. A word with no indexable term declines the
    /// search. The word options, distance, order, negative query, phrase
    /// alternatives and word kinds do not apply. The hits are a superset:
    /// the host confirms the exact substring on the text.
    pub substring: bool,
    /// Which indexes the search reads (issue #44): the library, the
    /// attached peers, or both (default; this index alone when no
    /// peer is attached).
    pub sources: crate::index::lines::Sources,
    /// Each hit carries its BM25 score over the union's global statistics (see
    /// `SearchRequest::with_scores`); the order stays the requested one.
    pub with_scores: bool,
    /// A plain word that is a divine name in one spelling also searches its
    /// other spellings (issue #39). Default on; off: the word as typed only.
    pub divine_name_spellings: bool,
    /// A positive word's alternative of several words (Otzaria's
    /// alternativeWords, e.g. a word whose alternative is a two-word name) is
    /// searched as a phrase in the word's place: its words adjacent and in
    /// order where the word would stand (NE-019). Off (default): each of its
    /// words joins the word's slot on its own. On, the query runs as itself
    /// (the multi-word alternatives left out) ORed with one variant per
    /// choice of such alternatives (each a phrase alternative with its own
    /// gaps, `SearchRequest::phrase_alternative_gaps`, at most 64). It takes
    /// a query of one word or an in-order proximity (Otzaria's distance in
    /// order, its custom spacing, a quoted phrase); any-order, partial,
    /// same-section and FtsLib distance queries are refused. Unmarked
    /// alternatives and negative words are not affected.
    pub alternatives_as_phrases: bool,
    /// See `SearchRequest::bm25_relevance` (old wire name `otzaria_relevance`).
    #[serde(alias = "otzaria_relevance")]
    pub bm25_relevance: bool,
    /// The most hits the search keeps, in the order they are delivered: the
    /// hit that would be one more ends the search there, with
    /// [`SearchResult::truncated`](crate::SearchResult::truncated) (hits
    /// decided by the texts count as the host's count reaches them). Never a
    /// selection of the best ones. None (default) = every hit.
    pub max_hits: Option<u64>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            terms: Vec::new(),
            line_regex: None,
            grammar_prefixes: false,
            grammar_suffixes: false,
            aramaic_prefixes: false,
            aramaic_suffixes: false,
            ktiv_male_haser: false,
            ktiv_rules: KtivRulesSpec::default(),
            part_of_word: false,
            advanced_prefixes: false,
            advanced_suffixes: false,
            ignore_quotes: false,
            exact_quotes: false,
            spelling_errors: false,
            match_nikud: false,
            match_teamim: false,
            typo_mode: TypoModeSpec::default(),
            prefix_max_letters: None,
            suffix_max_letters: None,
            part_of_word_max_letters: None,
            grammar_prefix_max_letters: None,
            ktiv_max_variants: None,
            typo_list_max: None,
            window_per_form: false,
            max_word_distance: None,
            require_ordered: false,
            min_groups: None,
            word_match: None,
            context_words: DEFAULT_CONTEXT_WORDS,
            proximity: None,
            exclude: None,
            books: None,
            phrase_alternatives: Vec::new(),
            order: ResultsOrder::Catalog,
            book_generations: Vec::new(),
            base_books: Vec::new(),
            relevance_params: Default::default(),
            cross_line: false,
            same_section: false,
            word_windows: false,
            after_position: None,
            resume_stamp: None,
            max_expanded_terms: crate::DEFAULT_MAX_EXPANDED_TERMS,
            lexical_fuzzy: false,
            position_ranges: None,
            line_ranges: None,
            skip_positions: None,
            decline_over_cap: false,
            cap_in_scope: false,
            bm25_relevance: false,
            max_hits: None,
            substring: false,
            sources: Default::default(),
            with_scores: false,
            divine_name_spellings: true,
            alternatives_as_phrases: false,
        }
    }
}

/// One word's overrides: the same fields as [`SearchOptions`]' word options,
/// each None = inherit the global value, plus alternative words for the slot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WordOptions {
    pub grammar_prefixes: Option<bool>,
    pub grammar_suffixes: Option<bool>,
    pub aramaic_prefixes: Option<bool>,
    pub aramaic_suffixes: Option<bool>,
    pub ktiv_male_haser: Option<bool>,
    pub ktiv_rules: Option<KtivRulesSpec>,
    pub part_of_word: Option<bool>,
    pub advanced_prefixes: Option<bool>,
    pub advanced_suffixes: Option<bool>,
    pub ignore_quotes: Option<bool>,
    pub exact_quotes: Option<bool>,
    pub spelling_errors: Option<bool>,
    pub match_nikud: Option<bool>,
    pub match_teamim: Option<bool>,
    pub typo_mode: Option<TypoModeSpec>,
    pub prefix_max_letters: Option<u32>,
    pub suffix_max_letters: Option<u32>,
    pub part_of_word_max_letters: Option<u32>,
    pub grammar_prefix_max_letters: Option<u32>,
    pub ktiv_max_variants: Option<u32>,
    pub typo_list_max: Option<u32>,
    /// Extra words for this word's slot (Otzaria's alternativeWords),
    /// searched with this word's options. A string is a plain word (no
    /// syntax read; the word rule may cut it into sub-words); a [`WordSpec`]
    /// object takes this word's options with its own overrides and its own
    /// kind (wildcard, `%`, regex, fuzzy distance: never inherited).
    pub alternatives: Vec<WordForm>,
    /// Extra words searched as `alternatives` but never marked in the
    /// snippet, unless a marked word of the search matched the same term
    /// (Otzaria's dictionary forms of a blacklisted lemma: searched, not
    /// highlighted).
    pub unmarked_alternatives: Vec<WordForm>,
    /// The word's dictionary forms (Otzaria's MagicDictionary recall forms,
    /// read by the host): each an exact word in the word's slot (its
    /// spelling with quotes inserted included, as Otzaria's spelling
    /// terms), scored in Otzaria's lexical tier under relevance order.
    pub lexical_forms: Vec<WordForm>,
    /// Dictionary forms of a blacklisted lemma: as `lexical_forms`, but not
    /// marked (see `unmarked_alternatives`).
    pub unmarked_lexical_forms: Vec<WordForm>,
    /// This word's own expansion cap (its walk / wildcard / fuzzy terms),
    /// instead of the request's `max_expanded_terms` (0 = uncapped). Its
    /// alternatives take it too, unless a word alternative sets its own.
    pub max_expanded_terms: Option<usize>,
    /// This word (and its alternatives) as a fuzzy word at this edit
    /// distance (Otzaria's smart fuzzy query, `build_smart_fuzzy_query`);
    /// above 3 it searches at 3 (the fuzzy walk's limit), a host with a
    /// lower limit clamps it.
    /// Distance 0 is Otzaria's distance-0 fuzzy word: the word itself,
    /// quotes zero-width, or its quote-free form; no spelling variants. None:
    /// the word as typed (its own `~N`, if any).
    pub fuzzy_distance: Option<u8>,

    // ── Word kind and role (appendix H) ──
    /// A `*` / `?` pattern searched instead of the word's text (FtsLib's
    /// wildcard): a sub-word holding `*` / `?` is a wildcard, the others
    /// literals. A wildcard sub-word reads the quote, nikud / te'amim and ktiv options (and the
    /// cap); a literal sub-word all of them.
    pub wildcard: Option<String>,
    /// FtsLib's grammar tables (`%word` / `word%`).
    pub ftslib_grammar: Option<FtsLibGrammar>,
    /// One word's regex (Otzaria's user regex, word kind), without slashes.
    pub regex: Option<String>,
    /// The word is a negative word: lines holding it are dropped. It keeps
    /// its own flags; the search's `exclude` distance / phrase / same-section
    /// fields still apply to the negative words.
    pub exclude: Option<bool>,
    /// Phrase group id: the words with the same id are one quoted phrase
    /// (Otzaria's quoted phrase: searched as written, adjacent, in order).
    /// On negative words: outside the same-section scope, all the negative
    /// words must form that one phrase, and only the lines holding it as
    /// typed are dropped (any other mix is refused); with the same-section
    /// scope see `ExcludeOptions::same_section_adjacent`.
    pub phrase: Option<u32>,
    /// Up to N words between this word and the next one, in typed order (0 =
    /// adjacent). When any word sets it the words keep their typed order and
    /// a pair without it has no word limit ([`ProximitySpec::NO_LIMIT`]).
    /// Not with `proximity`; not on the last positive word or a negative word.
    pub gap_to_next: Option<u32>,
}

/// FtsLib's grammar tables for one word: prefixes (`%word`) and / or
/// suffixes (`word%`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FtsLibGrammar {
    pub prefixes: bool,
    pub suffixes: bool,
}

/// One word of [`SearchOptions::terms`]: its text and its flags.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WordSpec {
    pub text: String,
    #[serde(flatten)]
    pub options: WordOptions,
}

impl WordSpec {
    /// A word with no flags.
    pub fn new(text: impl Into<String>) -> Self {
        WordSpec { text: text.into(), options: WordOptions::default() }
    }
}

/// An alternative word or dictionary form: a string, or a word with its own
/// flags (JSON: `"word"` or `{"text": "word", ...}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WordForm {
    Text(String),
    Word(Box<WordSpec>),
}

impl From<&str> for WordForm {
    fn from(s: &str) -> Self {
        WordForm::Text(s.to_string())
    }
}

impl From<String> for WordForm {
    fn from(s: String) -> Self {
        WordForm::Text(s)
    }
}

impl From<&String> for WordForm {
    fn from(s: &String) -> Self {
        WordForm::Text(s.clone())
    }
}

impl From<WordSpec> for WordForm {
    fn from(w: WordSpec) -> Self {
        WordForm::Word(Box::new(w))
    }
}

/// The negative query's rules (Otzaria's negativeQuery). Its words are the
/// search's `terms` with `exclude`. Options are per word: a negative word is
/// a word like any other, with the global word options of [`SearchOptions`]
/// as its default and its own flags and alternatives (Otzaria's
/// negativeSearchOptions / negativeAlternativeWords).
/// There is no separate global option set for the negative query: a host
/// with one (Otzaria's negativeGlobalSearchOptions) writes it onto every
/// negative word.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExcludeOptions {
    /// Whole phrases ORed with the negative query (Otzaria's acronym
    /// expansion of the negative words): a line carrying any of them, as
    /// a phrase, is dropped too.
    pub phrase_alternatives: Vec<PhraseOptions>,
    /// FtsLib's distance / order fields for the negative words. Nothing is
    /// taken from the positive query: with no rule here (these, nor
    /// `proximity`) the negative words count anywhere in the line.
    pub max_word_distance: Option<usize>,
    pub require_ordered: bool,
    /// Per negative word, as [`SearchOptions::proximity`]. None (with no
    /// `max_word_distance` / `require_ordered`) = no rule: a line holding
    /// every negative word anywhere is dropped. A host whose negative query
    /// shares the positive distance sends it here.
    pub proximity: Option<ProximitySpec>,
    /// Otzaria's SameSection negative scope: a section holding every
    /// negative word is dropped whole (see `ExcludeSpec::same_section`).
    pub same_section: bool,
    /// With `same_section` (NE-009): a quoted phrase among the negative words
    /// (words sharing a `phrase` id) and each phrase alternative counts only
    /// where its words are adjacent and in order, so a section holding its
    /// words apart is not dropped. Needs an index with positions. Off
    /// (default): each of their words anywhere in the section.
    pub same_section_adjacent: bool,
}

/// A whole-phrase alternative: its words adjacent, in order, all required,
/// matched as written (plus the quote option and each word's own flags).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PhraseOptions {
    pub terms: Vec<WordSpec>,
    pub ignore_quotes: bool,
}

impl SearchOptions {
    /// The global word options as walk options.
    fn global(&self) -> WalkOptionsSpec {
        WalkOptionsSpec {
            grammar_prefixes: self.grammar_prefixes,
            grammar_suffixes: self.grammar_suffixes,
            aramaic_prefixes: self.aramaic_prefixes,
            aramaic_suffixes: self.aramaic_suffixes,
            ktiv_male_haser: self.ktiv_male_haser,
            ktiv_rules: self.ktiv_rules,
            part_of_word: self.part_of_word,
            advanced_prefixes: self.advanced_prefixes,
            advanced_suffixes: self.advanced_suffixes,
            ignore_quotes: self.ignore_quotes,
            exact_quotes: self.exact_quotes,
            spelling_errors: self.spelling_errors,
            typo_mode: self.typo_mode,
            phrase_word: false,
            no_divine_names: !self.divine_name_spellings,
            match_nikud: self.match_nikud,
            match_teamim: self.match_teamim,
            prefix_max_letters: self.prefix_max_letters,
            suffix_max_letters: self.suffix_max_letters,
            part_of_word_max_letters: self.part_of_word_max_letters,
            grammar_prefix_max_letters: self.grammar_prefix_max_letters,
            ktiv_max_variants: self.ktiv_max_variants,
            typo_list_max: self.typo_list_max,
            window_per_form: self.window_per_form,
        }
    }

    /// Lowers to the low-level request. `keep_marks`: the index keeps
    /// nikud / te'amim, so plain words keep the marks typed (the walk drops
    /// those of a class not matched). Errors when a proximity's `gaps` does
    /// not have one entry per consecutive pair of typed words.
    ///
    /// Vocalized mode (Otzaria's `voc_mode`): `match_nikud` / `match_teamim`
    /// on globally or for any word makes the whole search see only lines
    /// that carry a mark (`SearchRequest::vocalized`); the negative query is
    /// vocalized when the global flags are on (Otzaria passes the global
    /// flags to both builds).
    pub fn to_request(&self, keep_marks: bool) -> Result<SearchRequest> {
        let (options, regexes) = self.terms_options()?;
        let mut request = options.to_request_inner(keep_marks, &regexes)?;
        request.sources = self.sources;
        request.with_scores = self.with_scores;
        request.max_hits = self.max_hits;
        Ok(request)
    }

    /// The positive words of `terms` (those without `exclude`).
    fn positive_terms(&self) -> Vec<&WordSpec> {
        self.terms.iter().filter(|t| t.options.exclude != Some(true)).collect()
    }

    /// The negative words of `terms`.
    fn negative_terms(&self) -> Vec<&WordSpec> {
        self.terms.iter().filter(|t| t.options.exclude == Some(true)).collect()
    }

    /// `self` (with `terms`) checked, its `gap_to_next` flags as a
    /// `proximity` and an `exclude` set when a word is negative; with its
    /// words' regexes, each compiled once (checked here, searched with).
    fn terms_options(&self) -> Result<(SearchOptions, RegexWords)> {
        let invalid = |m: String| Error::Tantivy(tantivy::TantivyError::InvalidArgument(m));
        fn regexes<'w>(w: &'w WordSpec, out: &mut Vec<&'w str>) {
            out.extend(w.options.regex.as_deref());
            for f in w.options.alternatives.iter().chain(&w.options.unmarked_alternatives) {
                if let WordForm::Word(spec) = f {
                    regexes(spec, out);
                }
            }
        }
        let mut patterns = Vec::new();
        for t in &self.terms {
            regexes(t, &mut patterns);
        }
        let mut regexes = RegexWords::new();
        for p in patterns {
            if !regexes.contains_key(p) {
                regexes.insert(p.to_string(), word_regex(p)?);
            }
        }
        if self.terms.iter().any(|t| t.options.regex.is_some() && t.options.phrase.is_some()) {
            return Err(invalid("a `regex` word cannot be part of a `phrase` (a phrase's words are literal)".into()));
        }
        let positive = self.positive_terms();
        let negative = self.negative_terms();
        if negative.iter().any(|t| t.options.gap_to_next.is_some()) {
            return Err(invalid("a negative word takes no `gap_to_next`".into()));
        }
        let mut out = self.clone();
        if positive.iter().any(|t| t.options.gap_to_next.is_some()) {
            if self.proximity.is_some() {
                return Err(invalid("set `proximity` or `gap_to_next`, not both".into()));
            }
            if positive.last().is_some_and(|t| t.options.gap_to_next.is_some()) {
                return Err(invalid("the last word takes no `gap_to_next`".into()));
            }
            let gaps: Vec<u32> = positive[..positive.len() - 1]
                .iter()
                .map(|t| t.options.gap_to_next.unwrap_or(ProximitySpec::NO_LIMIT))
                .collect();
            out.proximity = Some(ProximitySpec::Ordered { gaps });
        }
        if !negative.is_empty() && out.exclude.is_none() {
            out.exclude = Some(ExcludeOptions::default());
        }
        Ok((out, regexes))
    }

    /// The quoted phrases of `terms`' positive words: by `phrase` id, in the
    /// order each id first appears, as positive-word indexes.
    fn term_phrases(&self) -> Vec<Vec<usize>> {
        let mut ids: Vec<u32> = Vec::new();
        let mut out: Vec<Vec<usize>> = Vec::new();
        for (i, t) in self.positive_terms().iter().enumerate() {
            if let Some(id) = t.options.phrase {
                match ids.iter().position(|&x| x == id) {
                    Some(k) => out[k].push(i),
                    None => {
                        ids.push(id);
                        out.push(vec![i]);
                    }
                }
            }
        }
        out
    }

    fn to_request_inner(&self, keep_marks: bool, regexes: &RegexWords) -> Result<SearchRequest> {
        if let Some(pattern) = &self.line_regex {
            // the whole query is the line pattern: no word options (see `SearchRequest::line_regex`)
            return Ok(SearchRequest {
                line_regex: Some(pattern.clone()),
                order: self.order,
                book_generations: self.book_generations.clone(),
                sources: self.sources,
                context_words: self.context_words,
                books: self.books.clone(),
                position_ranges: self.position_ranges.clone(),
                skip_positions: self.skip_positions.clone(),
                after_position: self.after_position,
                resume_stamp: self.resume_stamp.clone(),
                max_expanded_terms: self.max_expanded_terms,
                ..Default::default()
            });
        }
        // FtsLib's substring query: one slot per indexer term of every word.
        if self.substring {
            let _ = keep_marks; // a fragment's marks are stripped (the sidecar's text is mark-free)
            let mut groups = Vec::new();
            let texts: Vec<&str> = self.positive_terms().iter().flat_map(|t| t.text.split_whitespace()).collect();
            for word in texts {
                let mut fragments = Vec::new();
                crate::tokenizer::html_tokenizer::scan(word, |term, span| {
                    if crate::tokenizer::character_classifier::is_indexable_len(span.term_bytes) {
                        fragments.push(term.to_string());
                    }
                });
                if fragments.is_empty() {
                    // no indexable term: the search is declined (FtsLib's null)
                    fragments.push(String::new());
                }
                groups.extend(fragments.into_iter().map(|fragment| GroupSpec::Substring { fragment }));
            }
            if groups.is_empty() {
                groups.push(GroupSpec::Substring { fragment: String::new() });
            }
            return Ok(SearchRequest {
                groups,
                context_words: self.context_words,
                books: self.books.clone(),
                position_ranges: self.position_ranges.clone(),
                skip_positions: self.skip_positions.clone(),
                decline_over_cap: self.decline_over_cap,
                cap_in_scope: self.cap_in_scope,
                bm25_relevance: self.bm25_relevance,
                word_windows: self.word_windows,
                after_position: self.after_position,
                resume_stamp: self.resume_stamp.clone(),
                max_expanded_terms: self.max_expanded_terms,
                ..Default::default()
            });
        }
        let global = self.global();
        let global_vocalized = global.match_nikud || global.match_teamim;
        let positive = self.positive_terms();
        let vocalized = global_vocalized
            || positive.iter().any(|t| t.options.match_nikud == Some(true) || t.options.match_teamim == Some(true));
        // Quoted phrases (the words' `phrase` ids, Otzaria's quoted phrase):
        // their words are searched as written. In Otzaria's lexical fuzzy
        // mode (`lexical_fuzzy`) a quoted word keeps its own slot (fuzzy,
        // dictionary forms) and the phrase allows one word between
        // neighbours (its `lexical_fuzzy_phrase_query`, slop 1).
        let quoted = self.term_phrases();
        let fuzzy_phrases = self.lexical_fuzzy;
        let phrase_gap: u32 = if fuzzy_phrases { LEXICAL_FUZZY_PHRASE_SLOP } else { 0 };
        let literal: Vec<usize> = if fuzzy_phrases { Vec::new() } else { quoted.iter().flatten().copied().collect() };
        let mut words = typed_from_specs(&positive, global, keep_marks, regexes);
        // NE-019: multi-word alternatives leave their slots and become phrase variants
        let phrase_alts = if self.alternatives_as_phrases { take_phrase_alternatives(&mut words, &literal)? } else { Vec::new() };
        let base_words = if phrase_alts.iter().any(|a| !a.is_empty()) { words.clone() } else { Vec::new() };
        let main = lower_words(words, keep_marks, &literal);
        // One phrase holding every word that searches: Otzaria's literal
        // phrase search (`searchLiteralPhrase`, adjacent lines included):
        // the words adjacent and in order, the user's distance, order and
        // partial matching replaced by it, and the match may cross a line.
        // (a quoted span with no word that searches does not count)
        let searching: Vec<&Vec<usize>> =
            quoted.iter().filter(|p| p.iter().any(|&i| main.typed.get(i).is_some_and(|t| t.is_some()))).collect();
        let whole_phrase = searching.len() == 1
            && main.typed.iter().enumerate().all(|(i, t)| t.is_none() || searching[0].contains(&i))
            && main.typed.iter().any(|t| t.is_some());
        if whole_phrase {
            let typed = main.typed.len();
            let adjacent = ProximitySpec::Ordered { gaps: vec![phrase_gap; typed.saturating_sub(1)] };
            let groups = main.searched_groups();
            let proximity = if groups.len() > 1 { Some(main.lower(&adjacent)?) } else { None };
            let mut request = self.lower_rest(keep_marks, global, vocalized, regexes)?;
            request.groups = groups;
            request.proximity = proximity;
            // Otzaria's lexical fuzzy phrase is per line
            request.cross_line = !fuzzy_phrases;
            request.same_section = false;
            self.add_phrase_variants(&mut request, &base_words, &phrase_alts, keep_marks, &literal, Some(&adjacent))?;
            return Ok(request);
        }
        // Otherwise each phrase of two or more slots is required on its own
        // (Otzaria's smart search: the query AND every literal phrase).
        // Lexical fuzzy mode: each pair of slots of two typed words may have
        // one word between them (sub-words of one typed word stay adjacent).
        let (required_phrases, required_gaps): (Vec<Vec<GroupSpec>>, Vec<Vec<u32>>) = quoted
            .iter()
            .map(|p| {
                let mut ids: Vec<usize> = Vec::new();
                let mut gaps: Vec<u32> = Vec::new();
                // a typed word the engine drops still takes its position
                let mut dropped = 0u32;
                for &i in p {
                    if let Some(Some((first, last))) = main.typed.get(i) {
                        let mut new_word = true;
                        for g in *first..=*last {
                            if !ids.contains(&g) {
                                if !ids.is_empty() {
                                    gaps.push(if new_word { phrase_gap + dropped } else { 0 });
                                }
                                ids.push(g);
                                new_word = false;
                                dropped = 0;
                            }
                        }
                    } else if !ids.is_empty() {
                        dropped += 1;
                    }
                }
                (ids.into_iter().map(|g| main.groups[g].clone()).collect::<Vec<GroupSpec>>(), gaps)
            })
            .filter(|(p, _)| p.len() > 1)
            .unzip();
        // literal phrases keep the default (adjacent): no gaps sent
        let required_gaps = if fuzzy_phrases { required_gaps } else { Vec::new() };
        // With a proximity rule the too long words leave the query and keep
        // their positions in the rule; without, they stay as skipped slots
        // that count toward word distance (FtsLib's originalGroupCount).
        // A partial mode (Otzaria's wordMatchMode other than all) is its own
        // rule: Otzaria's `scoped_words_query` counts each distinct word once
        // and applies no distance or order, even when it needs every word
        // (so it never falls back to the ordered query). Identical slots
        // (a word typed twice with the same options) merge into one.
        if let Some(m) = self.word_match.filter(|m| *m != WordMatchSpec::All) {
            if phrase_alts.iter().any(|a| !a.is_empty()) {
                return Err(Error::Unsupported("alternatives_as_phrases: not with partial matching (word_match)".into()));
            }
            let mut seen = std::collections::HashSet::new();
            let groups: Vec<GroupSpec> = main
                .searched_groups()
                .into_iter()
                .filter(|g| seen.insert(serde_json::to_string(g).unwrap_or_default()))
                .collect();
            let mut request = self.lower_rest(keep_marks, global, vocalized, regexes)?;
            request.min_groups = m.min_groups(groups.len());
            request.groups = groups;
            request.required_phrases = required_phrases;
            request.required_phrase_gaps = required_gaps;
            return Ok(request);
        }
        let (groups, proximity) = match &self.proximity {
            Some(p) => (main.searched_groups(), Some(main.lower(p)?)),
            None => (main.groups.clone(), None),
        };
        let mut request = self.lower_rest(keep_marks, global, vocalized, regexes)?;
        request.groups = groups;
        request.max_word_distance = self.max_word_distance;
        request.require_ordered = self.require_ordered;
        request.min_groups = if self.word_match.is_some() { None } else { self.min_groups };
        request.proximity = proximity;
        request.required_phrases = required_phrases;
        request.required_phrase_gaps = required_gaps;
        self.add_phrase_variants(&mut request, &base_words, &phrase_alts, keep_marks, &literal, self.proximity.as_ref())?;
        Ok(request)
    }

    /// NE-019 (`alternatives_as_phrases`): ORs into `request` one variant of
    /// the query per choice of multi-word alternatives (`alts[i]`: typed word
    /// i's, each lowered as the word's sub-words): the word's place taken by
    /// the alternative's words, adjacent and in order, the rest of the query
    /// as typed (`base`), under the typed rule `rule` lowered onto the
    /// variant's slots (in order only). Each variant is a phrase alternative
    /// with its own gaps.
    fn add_phrase_variants(
        &self,
        request: &mut SearchRequest,
        base: &[Typed],
        alts: &[Vec<Typed>],
        keep_marks: bool,
        literal: &[usize],
        rule: Option<&ProximitySpec>,
    ) -> Result<()> {
        if !alts.iter().any(|a| !a.is_empty()) {
            return Ok(());
        }
        let refuse = |why: &str| Err(Error::Unsupported(format!("alternatives_as_phrases: {why}")));
        if self.same_section {
            return refuse("not with same_section");
        }
        if self.min_groups.is_some_and(|m| m < request.groups.len()) {
            return refuse("not with partial matching (min_groups)");
        }
        if rule.is_none() {
            // no rule: only a query of one word (the phrase stands alone)
            let searching = lower_words(base.to_vec(), keep_marks, literal).typed.iter().filter(|t| t.is_some()).count();
            if searching > 1 {
                return refuse("a query of several words needs an in-order proximity (any order, partial and FtsLib distance queries are not supported)");
            }
        }
        // every choice: per word, itself or one of its phrases
        let mut combos: Vec<Vec<Option<usize>>> = vec![Vec::new()];
        for a in alts {
            let mut next = Vec::with_capacity(combos.len() * (a.len() + 1));
            for c in &combos {
                for k in std::iter::once(None).chain((0..a.len()).map(Some)) {
                    let mut c = c.clone();
                    c.push(k);
                    next.push(c);
                }
            }
            combos = next;
            if combos.len() > MAX_PHRASE_VARIANTS + 1 {
                return refuse(&format!("more than {MAX_PHRASE_VARIANTS} variants"));
            }
        }
        request.phrase_alternative_gaps.resize(request.phrase_alternatives.len(), Vec::new());
        for c in combos.into_iter().filter(|c| c.iter().any(Option::is_some)) {
            let words: Vec<Typed> = base
                .iter()
                .zip(&c)
                .enumerate()
                .map(|(i, (w, choice))| match choice {
                    Some(k) => alts[i][*k].clone(),
                    None => w.clone(),
                })
                .collect();
            let slots = lower_words(words, keep_marks, literal);
            let (groups, gaps) = match rule {
                Some(p) => match slots.lower(p)? {
                    ProximitySpec::Ordered { gaps } => (slots.searched_groups(), gaps),
                    _ => return refuse("an any-order proximity is not supported"),
                },
                None => {
                    let n = slots.groups.len();
                    (slots.groups, vec![0; n.saturating_sub(1)])
                }
            };
            // a variant with a word that cannot be indexed never matches
            if groups.is_empty() || groups.iter().any(is_long) {
                continue;
            }
            request.phrase_alternatives.push(groups);
            request.phrase_alternative_gaps.push(gaps);
        }
        Ok(())
    }

    /// Everything of the request but the main query's slots and their
    /// distance, order and partial-matching rules (left at their defaults).
    fn lower_rest(&self, keep_marks: bool, global: WalkOptionsSpec, vocalized: bool, regexes: &RegexWords) -> Result<SearchRequest> {
        let global_vocalized = global.match_nikud || global.match_teamim;
        let exclude = match &self.exclude {
            Some(e) => {
                // per word, exactly as the positive words: the global
                // options are the default, the word's flags its own
                let negative = self.negative_terms();
                let ex = lower_words(typed_from_specs(&negative, global, keep_marks, regexes), keep_marks, &[]);
                // the negative words' own rule only: none = anywhere in the line
                let (mut max_word_distance, mut require_ordered) = (e.max_word_distance, e.require_ordered);
                let (mut groups, mut proximity) = match e.proximity.as_ref() {
                    Some(p) => (ex.searched_groups(), Some(ex.lower(p)?)),
                    None => (ex.groups.clone(), None),
                };
                let mut phrase_alternatives = phrases(&e.phrase_alternatives, keep_marks, global.no_divine_names, regexes);
                // A quoted phrase among the negative words (their `phrase`
                // ids) outside the same-section scope: the negative words as
                // one phrase drop only the lines holding it as typed
                // (adjacent, in order); any other mix is refused, never
                // searched as words anywhere in the line.
                if !e.same_section {
                    let quoted = quoted_slot_lists(&negative, &ex);
                    if !quoted.is_empty() {
                        if quoted.len() > 1 || quoted[0].len() != ex.groups.len() {
                            return Err(Error::Unsupported(
                                "a negative quoted phrase must hold every negative word (one phrase, no other negative word)".into(),
                            ));
                        }
                        phrase_alternatives.extend(quoted);
                        groups = Vec::new();
                        proximity = None;
                        max_word_distance = None;
                        require_ordered = false;
                    }
                }
                Some(ExcludeSpec {
                    proximity,
                    groups,
                    max_word_distance,
                    require_ordered,
                    gaps: None,
                    phrase_alternatives,
                    // Otzaria: `voc.or(options_vocalized_flags(negative_search_options))`
                    vocalized: global_vocalized
                        || negative.iter().any(|t| t.options.match_nikud == Some(true) || t.options.match_teamim == Some(true)),
                    same_section: e.same_section,
                    same_section_adjacent: e.same_section && e.same_section_adjacent,
                    section_phrases: if e.same_section && e.same_section_adjacent {
                        quoted_slot_lists(&negative, &ex)
                    } else {
                        Vec::new()
                    },
                })
            }
            None => None,
        };
        let phrase_alternatives = phrases(&self.phrase_alternatives, keep_marks, global.no_divine_names, regexes);
        Ok(SearchRequest {
            groups: Vec::new(),
            max_word_distance: None,
            require_ordered: false,
            context_words: self.context_words,
            gaps: None,
            min_groups: None,
            exclude,
            phrase_alternatives,
            phrase_alternative_gaps: Vec::new(),
            required_phrases: Vec::new(),
            required_phrase_gaps: Vec::new(),
            proximity: None,
            books: self.books.clone(),
            position_ranges: self.position_ranges.clone(),
            skip_positions: self.skip_positions.clone(),
            decline_over_cap: self.decline_over_cap,
            cap_in_scope: self.cap_in_scope,
            bm25_relevance: self.bm25_relevance,
            order: self.order,
            book_generations: self.book_generations.clone(),
            base_books: self.base_books.clone(),
            relevance_params: self.relevance_params,
            vocalized,
            cross_line: self.cross_line,
            same_section: self.same_section,
            word_windows: self.word_windows,
            line_regex: None,
            after_position: self.after_position,
            resume_stamp: self.resume_stamp.clone(),
            max_expanded_terms: self.max_expanded_terms,
            lexical_fuzzy: self.lexical_fuzzy,
            fuzzy_phrase_from_texts: false,
            sources: self.sources,
            with_scores: self.with_scores,
            by_score: None,
            count_only: false,
            term_freq_one: false,
            max_hits: None,
        })
    }
}

/// Otzaria's `WordMatchMode`: how many of the query's slots a line needs.
/// The engine counts the slots it searches: a word it drops is not
/// counted, and a typed word the separators split counts each part (as
/// Otzaria counts its own split words).
///
/// JSON: `{"mode":"all"}` / `{"mode":"any_word"}` / `{"mode":"most_words"}` /
/// `{"mode":"at_least","count":2}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WordMatchSpec {
    All,
    AnyWord,
    MostWords,
    AtLeast { count: usize },
}

impl WordMatchSpec {
    /// Otzaria `WordMatch::min_words` for `n` slots (all = n, any = 1, most
    /// = n/2 + 1, at least = count but at least 1; never more than n), as
    /// `min_groups`: None when it is all of them.
    pub fn min_groups(self, n: usize) -> Option<usize> {
        let min = match self {
            WordMatchSpec::All => n,
            WordMatchSpec::AnyWord => 1,
            WordMatchSpec::MostWords => n / 2 + 1,
            WordMatchSpec::AtLeast { count } => count.max(1),
        };
        (min < n).then_some(min)
    }
}

impl WordOptions {
    /// `base` with this word's overrides.
    fn apply(&self, base: WalkOptionsSpec) -> WalkOptionsSpec {
        WalkOptionsSpec {
            grammar_prefixes: self.grammar_prefixes.unwrap_or(base.grammar_prefixes),
            grammar_suffixes: self.grammar_suffixes.unwrap_or(base.grammar_suffixes),
            aramaic_prefixes: self.aramaic_prefixes.unwrap_or(base.aramaic_prefixes),
            aramaic_suffixes: self.aramaic_suffixes.unwrap_or(base.aramaic_suffixes),
            ktiv_male_haser: self.ktiv_male_haser.unwrap_or(base.ktiv_male_haser),
            ktiv_rules: self.ktiv_rules.unwrap_or(base.ktiv_rules),
            part_of_word: self.part_of_word.unwrap_or(base.part_of_word),
            advanced_prefixes: self.advanced_prefixes.unwrap_or(base.advanced_prefixes),
            advanced_suffixes: self.advanced_suffixes.unwrap_or(base.advanced_suffixes),
            ignore_quotes: self.ignore_quotes.unwrap_or(base.ignore_quotes),
            exact_quotes: self.exact_quotes.unwrap_or(base.exact_quotes),
            spelling_errors: self.spelling_errors.unwrap_or(base.spelling_errors),
            typo_mode: self.typo_mode.unwrap_or(base.typo_mode),
            phrase_word: base.phrase_word,
            no_divine_names: base.no_divine_names,
            match_nikud: self.match_nikud.unwrap_or(base.match_nikud),
            match_teamim: self.match_teamim.unwrap_or(base.match_teamim),
            prefix_max_letters: self.prefix_max_letters.or(base.prefix_max_letters),
            suffix_max_letters: self.suffix_max_letters.or(base.suffix_max_letters),
            part_of_word_max_letters: self.part_of_word_max_letters.or(base.part_of_word_max_letters),
            grammar_prefix_max_letters: self.grammar_prefix_max_letters.or(base.grammar_prefix_max_letters),
            ktiv_max_variants: self.ktiv_max_variants.or(base.ktiv_max_variants),
            typo_list_max: self.typo_list_max.or(base.typo_list_max),
            window_per_form: base.window_per_form,
        }
    }
}

/// The quoted phrases of `words` (their `phrase` ids, in the order each id
/// first appears) as slot lists of `slots` (the words lowered): each typed
/// word's slots in turn; a phrase of fewer than two slots is left out.
fn quoted_slot_lists(words: &[&WordSpec], slots: &Slots) -> Vec<Vec<GroupSpec>> {
    let mut ids: Vec<u32> = Vec::new();
    let mut out: Vec<Vec<GroupSpec>> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let Some(id) = w.options.phrase else { continue };
        let k = match ids.iter().position(|&x| x == id) {
            Some(k) => k,
            None => {
                ids.push(id);
                out.push(Vec::new());
                out.len() - 1
            }
        };
        if let Some(Some((first, last))) = slots.typed.get(i) {
            out[k].extend(slots.groups[*first..=*last].iter().cloned());
        }
    }
    out.retain(|p| p.len() > 1);
    out
}

/// The most variants `SearchOptions::alternatives_as_phrases` makes.
const MAX_PHRASE_VARIANTS: usize = 64;

/// NE-019: takes each typed word's marked alternatives of several words (a
/// quoted phrase's literal words have none) out of its slot, as typed words
/// of their own (the alternative's words its sub-words, with its options).
/// A word that cannot search itself and has such alternatives is refused
/// (its slot would be left without them).
fn take_phrase_alternatives(words: &mut [Typed], literal: &[usize]) -> Result<Vec<Vec<Typed>>> {
    let mut out = Vec::with_capacity(words.len());
    for (i, w) in words.iter_mut().enumerate() {
        if literal.contains(&i) {
            out.push(Vec::new());
            continue;
        }
        let (multi, single): (Vec<Alt>, Vec<Alt>) =
            std::mem::take(&mut w.alternatives).into_iter().partition(|a| !a.unmarked && a.terms.len() > 1);
        w.alternatives = single;
        if !multi.is_empty() && w.terms.iter().all(Option::is_none) {
            return Err(Error::Unsupported(
                "alternatives_as_phrases: a word that cannot be searched itself takes no alternative of several words".into(),
            ));
        }
        out.push(
            multi
                .into_iter()
                .map(|a| Typed {
                    terms: a.terms.into_iter().map(Some).collect(),
                    options: a.options,
                    alternatives: Vec::new(),
                    forms: Vec::new(),
                    cap: w.cap,
                    fuzzy: a.fuzzy,
                })
                .collect(),
        );
    }
    Ok(out)
}

/// Phrase alternatives as slot lists: each phrase's words matched as
/// written (plus its quote option).
fn phrases(list: &[PhraseOptions], keep_marks: bool, no_divine_names: bool, regexes: &RegexWords) -> Vec<Vec<GroupSpec>> {
    list.iter()
        .map(|p| {
            let o = WalkOptionsSpec { ignore_quotes: p.ignore_quotes, no_divine_names, ..Default::default() };
            let words: Vec<&WordSpec> = p.terms.iter().collect();
            lower_words(typed_from_specs(&words, o, keep_marks, regexes), keep_marks, &[]).groups
        })
        // A phrase with a word too long to be indexed can never match
        // (Otzaria: its literal matches no term).
        .filter(|p: &Vec<GroupSpec>| !p.is_empty() && !p.iter().any(is_long))
        .collect()
}

/// One slot for a parsed term with its word's options. Wildcard, fuzzy and
/// `%` words take only the quote option (as FtsLib's parser), plus nikud /
/// te'amim matching for wildcard and fuzzy words (on an index that keeps
/// marks; the term keeps its typed marks, see [`required_marks_form`]): a
/// wildcard requires the typed marks on its typed letters, every other mark
/// free; a fuzzy word (Otzaria's rule) requires them on its exact form, its
/// typo variants match mark-free (the exact form's word walk ORed with the
/// fuzzy typo variants). Plus ktiv:
/// with `ktiv_male_haser` on, a wildcard's literal core (only leading /
/// trailing `*`, no `?`) and a `%` word also search their spelling
/// variants, ORed in the slot (FtsLib, KitveiHakodesh `71162c83`: else
/// `*word*` would match fewer lines than `word`). The variants follow the
/// word's `ktiv_rules`: FtsLib's `KetivExpander` (cap 40) or Otzaria's.
fn group(term: QueryTerm, o: WalkOptionsSpec) -> GroupSpec {
    let ignore_quotes = o.ignore_quotes;
    match term {
        QueryTerm::Word(word) => {
            // the divine name in its other spellings (issue #39; on unless
            // `divine_name_spellings` is off): the word's options but no ktiv
            // variants (FtsLib adds the ketiv variants of the typed word
            // only), ORed in the slot
            let name_options = WalkOptionsSpec { ktiv_male_haser: false, ..o };
            let names: Vec<GroupSpec> = if o.no_divine_names {
                Vec::new()
            } else {
                crate::search::term_expansion::divine_name_placeholders::divine_name_alternatives(&word)
                    .into_iter()
                    .map(|word| GroupSpec::Word { word, options: name_options })
                    .collect()
            };
            with_variants(GroupSpec::Word { word, options: o }, names)
        }
        QueryTerm::Unindexed(word) => GroupSpec::Unindexed { word },
        QueryTerm::Wildcard(pattern) => {
            // without `exact_quotes` a term also matches by its quote-free
            // form, as a plain word does (`רמבם*` finds `רמב"ם`): a
            // wildcard never finds fewer lines than the word alone
            let ignore_quotes = quote_transparent(o);
            let pattern = required_marks_form(&pattern, o.match_nikud, o.match_teamim);
            // spelling variants are other letters: the typed marks have no
            // place on them (Otzaria), so they match mark-free
            let plain = crate::tokenizer::character_classifier::strip_term_marks(&pattern);
            let variants: Vec<GroupSpec> = match (o.ktiv_male_haser, star_core(&plain)) {
                (true, Some((lead, core, trail))) => ktiv_variants(core, o.ktiv_rules, o.ktiv_max_variants)
                    .into_iter()
                    .map(|v| GroupSpec::Wildcard { pattern: format!("{lead}{v}{trail}"), ignore_quotes })
                    .collect(),
                _ => Vec::new(),
            };
            with_variants(GroupSpec::Wildcard { pattern, ignore_quotes }, variants)
        }
        QueryTerm::Fuzzy { word, distance } => {
            let word = required_marks_form(&word, o.match_nikud, o.match_teamim);
            // distance 0 (no query syntax, the word option): a word with a
            // quote also matches its quote-free form's spellings (Otzaria's
            // distance-0 token clause, the automaton OR the quote-free
            // term's `quote_expansion::term_query`); a distance above 0
            // reaches it with one edit, ignored quotes strip it already
            let twin = (distance == 0 && !ignore_quotes)
                .then(|| quote_free_word(&word))
                .flatten()
                .map(|clean| GroupSpec::Word { word: clean, options: WalkOptionsSpec { exact_quotes: false, ..exact_options(o) } });
            let fuzzy = GroupSpec::Fuzzy { word: word.clone(), distance, ignore_quotes, exact_quotes: o.exact_quotes };
            if word.chars().any(crate::tokenizer::character_classifier::is_term_mark) {
                // the exact form with its typed marks, or a typo variant mark-free
                let exact = GroupSpec::Word { word, options: exact_options(o) };
                GroupSpec::Any { alternatives: [exact, fuzzy].into_iter().chain(twin).collect() }
            } else {
                with_variants(fuzzy, twin.into_iter().collect())
            }
        }
        QueryTerm::Grammar { word, prefixes, suffixes } => {
            // as a wildcard: quote-free unless `exact_quotes`
            let ignore_quotes = quote_transparent(o);
            let variants: Vec<GroupSpec> = if o.ktiv_male_haser {
                ktiv_variants(&word, o.ktiv_rules, o.ktiv_max_variants)
                    .into_iter()
                    .map(|v| GroupSpec::Grammar { word: v, prefixes, suffixes, ignore_quotes })
                    .collect()
            } else {
                Vec::new()
            };
            with_variants(GroupSpec::Grammar { word, prefixes, suffixes, ignore_quotes }, variants)
        }
    }
}

/// Whether a wildcard or `%` word reads quotes as zero width: with
/// `ignore_quotes`, or without `exact_quotes` (a term also matches by its
/// quote-free form, the plain word's rule).
fn quote_transparent(o: WalkOptionsSpec) -> bool {
    o.ignore_quotes || !o.exact_quotes
}

/// A quoted phrase's word options: none of the expansions, only the base
/// word model's rules (quotes, nikud / te'amim).
fn exact_options(o: WalkOptionsSpec) -> WalkOptionsSpec {
    WalkOptionsSpec {
        no_divine_names: o.no_divine_names,
        ignore_quotes: o.ignore_quotes,
        exact_quotes: o.exact_quotes,
        match_nikud: o.match_nikud,
        match_teamim: o.match_teamim,
        ..Default::default()
    }
}

/// `word` without its quotes, when it has one and a letter is left
/// (Otzaria's `quoteless_variant`).
pub(crate) fn quote_free_word(word: &str) -> Option<String> {
    if !word.chars().any(crate::tokenizer::character_classifier::is_term_quote) {
        return None;
    }
    let clean: String = word.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect();
    (!clean.is_empty()).then_some(clean)
}

/// A quoted phrase's word as written: a wildcard, fuzzy or `%` word loses
/// its operators and becomes the literal it spells.
fn literal_term(t: QueryTerm, keep_marks: bool) -> QueryTerm {
    let word = match t {
        QueryTerm::Wildcard(p) => p.replace(['*', '?'], ""),
        QueryTerm::Fuzzy { word, .. } | QueryTerm::Grammar { word, .. } => word,
        other => return other,
    };
    // re-read as a plain word (its length decides whether it is indexed)
    match crate::word_terms(&word, WordKind::Plain, keep_marks).into_iter().next() {
        Some(Some(t @ (QueryTerm::Word(_) | QueryTerm::Unindexed(_)))) => t,
        _ => QueryTerm::Word(word),
    }
}

/// FtsLib's `TrySplitStarCore`: a wildcard whose only wildcards are leading
/// / trailing `*` runs (no `?`, no inner `*`), split into (lead, core, trail).
fn star_core(pattern: &str) -> Option<(&str, &str, &str)> {
    if pattern.contains('?') {
        return None;
    }
    let core = pattern.trim_matches('*');
    if core.is_empty() || core.contains('*') {
        return None;
    }
    let start = pattern.len() - pattern.trim_start_matches('*').len();
    Some((&pattern[..start], core, &pattern[start + core.len()..]))
}

/// The ktiv male / haser variants of `word`, the word itself left out
/// (the vav / yod rules: at most `max` forms, None = 32).
fn ktiv_variants(word: &str, rules: KtivRulesSpec, max: Option<u32>) -> Vec<String> {
    match rules {
        KtivRulesSpec::FtsLib => crate::search::term_expansion::spelling_variants::ftslib_ketiv_variants(
            word,
            crate::search::term_expansion::spelling_variants::FTSLIB_KTIV_MAX_VARIANTS,
        ),
        KtivRulesSpec::VavYod => {
            crate::search::term_expansion::word_variants::ktiv_male_haser_variants_limited(word, ktiv_limit(max))
                .into_iter()
                .filter(|v| v != word)
                .collect()
        }
    }
}

/// The ktiv variant limit of `max` (None = the default 32; at least 1, the
/// form itself).
pub(crate) fn ktiv_limit(max: Option<u32>) -> usize {
    max.map_or(crate::search::term_expansion::word_variants::KTIV_VARIANTS_CAP, |m| (m as usize).max(1))
}

/// `base`, or an OR slot of `base` and its variants.
fn with_variants(base: GroupSpec, variants: Vec<GroupSpec>) -> GroupSpec {
    if variants.is_empty() {
        return base;
    }
    let mut alternatives = vec![base];
    alternatives.extend(variants);
    GroupSpec::Any { alternatives }
}

/// True for a slot of words too long to be indexed only
/// ([`GroupSpec::Unindexed`], or an OR slot of nothing else).
fn is_long(g: &GroupSpec) -> bool {
    match g {
        GroupSpec::Unindexed { .. } => true,
        GroupSpec::Any { alternatives } => !alternatives.is_empty() && alternatives.iter().all(is_long),
        GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => is_long(group),
        _ => false,
    }
}

/// The slots of a query and where each typed word went.
struct Slots {
    groups: Vec<GroupSpec>,
    /// Per typed word (see [`tokenize_query`]): the first and last slot its
    /// sub-words joined, or None when the engine dropped it.
    typed: Vec<Option<(usize, usize)>>,
}

impl Slots {
    /// The slots a proximity rule searches: a slot of words too long to be
    /// indexed has no term, so it leaves the query and its position goes
    /// into the rule ([`Self::lower`]).
    fn searched_groups(&self) -> Vec<GroupSpec> {
        self.groups.iter().filter(|g| !is_long(g)).cloned().collect()
    }

    /// Slots that search (words too long to be indexed not counted).
    fn searched_count(&self) -> usize {
        self.groups.iter().filter(|g| !is_long(g)).count()
    }

    /// A proximity given per typed word, as the proximity of
    /// [`Self::searched_groups`].
    ///
    /// Every word is a slot of its own, matched at its position (one-letter
    /// words and digit runs included). A dropped word is a typed word with
    /// no letters or digits (`,`), which the text tokenizer gives no
    /// position either: it is cut out of the rule and the gaps around it
    /// merge, `a x b` with gaps `[g0, g1]` -> `a b` with `g0 + g1`. A word too
    /// long to be indexed keeps its one position (the text keeps the
    /// position of such a word): `a x b` -> `a b` with `g0 + 1 + g1`. Sub-words
    /// of one typed word (two words joined by a maqaf, typed as one word) are
    /// adjacent: gap 0. The gap before an OR slot (`a | b`) is the one
    /// before its first word, the gap after it the one after its last word.
    /// A leading or trailing removed word takes its gap with it. Any order:
    /// Otzaria's window for its `n` words is `(n - 1) * (distance + 1)`
    /// positions; each dropped or too long word took one of them, so the
    /// window over the searched words is that minus their count.
    fn lower(&self, p: &ProximitySpec) -> Result<ProximitySpec> {
        let n = self.typed.len();
        let k = self.groups.len();
        Ok(match p {
            ProximitySpec::Ordered { gaps } => {
                if gaps.len() + 1 != n.max(1) {
                    return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                        "proximity gaps must have one entry per consecutive pair of typed words: {} words, {} gaps",
                        n,
                        gaps.len()
                    ))));
                }
                // first / last typed word of each slot
                let mut span = vec![(usize::MAX, 0usize); k];
                for (t, r) in self.typed.iter().enumerate() {
                    if let Some((first, last)) = *r {
                        for s in &mut span[first..=last] {
                            s.0 = s.0.min(t);
                            s.1 = s.1.max(t);
                        }
                    }
                }
                let slot_gap = |g: usize| -> u32 {
                    let (a, b) = (span[g - 1].1, span[g].0);
                    if a >= b {
                        0 // sub-words of one typed word
                    } else {
                        gaps[a..b].iter().fold(0u32, |acc, &x| acc.saturating_add(x))
                    }
                };
                // too long slots leave: their gaps and their one position merge
                let mut lowered = Vec::new();
                let mut carry = 0u32;
                let mut seen = false;
                for g in 0..k {
                    if g > 0 {
                        carry = carry.saturating_add(slot_gap(g));
                    }
                    if is_long(&self.groups[g]) {
                        if seen {
                            carry = carry.saturating_add(1);
                        }
                        continue;
                    }
                    if seen {
                        lowered.push(carry);
                    }
                    seen = true;
                    carry = 0;
                }
                ProximitySpec::Ordered { gaps: lowered }
            }
            ProximitySpec::AnyOrder { distance } => {
                let dropped = self.typed.iter().filter(|t| t.is_none()).count() + (k - self.searched_count());
                if dropped == 0 {
                    p.clone()
                } else {
                    let words = u32::try_from(self.searched_count() + dropped).unwrap_or(u32::MAX);
                    let window = words.saturating_sub(1).saturating_mul(distance.saturating_add(1));
                    ProximitySpec::Window {
                        max_span: window.saturating_sub(u32::try_from(dropped).unwrap_or(u32::MAX)),
                    }
                }
            }
            ProximitySpec::Window { .. } => p.clone(),
        })
    }
}

/// What one sub-word or alternative searches before its options apply.
#[derive(Debug, Clone)]
enum Term {
    Query(QueryTerm),
    /// A regex word: its pattern, compiled when it is valid.
    Regex(String, Option<crate::RegexWord>),
}

/// A request's word regexes by their typed pattern, each compiled once
/// (`terms_options`) and handed on to the query ([`GroupSpec::Regex`]).
type RegexWords = std::collections::HashMap<String, crate::RegexWord>;

/// An alternative of a typed word, resolved: its terms, options and fuzzy
/// distance (a string alternative takes its word's; a [`WordSpec`] its own).
#[derive(Debug, Clone)]
struct Alt {
    terms: Vec<Term>,
    options: WalkOptionsSpec,
    fuzzy: Option<u8>,
    unmarked: bool,
    /// Its expansion cap: a word alternative's own `max_expanded_terms`,
    /// else the word's (None: the request's).
    cap: Option<usize>,
}

/// One typed word, resolved for [`lower_words`], the ONE lowering both the
/// `query` path and the `terms` path go through.
#[derive(Debug, Clone)]
struct Typed {
    /// Its sub-words (the word rule's cuts); None = a piece that cannot
    /// search (its alternatives still stand for it). No searching term: the
    /// engine drops the word, which still takes its typed place.
    terms: Vec<Option<Term>>,
    options: WalkOptionsSpec,
    alternatives: Vec<Alt>,
    /// Dictionary forms: one plain word each, and whether it is marked.
    forms: Vec<(String, bool)>,
    cap: Option<usize>,
    fuzzy: Option<u8>,
}

impl Typed {
    fn bare(terms: Vec<Option<Term>>, options: WalkOptionsSpec) -> Self {
        Typed { terms, options, alternatives: Vec::new(), forms: Vec::new(), cap: None, fuzzy: None }
    }
}

/// The searching terms of a string alternative / form: a plain word.
fn string_terms(text: &str, keep_marks: bool) -> Vec<QueryTerm> {
    crate::word_terms(text, WordKind::Plain, keep_marks).into_iter().flatten().collect()
}

/// A [`WordSpec`]'s own terms by its kind flags (no syntax read).
fn spec_terms(spec: &WordSpec, keep_marks: bool, regexes: &RegexWords) -> Vec<Term> {
    let o = &spec.options;
    if let Some(re) = &o.regex {
        // checked and compiled by `terms_options`: one word's pattern
        let word = regexes.get(re).cloned().map_or_else(|| word_regex(re).ok(), Some);
        let pattern = word.as_ref().map_or_else(|| re.clone(), |w| w.pattern().to_string());
        return vec![Term::Regex(pattern, word)];
    }
    let (text, kind) = match (&o.wildcard, o.ftslib_grammar) {
        (Some(p), _) => (p.as_str(), WordKind::Wildcard),
        (None, Some(g)) if g.prefixes || g.suffixes => {
            (spec.text.as_str(), WordKind::Grammar { prefixes: g.prefixes, suffixes: g.suffixes })
        }
        _ => (spec.text.as_str(), WordKind::Plain),
    };
    crate::word_terms(text, kind, keep_marks).into_iter().flatten().map(Term::Query).collect()
}

/// One word's regex (no slashes) as the engine's term pattern (Otzaria's
/// user regex rules: folded, case-insensitive), compiled. Errors when it
/// is invalid or not one word.
fn word_regex(pattern: &str) -> Result<crate::RegexWord> {
    match crate::search::_regex::parse(&format!("/{pattern}/")) {
        Ok(re) if re.compiled.len() == 1 => Ok(re.compiled.into_iter().next().expect("one word")),
        Ok(_) | Err(crate::UserRegexError::LineKind) => Err(Error::Unsupported(format!(
            "a word's regex matches one word (several words: several words; a line pattern: `line_regex`): {pattern:?}"
        ))),
        Err(e) => Err(Error::Unsupported(format!("invalid regex {pattern:?}: {e}"))),
    }
}

/// A word's string or [`WordSpec`] alternatives (and unmarked ones),
/// resolved against the word's options `o` and fuzzy distance.
fn alternatives_of(w: &WordOptions, o: WalkOptionsSpec, keep_marks: bool, regexes: &RegexWords) -> Vec<Alt> {
    let mut out = Vec::new();
    for (list, unmarked) in [(&w.alternatives, false), (&w.unmarked_alternatives, true)] {
        for form in list {
            out.push(match form {
                WordForm::Text(t) => Alt {
                    terms: string_terms(t, keep_marks).into_iter().map(Term::Query).collect(),
                    options: o,
                    // (as before: the word's fuzzy distance reaches its marked alternatives only)
                    fuzzy: if unmarked { None } else { w.fuzzy_distance },
                    unmarked,
                    cap: w.max_expanded_terms,
                },
                WordForm::Word(spec) => Alt {
                    terms: spec_terms(spec, keep_marks, regexes),
                    options: spec.options.apply(o),
                    fuzzy: if unmarked { None } else { spec.options.fuzzy_distance },
                    unmarked,
                    cap: spec.options.max_expanded_terms.or(w.max_expanded_terms),
                },
            });
        }
    }
    out
}

/// A word's dictionary forms: each one index term (Otzaria's
/// to_index_term): a form of several words, or that is no plain word, is
/// not a form.
fn forms_of(w: &WordOptions, keep_marks: bool) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for (list, marked) in [(&w.lexical_forms, true), (&w.unmarked_lexical_forms, false)] {
        for form in list {
            let terms = match form {
                WordForm::Text(t) => string_terms(t, keep_marks),
                WordForm::Word(spec) => crate::word_terms(&spec.text, WordKind::Plain, keep_marks).into_iter().flatten().collect(),
            };
            if let [QueryTerm::Word(word)] = terms.as_slice() {
                out.push((word.clone(), marked));
            }
        }
    }
    out
}

/// The typed words of `terms` (no syntax read), `global` the default
/// options.
fn typed_from_specs(specs: &[&WordSpec], global: WalkOptionsSpec, keep_marks: bool, regexes: &RegexWords) -> Vec<Typed> {
    specs
        .iter()
        .map(|spec| {
            let w = &spec.options;
            let o = w.apply(global);
            let mut terms: Vec<Option<Term>> = spec_terms(spec, keep_marks, regexes).into_iter().map(Some).collect();
            if terms.is_empty() {
                terms.push(None);
            }
            Typed {
                terms,
                options: o,
                alternatives: alternatives_of(w, o, keep_marks, regexes),
                forms: forms_of(w, keep_marks),
                cap: w.max_expanded_terms,
                fuzzy: w.fuzzy_distance,
            }
        })
        .collect()
}

/// The ONE lowering, words to slots: one slot per searching sub-word; a
/// word that cannot search is skipped (it keeps its place for gaps). A
/// word's options and alternatives go to every sub-word cut from it;
/// the alternatives join the sub-word's slot (and stand for the word when it
/// cannot search itself); the unmarked alternatives too, each as a
/// [`GroupSpec::Unmarked`] member. The typed words in `literal` (a quoted
/// phrase's words) are searched as written: the word itself, its kind
/// flags (wildcard, fuzzy, grammar) dropped, no alternatives, and of its options only the
/// base word model's (quotes, nikud / te'amim).
fn lower_words(words: Vec<Typed>, keep_marks: bool, literal: &[usize]) -> Slots {
    let mut groups = Vec::new();
    let mut typed: Vec<Option<(usize, usize)>> = vec![None; words.len()];
    let mut pending: Vec<GroupSpec> = Vec::new();
    let flush = |pending: &mut Vec<GroupSpec>, groups: &mut Vec<GroupSpec>| match pending.len() {
        0 => {}
        1 => groups.push(pending.pop().unwrap()),
        _ => groups.push(GroupSpec::Any { alternatives: std::mem::take(pending) }),
    };
    for (index, word) in words.into_iter().enumerate() {
        let word = if literal.contains(&index) {
            Typed {
                terms: word
                    .terms
                    .into_iter()
                    .map(|t| match t {
                        Some(Term::Query(q)) => Some(Term::Query(literal_term(q, keep_marks))),
                        r => r,
                    })
                    .collect(),
                ..Typed::bare(Vec::new(), exact_options(word.options))
            }
        } else {
            word
        };
        let o = word.options;
        let as_fuzzy = |fuzzy: Option<u8>, t: QueryTerm| match (fuzzy, t) {
            (Some(distance), QueryTerm::Word(word) | QueryTerm::Fuzzy { word, .. }) => QueryTerm::Fuzzy { word, distance },
            (_, t) => t,
        };
        let member = |t: &Term, o: WalkOptionsSpec, fuzzy: Option<u8>| match t {
            Term::Query(q) => group(as_fuzzy(fuzzy, q.clone()), o),
            Term::Regex(pattern, compiled) => GroupSpec::Regex { pattern: pattern.clone(), compiled: compiled.clone() },
        };
        for term in &word.terms {
            let mut members: Vec<GroupSpec> = term
                .iter()
                .map(|t| match word.cap {
                    Some(cap) => GroupSpec::Capped { group: Box::new(member(t, o, word.fuzzy)), cap },
                    None => member(t, o, word.fuzzy),
                })
                .collect();
            add_alternatives(&mut members, &word, &member);
            if members.is_empty() {
                continue;
            }
            push_slot(&mut members, index, &mut typed, &mut pending, &mut groups, &flush);
        }
    }
    flush(&mut pending, &mut groups);
    Slots { groups, typed }
}

/// A typed word's alternatives and dictionary forms, as members of a slot.
fn add_alternatives(members: &mut Vec<GroupSpec>, word: &Typed, member: &dyn Fn(&Term, WalkOptionsSpec, Option<u8>) -> GroupSpec) {
    for alt in &word.alternatives {
        for t in &alt.terms {
            let g = member(t, alt.options, alt.fuzzy);
            let g = match alt.cap {
                Some(cap) => GroupSpec::Capped { group: Box::new(g), cap },
                None => g,
            };
            members.push(if alt.unmarked { GroupSpec::Unmarked { group: Box::new(g) } } else { g });
        }
    }
    // dictionary forms: exact words (Otzaria's spelling terms of each form)
    for (word_text, marked) in &word.forms {
        let g = GroupSpec::Word { word: word_text.clone(), options: exact_options(word.options) };
        let g = if *marked { g } else { GroupSpec::Unmarked { group: Box::new(g) } };
        members.push(GroupSpec::Lexical { group: Box::new(g) });
    }
}

/// Adds one sub-word's members as a slot.
fn push_slot(
    members: &mut Vec<GroupSpec>,
    index: usize,
    typed: &mut [Option<(usize, usize)>],
    pending: &mut Vec<GroupSpec>,
    groups: &mut Vec<GroupSpec>,
    flush: &dyn Fn(&mut Vec<GroupSpec>, &mut Vec<GroupSpec>),
) {
    flush(pending, groups);
    // the slot `pending` becomes
    let slot = groups.len();
    typed[index] = Some(match typed[index] {
        Some((first, _)) => (first, slot),
        None => (slot, slot),
    });
    pending.append(members);
}

/// One AND slot of a query.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupSpec {
    /// A word with Hebrew walk options (prefixes, suffixes, ktiv, …).
    Word {
        word: String,
        #[serde(default)]
        options: WalkOptionsSpec,
    },
    /// A wildcard pattern (`*`, `?`). A rejected pattern (no required
    /// letter) skips the slot but still counts toward word distance.
    /// Marks left in the pattern (vocalized matching, needs `keep_marks`)
    /// are required on their typed letters; every other mark is free.
    Wildcard {
        pattern: String,
        /// The quote is transparent (FtsLib's quote-free terms).
        #[serde(default)]
        ignore_quotes: bool,
    },
    /// FtsLib's `%word` / `word%` / `%word%`: its GrammarExpander tables
    /// (34 stacked prefixes, 32 suffixes, sofit stem).
    Grammar {
        word: String,
        prefixes: bool,
        suffixes: bool,
        #[serde(default)]
        ignore_quotes: bool,
    },
    /// Levenshtein neighbours of a word (FtsLib `word~N`), closest first,
    /// capped at 2000 terms. Distance is clamped to 3
    /// ([`crate::search::_fuzzy::MAX_FUZZY_DISTANCE`], FtsLib's limit). A word with marks left (vocalized matching, needs
    /// `keep_marks`) matches its typo variants only, mark-free (Otzaria):
    /// [`SearchOptions`] ORs it with the exact form's
    /// word walk, typed marks required.
    Fuzzy {
        word: String,
        distance: u8,
        /// The quote is transparent (התעלם מגרשיים): distances on the
        /// quote-free forms, as FtsLib's quote-free terms.
        #[serde(default)]
        ignore_quotes: bool,
        /// Off (default, quotes not ignored): Otzaria's `QuoteTransparent`
        /// rule, the word as typed against each term as written or without
        /// its quotes, the closer distance wins. On: terms as written only.
        #[serde(default)]
        exact_quotes: bool,
    },
    /// A literal word too long to be indexed (its term has
    /// `MAX_TERM_BYTES` bytes or more): it matches no term. It keeps its
    /// one position: a skipped slot that still counts toward word distance
    /// (as a rejected wildcard); a proximity rule counts it as one word
    /// between its neighbours (`SearchOptions` lowers it).
    Unindexed { word: String },
    /// One word of a user regex `/.../` (Otzaria's term kinds): a whole-term
    /// regex walked over the dictionary, quote transparent, capped shortest
    /// first. `pattern` is a word of [`crate::UserRegex`]; `compiled` its
    /// compiled form when the request was lowered from words (compiled once
    /// per request; never on the wire: absent, the search compiles `pattern`).
    Regex {
        pattern: String,
        #[serde(skip)]
        compiled: Option<crate::RegexWord>,
    },
    /// FtsLib's substring fragment (`FindSubstringCandidates`, issue G-K1):
    /// EVERY dictionary term containing `fragment` at any place, with no
    /// affix budget, read off the FM sidecar (quotes and marks ignored, as
    /// the sidecar's text). An empty fragment (a word with no indexable
    /// term) or an index without a usable sidecar cannot be answered: the
    /// search is declined ([`SearchResult::declined`](crate::SearchResult::declined)). Over the cap: the
    /// truncated flag, or a decline with `decline_over_cap`.
    Substring { fragment: String },
    /// One slot satisfied by any of its alternatives (FtsLib `a | b`).
    /// Alternatives that cannot search (empty word, rejected wildcard) are
    /// dropped; if none remain, the slot is skipped.
    Any { alternatives: Vec<GroupSpec> },
    /// A member of an [`Any`](GroupSpec::Any) slot that is searched like
    /// any other but whose terms are not marked in the snippet, unless a
    /// marked member of the search matched the same term (Otzaria's
    /// dictionary forms of a blacklisted lemma: they add hits, the
    /// highlight leaves them out). Costs nothing when unused.
    Unmarked { group: Box<GroupSpec> },
    /// A dictionary form of the slot's word (Otzaria's MagicDictionary,
    /// fed by the host): searched as `group`; in relevance order it scores
    /// Otzaria's lexical tier (`FUZZY_BOOST_LEXICAL`) beside its fuzzy word.
    Lexical { group: Box<GroupSpec> },
    /// `group` with its own expansion cap (one cap across all segments,
    /// shortest first), instead of the request's `max_expanded_terms`.
    Capped { group: Box<GroupSpec>, cap: usize },
}

impl GroupSpec {
    /// The slot's words as typed, without their signs: a term equal to one is
    /// a typed word, any other came from an expansion
    /// ([`PreparedQueryGroups::with_typed`](crate::PreparedQueryGroups::with_typed)).
    /// None for a pattern with a sign inside, a regex, a dictionary form and
    /// a word that cannot be found.
    pub(crate) fn typed_words(&self) -> Vec<String> {
        match self {
            GroupSpec::Word { word, .. } | GroupSpec::Grammar { word, .. } | GroupSpec::Fuzzy { word, .. } => vec![word.clone()],
            GroupSpec::Substring { fragment } => vec![fragment.clone()],
            GroupSpec::Wildcard { pattern, .. } => {
                let word = pattern.trim_matches('*');
                if word.contains(['*', '?']) { Vec::new() } else { vec![word.to_string()] }
            }
            GroupSpec::Any { alternatives } => alternatives.iter().flat_map(GroupSpec::typed_words).collect(),
            GroupSpec::Capped { group, .. } => group.typed_words(),
            GroupSpec::Unindexed { .. } | GroupSpec::Regex { .. } | GroupSpec::Unmarked { .. } | GroupSpec::Lexical { .. } => Vec::new(),
        }
    }
}

/// Serializable mirror of [`crate::TypoMode`]: which typo behaviour
/// `spelling_errors` uses. JSON `"edit_roots"` (default) / `"sampled_list"`
/// (old name `"otzaria"`) / `"full_edit1"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypoModeSpec {
    /// Edit distance 1: a lone 4+-letter word with typo as its only
    /// option by the edit automaton, otherwise its single edits as core
    /// forms; 3 letters the letter confusions.
    #[default]
    EditRoots,
    /// The sampled typo list (`typo_list_max`) plus the single edits, the
    /// edits ending in a changed or added last letter taking the plain
    /// affix rules (Otzaria 7.0.1's typo search).
    #[serde(alias = "otzaria")]
    SampledList,
    /// Edit distance 1 in every combination (≥4 letters).
    #[serde(rename = "full_edit1")]
    FullEdit1,
}

/// Serializable mirror of [`crate::KtivRules`]: which rules
/// `ktiv_male_haser` uses. JSON `"vav_yod"` (default; old name
/// `"otzaria"`) / `"ftslib"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KtivRulesSpec {
    /// The vav / yod rules (Otzaria's).
    #[default]
    #[serde(alias = "otzaria")]
    VavYod,
    /// FtsLib's `KetivExpander` rules.
    #[serde(rename = "ftslib")]
    FtsLib,
}

/// Serializable mirror of [`WalkOptions`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WalkOptionsSpec {
    pub grammar_prefixes: bool,
    pub grammar_suffixes: bool,
    pub aramaic_prefixes: bool,
    pub aramaic_suffixes: bool,
    pub ktiv_male_haser: bool,
    /// Which rules `ktiv_male_haser` uses.
    pub ktiv_rules: KtivRulesSpec,
    pub part_of_word: bool,
    pub advanced_prefixes: bool,
    pub advanced_suffixes: bool,
    pub ignore_quotes: bool,
    /// Index terms must match as written (off: also by their quote-free
    /// form; for a wildcard or `%` word quotes are then zero width).
    pub exact_quotes: bool,
    pub spelling_errors: bool,
    /// Which typo behaviour `spelling_errors` uses.
    pub typo_mode: TypoModeSpec,
    /// Set by the engine: the word is one of several in the query.
    #[serde(skip)]
    pub phrase_word: bool,
    /// Set by the engine from `SearchOptions::divine_name_spellings` (off):
    /// a divine name does not search its other spellings.
    #[serde(skip)]
    pub no_divine_names: bool,
    /// Otzaria's `match_nikud`: typed nikud required on its letter, untyped
    /// marks free (needs an index that keeps marks).
    pub match_nikud: bool,
    /// Otzaria's `match_taamim`: the same for te'amim.
    pub match_teamim: bool,
    /// Caller-set limits. Absent = the walk's defaults (see SearchOptions).
    pub prefix_max_letters: Option<u32>,
    pub suffix_max_letters: Option<u32>,
    pub part_of_word_max_letters: Option<u32>,
    pub grammar_prefix_max_letters: Option<u32>,
    pub ktiv_max_variants: Option<u32>,
    pub typo_list_max: Option<u32>,
    /// The part-of-word window per core form (see SearchOptions).
    pub window_per_form: bool,
}

impl From<WalkOptionsSpec> for WalkOptions {
    fn from(s: WalkOptionsSpec) -> WalkOptions {
        WalkOptions {
            grammar_prefixes: s.grammar_prefixes,
            grammar_suffixes: s.grammar_suffixes,
            aramaic_prefixes: s.aramaic_prefixes,
            aramaic_suffixes: s.aramaic_suffixes,
            ktiv_male_haser: s.ktiv_male_haser,
            ktiv_rules: match s.ktiv_rules {
                KtivRulesSpec::VavYod => crate::KtivRules::VavYod,
                KtivRulesSpec::FtsLib => crate::KtivRules::FtsLib,
            },
            part_of_word: s.part_of_word,
            advanced_prefixes: s.advanced_prefixes,
            advanced_suffixes: s.advanced_suffixes,
            ignore_quotes: s.ignore_quotes,
            exact_quotes: s.exact_quotes,
            spelling_errors: s.spelling_errors,
            typo_mode: match s.typo_mode {
                TypoModeSpec::EditRoots => crate::TypoMode::EditRoots,
                TypoModeSpec::SampledList => crate::TypoMode::SampledList,
                TypoModeSpec::FullEdit1 => crate::TypoMode::FullEdit1,
            },
            phrase_word: s.phrase_word,
            match_nikud: s.match_nikud,
            match_teamim: s.match_teamim,
            marked_terms: false,
            prefix_max_letters: s.prefix_max_letters,
            suffix_max_letters: s.suffix_max_letters,
            part_of_word_max_letters: s.part_of_word_max_letters,
            grammar_prefix_max_letters: s.grammar_prefix_max_letters,
            ktiv_max_variants: s.ktiv_max_variants,
            typo_list_max: s.typo_list_max,
            window_per_form: s.window_per_form,
        }
    }
}

/// Otzaria's word proximity (its `Proximity`, `gap_phrase.rs`), an engine
/// rule of its own, next to FtsLib's `max_word_distance` / `require_ordered`.
/// Evaluated with positions on an index that has them (one span query; the
/// rule is checked on each candidate's positions) and validated on the line
/// text by the snippet locator on an index without them (the query is then
/// the AND of the groups). Both give the same lines: the locator checks the
/// rule on the positions-index hits too, and the index positions are the
/// locator's tokens (same scanner).
///
/// JSON: `{"mode":"ordered","gaps":[2,0]}` / `{"mode":"any_order","distance":2}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ProximitySpec {
    /// Groups in query order, at most `gaps[i]` words between group i and
    /// group i+1 (0 = adjacent). One entry per consecutive pair. Otzaria:
    /// `distance` for every pair, or its `customSpacing` per pair.
    Ordered { gaps: Vec<u32> },
    /// Groups in any order, each at its own word, all inside one window of
    /// `(k - 1) * (distance + 1)` positions for k groups (last minus first
    /// position): the span an ordered match with `distance` words between
    /// each pair can take (Otzaria's `Proximity::any_order`). Otzaria
    /// ignores any order when customSpacing is set; the host sends
    /// `Ordered` then.
    AnyOrder { distance: u32 },
    /// Groups in any order, each at its own word, all inside one window of
    /// `max_span` positions (last minus first): what `AnyOrder` resolves
    /// to. [`SearchOptions`] lowers its typed-word
    /// `AnyOrder` to this when the query has words the engine drops.
    Window { max_span: u32 },
}

impl ProximitySpec {
    /// An `Ordered` gap with no word limit (the pair keeps its order only):
    /// what a word without `gap_to_next` gives its pair when another word
    /// sets one. The span query and the locators saturate on it.
    pub const NO_LIMIT: u32 = u32::MAX;

    /// The locator's rule for `group_count` groups. Errors when `gaps` does
    /// not have one entry per consecutive pair.
    pub(crate) fn resolve(&self, group_count: usize) -> Result<Proximity> {
        Ok(match self {
            ProximitySpec::Ordered { gaps } => {
                if gaps.len() + 1 != group_count {
                    return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                        "proximity gaps must have one entry per consecutive pair: {} groups, {} gaps",
                        group_count,
                        gaps.len()
                    ))));
                }
                Proximity::Ordered { gaps: gaps.clone() }
            }
            ProximitySpec::AnyOrder { distance } => {
                let pairs = u32::try_from(group_count.saturating_sub(1)).unwrap_or(u32::MAX);
                Proximity::AnyOrder {
                    max_span: pairs.saturating_mul(distance.saturating_add(1)),
                }
            }
            ProximitySpec::Window { max_span } => Proximity::AnyOrder { max_span: *max_span },
        })
    }
}

/// A search.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchRequest {
    /// AND across groups, OR within a group's expansion.
    pub groups: Vec<GroupSpec>,
    /// Drop hits whose tightest window has more words between the matched
    /// slots than this (מרחק בין מילים). None = no limit.
    pub max_word_distance: Option<usize>,
    /// Only windows where the groups appear in query order.
    pub require_ordered: bool,
    /// Words of context per side of the match.
    pub context_words: usize,
    /// Per-pair spacing (Otzaria's customSpacing): `gaps[i]` = max words
    /// between group i and group i+1 (0 = adjacent). Runs as a span query;
    /// needs an index with positions. Order follows `require_ordered`.
    pub gaps: Option<Vec<u32>>,
    /// Partial matching (Otzaria's wordMatchMode): a line needs only this
    /// many of the searchable groups (anyWord = 1, mostWords = n/2 + 1,
    /// atLeast = N; clamped to 1..n). None = all groups (FtsLib). When it
    /// is below the group count, `max_word_distance`, `require_ordered` and
    /// `gaps` are not applied (Otzaria: with words allowed to be missing,
    /// order and distance have no meaning); the snippet is the tightest
    /// window holding that many groups.
    pub min_groups: Option<usize>,
    /// Otzaria's negative query: lines carrying these words are dropped.
    pub exclude: Option<ExcludeSpec>,
    /// Whole-phrase alternatives ORed with `groups` (Otzaria's acronym
    /// expansion, `acronym_alternatives`: רמב"ם ↔ רבי משה בן מיימון). Each
    /// is a phrase: its words adjacent and in order, all required, whatever
    /// `min_groups` / distance / order the main query uses. A line matching
    /// the main query or any phrase is a hit; `locate` tries the main query
    /// first, then each phrase. With positions a phrase runs as a span
    /// query (strict). Without positions it runs as an AND checked on the
    /// text with FtsLib's distance rule (ordered, distance 0), which is
    /// looser: the tightest window covering the words must be gap-free, so
    /// a repeated word can fill a gap (רבי משה בן רבי נחמן passes).
    pub phrase_alternatives: Vec<Vec<GroupSpec>>,
    /// Quoted phrases a hit must carry besides the query (Otzaria's smart
    /// search: the query AND every literal phrase): each phrase's slots
    /// adjacent and in order, in the hit's own line. With positions a
    /// phrase runs as a span query; without, as an AND whose adjacency is
    /// checked on the text (a filter that must pass). A phrase whose word
    /// matches no term matches nothing. Cross-line matching is off when
    /// there is one (Otzaria's smart search is per line).
    pub required_phrases: Vec<Vec<GroupSpec>>,
    /// Per required phrase (aligned with `required_phrases`), the most
    /// words between each pair of its slots, one entry per pair (Otzaria's
    /// lexical fuzzy phrase: 1). A missing or empty entry: adjacent. With
    /// positions the span query takes them; without, the locator's ordered
    /// proximity checks them on the text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_phrase_gaps: Vec<Vec<u32>>,
    /// Per phrase alternative (aligned with `phrase_alternatives`), the most
    /// words between each pair of its slots, in order, one entry per pair. A
    /// missing or empty entry: adjacent (the phrase alternative as before).
    /// With positions the span query takes them; without, the locator's
    /// ordered proximity checks them on the text. (`SearchOptions` sends a
    /// query with a multi-word alternative in a word's place this way, see
    /// `SearchOptions::alternatives_as_phrases`.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phrase_alternative_gaps: Vec<Vec<u32>>,
    /// Otzaria's word proximity (see [`ProximitySpec`]). When set it is the
    /// main query's distance rule and `max_word_distance`,
    /// `require_ordered` and `gaps` are ignored for the main query (they
    /// are FtsLib's rule, unchanged when this is None). Partial matching
    /// (`min_groups` below the group count) wins over it, as in Otzaria.
    /// Every group must be searchable (a skipped slot would shift the
    /// pairs): otherwise the main query matches nothing. (`SearchOptions`
    /// takes the rule per typed word and lowers it here with the dropped
    /// words already cut out.) Phrase
    /// alternatives and the negative query keep their own rules.
    pub proximity: Option<ProximitySpec>,
    /// Filtered search by book: only lines whose `book_id` is in this set
    /// come back (an empty set = no hits). None = every book. Checked per
    /// doc against the `book_id` fast column during collection, so it
    /// applies to the main query, the phrase alternatives and the negative
    /// query alike.
    pub books: Option<Vec<u64>>,
    /// Filtered search by catalog position (issue G-K1, FtsLib's
    /// `FindSubstringCandidates` ranges): only lines whose `position` lies
    /// in one of these inclusive `[first, last]` ranges come back (an empty
    /// list = no hits). None = every position. Checked with the book filter
    /// (both must admit a line), per doc against the `position` fast column,
    /// so it applies to every way of matching alike. Ranges may overlap and
    /// come in any order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_ranges: Option<Vec<(u64, u64)>>,
    /// Catalog positions the caller already holds (FtsLib's `skipPositions`,
    /// `FtsPositionSet`): a line at a set position is no hit, checked with
    /// the book filter and the ranges. A search whose settings were loosened
    /// then returns only the lines that did not pass before. On the wire a
    /// base64 bitmap: bit `p & 7` of byte `p >> 3` = position `p` (0-based,
    /// the engine's positions). None = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_positions: Option<PositionSet>,
    /// Decline instead of truncating (issue G-K1, FtsLib's
    /// `FindSubstringCandidates` null): when any word's expansion exceeds
    /// its cap, the search returns no hit and [`SearchResult::declined`](crate::SearchResult::declined)
    /// instead of the capped (truncated) hits, so the host answers by
    /// reading the lines itself. A substring word that cannot be answered
    /// from the index (no indexable fragment, no FM sidecar) declines too,
    /// whatever this flag. Off (default): capped hits + the truncated flag.
    #[serde(default)]
    pub decline_over_cap: bool,
    /// With `books` / `position_ranges` (NE-013): each word's expansion cap
    /// counts only the index terms that occur in a line of that scope, so the
    /// cap and the truncated flag are the filtered search's own (a term only
    /// outside the scope can give no hit and takes no place). Applies to the
    /// word walks, wildcards, fuzzy and regex words (through the FM sidecar
    /// too), not to FtsLib's substring fragments. Each candidate term's
    /// postings are read to the scope's book ranges: for a filter of a few
    /// books. Off (default): the cap counts terms over the whole index.
    #[serde(default)]
    pub cap_in_scope: bool,
    /// The relevance order ranks as Otzaria 7.6.2 does: an exact word by its
    /// BM25 (its spellings as one term, frequency not counted: shorter lines
    /// first), no match tiers for it (an expanded word, by a walk option that
    /// adds forms or an alternative, keeps the tiers, as Otzaria's advanced
    /// search), no base-books-first rule (`base_books`
    /// ignored); words anywhere in the line (paragraph scope) score alike, so
    /// they keep the catalog order. Off (default): the ranking as before.
    /// (Old wire name `otzaria_relevance`.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not", alias = "otzaria_relevance")]
    pub bm25_relevance: bool,
    /// The order of the hits: catalog (default, costs nothing), Otzaria's
    /// relevance, or Otzaria's generation order (see `relevance`).
    pub order: ResultsOrder,
    /// For the generation order: `(book_id, generation_order)` per book,
    /// from the host (Otzaria's `generationOrder`); books absent come last.
    pub book_generations: Vec<(u64, u32)>,
    /// For the relevance order: the base books (the host's `isBaseBook`),
    /// first within each tier (issue #6). Ignored by the other orders.
    pub base_books: Vec<u64>,
    /// For the relevance order: the host's scoring parameters (tier boosts,
    /// fuzzy floors); unset fields keep Otzaria's values.
    pub relevance_params: crate::search::order::RelevanceParams,
    /// Otzaria's vocalized mode (`match_nikud` / `match_taamim` on, for the
    /// query or for any of its words): only lines that carry an attached
    /// mark can match, as Otzaria then searches its vocalized field
    /// (`textVocalized`), which holds only those lines. Applies to the main
    /// query and the phrase alternatives. Needs an index built with
    /// `keep_marks` (it flags those lines).
    pub vocalized: bool,
    /// Cross-line matching (see `cross_line`): a match may also start at
    /// the end of a line and end at the start of the next line of the same
    /// book, at most one line break, for every way of matching (the main
    /// query's rule and each phrase alternative). A line found in-line is
    /// never a cross-line hit (in-line wins). A cross-line hit is reported
    /// on its first line with `next_line_id` set; the host locates it with
    /// both lines' texts. Needs an index with per-line data. Off: unchanged.
    pub cross_line: bool,
    /// The same-section scope (Otzaria's SameSection, see `section_scope`):
    /// every slot (or `min_groups` of them) anywhere in one section of the
    /// host's, the words spread over its lines; the hits are the lines
    /// holding a query word in such a section. Distance, order, gaps and
    /// proximity do not apply (as Otzaria); phrase alternatives still add
    /// their own lines; `cross_line` has no meaning here and is ignored.
    /// With `books` a section's lines are those in the books given (give a
    /// notes book with its book); with `position_ranges`, those in a range and
    /// the ones a range's edge cuts off the section. The same for the negative
    /// scope (`ExcludeSpec::same_section`).
    /// Needs an index with section ids.
    pub same_section: bool,
    /// Word-level descriptors (issue #21 follow-up): on an index with
    /// positions every hit's best window, decided from the positions, is a
    /// [`WordWindow`](crate::WordWindow) ([`SearchResult::word_windows`](crate::SearchResult::word_windows)),
    /// and [`SearchResult::finish_windows`](crate::SearchResult::finish_windows) turns it plus the line text into
    /// the final snippet without searching for the window again. When a rule
    /// of the search needs the positions (a distance, an order, a text-level
    /// negative) the windows are decided during the search; otherwise only
    /// the hits asked read their positions, when asked. Off (default): costs nothing.
    pub word_windows: bool,
    /// Otzaria's user regex of the `Line` kind (the whole wrapped query,
    /// `/.../`), matched on each line's TEXT over the library
    /// (`search::_regex::line::library`): the hits are candidates from the
    /// pattern's fixed words (every line in scope when none is selective),
    /// streamed in catalog order (generation order when asked), and the
    /// host's texts decide them (`count_needs_text`: the session's locate
    /// gives a matching line's every match, None otherwise; `count_batch`
    /// counts exactly). The groups, word options, distance, negative words
    /// and phrase alternatives are unused; book filters, position ranges,
    /// skip positions, resume and sources apply.
    pub line_regex: Option<String>,
    /// Resume (FtsLib's `afterPosition`): only lines at catalog positions
    /// strictly after this one; None = from the start. Positions are the
    /// catalog order, so a catalog-order search resumed after its last
    /// delivered line continues exactly where it stopped. Applied while
    /// collecting (a sorted segment seeks straight to the first doc past
    /// it), to the cross-line hits and to a line regex's lines alike, so
    /// totals and counts are those of the rest. Costs nothing when None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_position: Option<u64>,
    /// The order identity a resume continues (issue #12): the
    /// [`SearchInfo::order_stamp`](crate::SearchInfo::order_stamp) of the search whose pages are resumed.
    /// With `after_position` set, a stamp that differs from the index's
    /// current one (the index was rebuilt or updated between the pages, so
    /// positions may have moved) fails with [`Error::StaleResume`] instead
    /// of silently skipping or repeating hits; the host restarts the search.
    /// None: no check (FtsLib's behaviour). Ignored without `after_position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_stamp: Option<String>,
    /// The expansion cap: how many index terms one query word (walk,
    /// wildcard, fuzzy, `%`, regex word) may expand to, one cap across all
    /// segments, shortest first (the exact word typed always kept). Default
    /// 2000 (FtsLib's); 0 = uncapped. Hitting it sets the truncated flag.
    pub max_expanded_terms: usize,
    /// Otzaria's fuzzy mode with its magic dictionary loaded
    /// (`build_lexical_fuzzy_query`): relevance scores the fuzzy slots as
    /// its lexical query does (see `crate::search::order`). Recall is the
    /// slots' own. Off: its plain fuzzy builder's score.
    #[serde(default)]
    pub lexical_fuzzy: bool,
    /// Relevance order on an index without positions: fuzzy mode's adjacency
    /// boost (the typed words within one word of each other, Otzaria's
    /// `exact_phrase_boost`) is left out of the scores instead of falling back
    /// to catalog order; the words it reads are returned
    /// ([`SearchResult::text_phrase`](crate::SearchResult::text_phrase)) for the caller to decide from the line
    /// texts (the hybrid session's fuzzy side). Not part of the JSON request.
    #[serde(skip)]
    pub fuzzy_phrase_from_texts: bool,
    /// Which indexes of the set the search reads (issue #44, see
    /// [`LineIndex::attach_peers`](crate::LineIndex::attach_peers)).
    pub sources: crate::index::lines::Sources,
    /// Opt-in per-hit score (default off, free when off): every hit carries
    /// its BM25 score (`SearchResult::scores`), computed over the statistics
    /// of the whole union searched (the library and every attached user
    /// index: identical to one combined index), the order staying the
    /// requested one (the hits are all collected first, so the first hit
    /// arrives after the collection). See `order::bm25_scores`.
    /// Not combined with `order: Relevance` (whose scores are Otzaria's).
    pub with_scores: bool,
    /// With [`Self::with_scores`] (the combined search's full-text side): at most this many
    /// hits, best score first, ties in the requested order (score, then the order's keys, then
    /// collection order), sorted as far as they are read (the first places at once, the rest
    /// when the stream reaches them). Only lines the semantic key can name (book ids within 32
    /// bits) are kept. The result holds no more than these: the rest are dropped when scored,
    /// or, when the positions still decide the hits (a phrase, a distance), as soon as this
    /// many passed. Not part of the JSON request.
    #[serde(skip)]
    pub by_score: Option<usize>,
    /// Set by [`LineIndex::count`](crate::LineIndex::count): only the totals
    /// are wanted. When every hit the query yields passes (no text or
    /// positions decide them, no cross-line pass), the hits are counted as
    /// the scorer yields them, per book, and never collected. Not part of
    /// the JSON request.
    #[serde(skip)]
    pub count_only: bool,
    /// With [`Self::with_scores`]: BM25 as Otzaria's exact-mode lexical candidates score
    /// ([`Self::otzaria_scores`]): each word once per line (its term queries carry no
    /// frequencies), or words adjacent in order as one exact phrase (its phrase query: the
    /// phrase's occurrences in the line, the words' IDFs summed). The combined search's
    /// `plain_fusion`. Not part of the JSON request.
    #[serde(skip)]
    pub term_freq_one: bool,
    /// See [`SearchOptions::max_hits`]. None = every hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hits: Option<u64>,
}

impl SearchRequest {
    /// How the BM25 scores follow Otzaria's (`term_freq_one`): every word once per line, or,
    /// for words adjacent in order (gaps all 0, or a word distance of 0, in order), one exact
    /// phrase as its phrase query scores.
    pub(crate) fn otzaria_scores(&self) -> crate::search::order::OtzariaScores {
        use crate::search::order::OtzariaScores;
        if !self.term_freq_one {
            return OtzariaScores::Off;
        }
        let adjacent = self.groups.len() > 1
            && match &self.proximity {
                // the typed rule lowered (issue #55 item 117)
                Some(ProximitySpec::Ordered { gaps }) => gaps.iter().all(|&x| x == 0),
                Some(_) => false,
                None => {
                    (self.require_ordered
                        && match &self.gaps {
                            Some(g) => g.iter().all(|&x| x == 0),
                            None => self.max_word_distance == Some(0),
                        })
                        // the whole query one quoted phrase, adjacent (issue #55 item 117)
                        || (self.required_phrases.len() == 1
                            && self.required_phrases[0].len() == self.groups.len()
                            && self.required_phrase_gaps.iter().flatten().all(|&x| x == 0))
                }
            };
        if adjacent { OtzariaScores::Phrase } else { OtzariaScores::Words }
    }
}

impl Default for SearchRequest {
    fn default() -> Self {
        SearchRequest {
            groups: Vec::new(),
            max_word_distance: None,
            require_ordered: false,
            context_words: DEFAULT_CONTEXT_WORDS,
            gaps: None,
            min_groups: None,
            proximity: None,
            exclude: None,
            phrase_alternatives: Vec::new(),
            phrase_alternative_gaps: Vec::new(),
            required_phrases: Vec::new(),
            required_phrase_gaps: Vec::new(),
            books: None,
            position_ranges: None,
            skip_positions: None,
            decline_over_cap: false,
            cap_in_scope: false,
            bm25_relevance: false,
            order: ResultsOrder::Catalog,
            book_generations: Vec::new(),
            base_books: Vec::new(),
            relevance_params: Default::default(),
            vocalized: false,
            cross_line: false,
            same_section: false,
            word_windows: false,
            line_regex: None,
            after_position: None,
            resume_stamp: None,
            max_expanded_terms: crate::DEFAULT_MAX_EXPANDED_TERMS,
            lexical_fuzzy: false,
            fuzzy_phrase_from_texts: false,
            sources: Default::default(),
            with_scores: false,
            by_score: None,
            count_only: false,
            term_freq_one: false,
            max_hits: None,
        }
    }
}

/// Otzaria's negative query (`apply_advanced_negative_query`): the words to
/// exclude, run as a query of their own with its own distance, order and
/// spacing, always with every word required (a partial negative would veto
/// any line carrying one of its words). A line matching it is dropped.
///
/// How it is applied: one word, or several with no distance/order limit,
/// or per-pair `gaps` (span query, needs positions) are excluded in the
/// query itself. Several words bound by `max_word_distance` /
/// `require_ordered` are checked on the line text when a snippet is
/// located (the same way the positive filters work), so such lines are
/// still in `hits` and come back as `None` from `locate`.
///
/// Section-scoped exclusion (Otzaria's SameSection negative scope):
/// `same_section` drops every line of a section that holds every negative
/// word (each anywhere in it), through the index's section ids.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExcludeSpec {
    /// AND across groups, OR within a group's expansion (as `groups`).
    pub groups: Vec<GroupSpec>,
    /// Words allowed between the excluded words. None = anywhere in the line.
    pub max_word_distance: Option<usize>,
    /// The excluded words must appear in this order.
    pub require_ordered: bool,
    /// Per-pair spacing for the excluded words (needs positions).
    pub gaps: Option<Vec<u32>>,
    /// Otzaria's proximity for the excluded words (its negative distance /
    /// customSpacing / any order). When set, `max_word_distance`,
    /// `require_ordered` and `gaps` are ignored. With positions it is
    /// excluded in the query (span query); without, on the line text.
    pub proximity: Option<ProximitySpec>,
    /// Whole phrases ORed with the negative query (Otzaria's acronym
    /// expansion of the negative words), each as
    /// [`SearchRequest::phrase_alternatives`]: adjacent, in order, all
    /// words. A line carrying one is dropped: in the query (one word, or a
    /// span query with positions) or, without positions, on the text.
    pub phrase_alternatives: Vec<Vec<GroupSpec>>,
    /// Vocalized negative (Otzaria builds the negative on its vocalized
    /// field when nikud / te'amim matching is on for it): only a line that
    /// carries an attached mark is excluded (its phrase alternatives too).
    /// Needs `keep_marks`.
    pub vocalized: bool,
    /// Otzaria's SameSection negative scope: a section holding every
    /// negative word (each anywhere in it; a phrase alternative: its words
    /// anywhere in it) is dropped whole: none of its lines is a hit.
    /// Distance, order, gaps and proximity do not apply then. A line with
    /// no section id is a section of its own. Needs an index with section ids.
    pub same_section: bool,
    /// With `same_section`: each of `section_phrases` and each phrase
    /// alternative counts only where its words are adjacent and in order
    /// (a span query; needs positions). Off: each word anywhere in the section.
    pub same_section_adjacent: bool,
    /// With `same_section_adjacent`: the negative words' quoted phrases, as
    /// slot lists (copies of their `groups` slots), each required adjacent
    /// and in order somewhere in the section besides every word of `groups`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub section_phrases: Vec<Vec<GroupSpec>>,
}

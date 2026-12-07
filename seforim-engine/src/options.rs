//! The public search API: one [`SearchOptions`] object.
//!
//! The query is a string in FtsLib's syntax (`*` `?` `%` `~N` `|` stay in
//! it); every word option is a plain field that applies to every word, and
//! [`SearchOptions::words`] overrides any of them for one word (by its place
//! in the query as typed, from 0) and adds alternative words for its slot: Otzaria's
//! `wordOptions` / `alternativeWords`. The engine builds the walks itself, one
//! per word with all its options; callers never pick walks or slot kinds.
//!
//! [`SearchOptions::to_request`] lowers it to the low-level
//! [`SearchRequest`] (kept for hosts that build slots themselves).

use std::collections::BTreeMap;

use hebrew_fts::walk::required_marks_form;
use hebrew_fts::{tokenize_query, QueryTerm, QueryToken, WordKind, DEFAULT_CONTEXT_WORDS};
use serde::{Deserialize, Serialize};

use crate::relevance::ResultsOrder;
use crate::search::{ExcludeSpec, GroupSpec, KtivRulesSpec, ProximitySpec, SearchRequest, TypoModeSpec, WalkOptionsSpec};
use crate::{Error, Result};

/// Otzaria's `LEXICAL_FUZZY_PHRASE_SLOP`: the words a quoted phrase of its
/// lexical fuzzy mode allows between neighbours.
pub(crate) const LEXICAL_FUZZY_PHRASE_SLOP: u32 = 1;

/// A search: the query string and the options of every word.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    /// TRANSITIONAL (appendix H): FtsLib syntax: words AND-ed; `a | b` one
    /// slot; `*` `?` wildcard; `word~N` fuzzy (N ≤ 2); `%word` / `word%`
    /// FtsLib's grammar tables. Set this or `terms`, never both.
    pub query: String,
    /// The words of the search with their flags (appendix H): no query
    /// syntax is read. Each entry is one typed word (its place = the index
    /// [`ProximitySpec`] gaps count by); its flags override the word options
    /// below. Words with `exclude` form the negative query. Set this or
    /// `query`, never both (an error otherwise).
    pub terms: Vec<WordSpec>,
    /// A line regex (a pattern crossing spaces, or with `^` / `$` / `\b`),
    /// the flag form of the wrapped query Otzaria's user regex reads as its
    /// Line kind: not a library search (the search rejects it, see
    /// `SearchRequest::line_regex`); it runs in one book's text.
    pub line_regex: Option<String>,

    // ── Word options: every word, unless `words` overrides ──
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
    /// Index terms must match as written (off: also by their quote-free form).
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
    /// Limits (Otzaria). None = the walk's defaults.
    pub prefix_max_letters: Option<u32>,
    pub suffix_max_letters: Option<u32>,
    pub part_of_word_max_letters: Option<u32>,
    pub grammar_prefix_max_letters: Option<u32>,

    /// Per-word overrides by word index: the place, from 0, of the word as
    /// the user typed it (`query` cut on space / tab / CR / LF and `|`; `|`
    /// is not a word; a word the engine drops keeps its place). A typed word
    /// the separators split (maqaf, punctuation, Hebrew/Latin) gives its
    /// override and alternatives to every part. JSON keys are strings:
    /// `{"1": {...}}`.
    pub words: BTreeMap<usize, WordOptions>,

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
    /// Otzaria's negative query: lines with these words are dropped. Its
    /// words take the word options above as their default and have their
    /// own per-word overrides (`ExcludeOptions::words`).
    pub exclude: Option<ExcludeOptions>,
    /// Filtered search: only these book ids. None = every book.
    pub books: Option<Vec<u64>>,
    /// Whole phrases ORed with the query (Otzaria's acronym expansion).
    pub phrase_alternatives: Vec<PhraseOptions>,
    /// Otzaria's user regex: a query wrapped in `/.../` is a regex (see
    /// `hebrew_fts::user_regex`). Off (the default, FtsLib's behaviour): the
    /// query is plain text whatever its slashes.
    pub user_regex: bool,
    /// The order of the hits (Otzaria's `ResultsOrder`): `"catalog"`
    /// (default, costs nothing), `"relevance"` or `"generation"`.
    pub order: ResultsOrder,
    /// For `"generation"`: `[[book_id, generation_order], ...]` from the
    /// host (Otzaria's per-book `generationOrder`); books absent come last.
    pub book_generations: Vec<(u64, u32)>,
    /// For `"relevance"`: the base book ids (the host's `isBaseBook`), first
    /// within each tier (issue #6). Ignored by the other orders.
    pub base_books: Vec<u64>,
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
    /// Otzaria's `distance` / `any_order` under `proximity` (which carries
    /// its customSpacing when set): the negative query's default rule, as
    /// Otzaria's negativeDistance defaults to its distance and its negative
    /// custom spacing to none. None: taken from `proximity`.
    pub proximity_base: Option<ProximityBase>,
    /// Filtered search by catalog position: inclusive `[first, last]`
    /// ranges (see `SearchRequest::position_ranges`). None = every position.
    pub position_ranges: Option<Vec<(u64, u64)>>,
    /// Catalog positions the caller already holds (see
    /// `SearchRequest::skip_positions`). None = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_positions: Option<crate::search::PositionSet>,
    /// Decline instead of truncating (see `SearchRequest::decline_over_cap`).
    pub decline_over_cap: bool,
    /// FtsLib's substring query (`FindSubstringCandidates`, issue G-K1):
    /// every whitespace word of `query` is cut into terms by the indexer's
    /// own tokenizer and each term becomes one slot of EVERY dictionary term
    /// containing it (no affix budget); all slots required, in any order and
    /// distance, on one line. A word with no indexable term declines the
    /// search. The word options, distance, order, negative query, phrase
    /// alternatives and user regex do not apply. The hits are a superset:
    /// the host confirms the exact substring on the text.
    pub substring: bool,
    /// Which indexes the search reads (issue #44): the library, the
    /// attached user index, or both (default; the library alone when no
    /// user index is attached).
    pub sources: crate::user_docs::Sources,
    /// Only documents under these paths (a folder or a file, whole segments,
    /// `\\` or `/`) of the user indexes; none = no filter. Library lines never match.
    pub path_prefixes: Option<Vec<String>>,
    /// Each hit carries its BM25 score over the union's global statistics (see
    /// `SearchRequest::with_scores`); the order stays the requested one.
    pub with_scores: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            query: String::new(),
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
            words: BTreeMap::new(),
            max_word_distance: None,
            require_ordered: false,
            min_groups: None,
            word_match: None,
            context_words: DEFAULT_CONTEXT_WORDS,
            proximity: None,
            exclude: None,
            books: None,
            phrase_alternatives: Vec::new(),
            user_regex: false,
            order: ResultsOrder::Catalog,
            book_generations: Vec::new(),
            base_books: Vec::new(),
            cross_line: false,
            same_section: false,
            word_windows: false,
            after_position: None,
            resume_stamp: None,
            max_expanded_terms: hebrew_fts::DEFAULT_MAX_EXPANDED_TERMS,
            lexical_fuzzy: false,
            proximity_base: None,
            position_ranges: None,
            skip_positions: None,
            decline_over_cap: false,
            substring: false,
            sources: Default::default(),
            path_prefixes: None,
            with_scores: false,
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
    /// Extra words for this word's slot (Otzaria's alternativeWords),
    /// searched with this word's options. A string is in the query syntax on
    /// the `query` path and a plain word on the `terms` path; a [`WordSpec`]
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
    /// instead of the request's `max_expanded_terms` (0 = uncapped).
    pub max_expanded_terms: Option<usize>,
    /// This word (and its alternatives) as a fuzzy word at this edit
    /// distance, 0 to 2 (Otzaria's smart fuzzy query, `build_smart_fuzzy_query`).
    /// Distance 0 is Otzaria's distance-0 fuzzy word: the word itself,
    /// quotes zero-width, or its quote-free form; no spelling variants. None:
    /// the word as typed (its own `~N`, if any).
    pub fuzzy_distance: Option<u8>,

    // ── Word kind and role (appendix H; read on the `terms` path only) ──
    /// A `*` / `?` pattern searched instead of the word's text (FtsLib's
    /// wildcard): a sub-word holding `*` / `?` is a wildcard, the others
    /// literals. The word's options apply as on the query path: a wildcard
    /// sub-word reads the quote, nikud / te'amim and ktiv options (and the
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

/// Otzaria's plain `distance` and `any_order` under the query's rule
/// (its `customSpacing` aside): the negative query's default rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProximityBase {
    pub distance: u32,
    pub any_order: bool,
}

/// The negative query (Otzaria's negativeQuery). Options are per word: a
/// negative word is a word like any other, with the global word options of
/// [`SearchOptions`] as its default and its own overrides and alternatives
/// in `words` (Otzaria's negativeSearchOptions / negativeAlternativeWords).
/// There is no separate global option set for the negative query: a host
/// with one (Otzaria's negativeGlobalSearchOptions) writes it onto every
/// negative word.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExcludeOptions {
    /// Words (query syntax) that must not appear; all of them, together.
    pub query: String,
    /// Per-word overrides of `query`'s words, by typed-word index, with the
    /// same rule and fields as [`SearchOptions::words`] (alternatives join
    /// the word's slot).
    pub words: BTreeMap<usize, WordOptions>,
    /// Whole phrases ORed with the negative query (Otzaria's acronym
    /// expansion of the negative words): a line carrying any of them, as
    /// a phrase, is dropped too.
    pub phrase_alternatives: Vec<PhraseOptions>,
    pub max_word_distance: Option<usize>,
    pub require_ordered: bool,
    /// Per typed word of `query`, as [`SearchOptions::proximity`]. None
    /// (with no `max_word_distance` / `require_ordered`) = the positive
    /// query's rule, as Otzaria's negativeDistance defaults to its distance:
    /// an any-order distance as is, an ordered rule with one distance for
    /// every pair; per-pair custom spacing is not inherited. Without a
    /// proximity, the query's `max_word_distance` / `require_ordered`.
    pub proximity: Option<ProximitySpec>,
    /// Otzaria's SameSection negative scope: a section holding every
    /// negative word is dropped whole (see `ExcludeSpec::same_section`).
    pub same_section: bool,
}

/// A whole-phrase alternative: its words adjacent, in order, all required,
/// matched as written (plus the quote option).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PhraseOptions {
    pub query: String,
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
            match_nikud: self.match_nikud,
            match_teamim: self.match_teamim,
            prefix_max_letters: self.prefix_max_letters,
            suffix_max_letters: self.suffix_max_letters,
            part_of_word_max_letters: self.part_of_word_max_letters,
            grammar_prefix_max_letters: self.grammar_prefix_max_letters,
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
        // Otzaria's limit ("fuzzy distance is limited to 2"), refused as it does
        let mut words: Vec<&WordOptions> =
            self.words.values().chain(self.exclude.iter().flat_map(|e| e.words.values())).collect();
        fn nested<'w>(w: &'w WordOptions, out: &mut Vec<&'w WordOptions>) {
            out.push(w);
            for f in w.alternatives.iter().chain(&w.unmarked_alternatives) {
                if let WordForm::Word(spec) = f {
                    nested(&spec.options, out);
                }
            }
        }
        for t in &self.terms {
            nested(&t.options, &mut words);
        }
        if let Some(d) =
            words.iter().filter_map(|w| w.fuzzy_distance).find(|&d| d > hebrew_fts::query_parser::MAX_FUZZY_DISTANCE)
        {
            return Err(Error::Unsupported(format!("fuzzy distance is limited to 0..=2, got {d}")));
        }
        let with_terms;
        let this = if self.terms.is_empty() {
            self
        } else {
            with_terms = self.terms_options()?;
            &with_terms
        };
        let mut request = this.to_request_inner(keep_marks)?;
        request.sources = self.sources;
        request.path_prefixes = self.path_prefixes.clone();
        request.with_scores = self.with_scores;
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
    /// `proximity` and an `exclude` set when a word is negative.
    fn terms_options(&self) -> Result<SearchOptions> {
        let invalid = |m: String| Error::Tantivy(tantivy::TantivyError::InvalidArgument(m));
        if !self.query.is_empty() {
            return Err(invalid("set `query` or `terms`, not both".into()));
        }
        if self.user_regex {
            return Err(invalid("`user_regex` reads the query string: with `terms`, set `regex` on the word".into()));
        }
        if !self.words.is_empty() {
            return Err(invalid("`words` overrides words of `query`: with `terms`, set the flags on the word".into()));
        }
        if self.exclude.as_ref().is_some_and(|e| !e.query.is_empty() || !e.words.is_empty()) {
            return Err(invalid("with `terms`, a negative word is a word with `exclude` (not `exclude.query` / `exclude.words`)".into()));
        }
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
        for p in patterns {
            word_regex(p)?;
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
        Ok(out)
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

    fn to_request_inner(&self, keep_marks: bool) -> Result<SearchRequest> {
        if let Some(pattern) = &self.line_regex {
            // a line regex is not a library search (see `SearchRequest::line_regex`)
            return Ok(SearchRequest {
                line_regex: Some(pattern.clone()),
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
            let texts: Vec<&str> = if self.terms.is_empty() {
                self.query.split_whitespace().collect()
            } else {
                self.positive_terms().iter().flat_map(|t| t.text.split_whitespace()).collect()
            };
            for word in texts {
                let mut fragments = Vec::new();
                hebrew_fts::scanner::scan(word, |term, span| {
                    if hebrew_fts::chars::is_indexable_len(span.term_bytes) {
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
                word_windows: self.word_windows,
                after_position: self.after_position,
                resume_stamp: self.resume_stamp.clone(),
                max_expanded_terms: self.max_expanded_terms,
                ..Default::default()
            });
        }
        // A user regex `/.../` (Otzaria): the whole query is the regex, on
        // its own: no word options, negative query or grouping. Each word
        // is a term set; several are AND-ed (distance options apply). An
        // invalid pattern is searched as plain text, as Otzaria's app does.
        if self.terms.is_empty() && self.user_regex && hebrew_fts::user_regex::is_wrapped(&self.query) {
            match hebrew_fts::user_regex::parse(&self.query) {
                Ok(re) => {
                    // Each word its own regex walk, AND-ed like plain words
                    // (not Otzaria's adjacent ordered Sequence): distance and
                    // order only from the query's distance options.
                    let n = re.words.len();
                    if let Some(ProximitySpec::Ordered { gaps }) = &self.proximity {
                        if gaps.len() + 1 != n.max(1) {
                            return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                                "proximity gaps must have one entry per consecutive pair of regex words: {} words, {} gaps",
                                n,
                                gaps.len()
                            ))));
                        }
                    }
                    return Ok(SearchRequest {
                        groups: re.words.into_iter().map(|pattern| GroupSpec::Regex { pattern }).collect(),
                        context_words: self.context_words,
                        proximity: if n > 1 { self.proximity.clone() } else { None },
                        max_word_distance: self.max_word_distance,
                        require_ordered: self.require_ordered,
                        books: self.books.clone(),
                        position_ranges: self.position_ranges.clone(),
                        skip_positions: self.skip_positions.clone(),
                        decline_over_cap: self.decline_over_cap,
                        order: self.order,
                        book_generations: self.book_generations.clone(),
                        base_books: self.base_books.clone(),
                        cross_line: self.cross_line,
                        word_windows: self.word_windows,
                        after_position: self.after_position,
                        resume_stamp: self.resume_stamp.clone(),
                        max_expanded_terms: self.max_expanded_terms,
                        ..Default::default()
                    });
                }
                // Otzaria's Line kind: not a library search (the search
                // rejects it, see `SearchRequest::line_regex`; it runs in one
                // book's text); a pattern that cannot compile is searched as
                // plain text, as an invalid one.
                Err(hebrew_fts::UserRegexError::LineKind) => {
                    if hebrew_fts::user_regex::parse_line(&self.query).is_ok() {
                        return Ok(SearchRequest {
                            line_regex: Some(self.query.clone()),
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
                }
                Err(hebrew_fts::UserRegexError::Invalid(_)) => {}
            }
        }
        let global = self.global();
        let global_vocalized = global.match_nikud || global.match_teamim;
        let positive = self.positive_terms();
        let vocalized = global_vocalized
            || self
                .words
                .values()
                .chain(positive.iter().map(|t| &t.options))
                .any(|w| w.match_nikud == Some(true) || w.match_teamim == Some(true));
        // Quoted phrases (Otzaria's rule, see `hebrew_fts::quoted_phrases`):
        // their words are searched as written. In Otzaria's lexical fuzzy
        // mode (`lexical_fuzzy`) a quoted word keeps its own slot (fuzzy,
        // dictionary forms) and the phrase allows one word between
        // neighbours (its `lexical_fuzzy_phrase_query`, slop 1).
        let quoted = if self.terms.is_empty() { hebrew_fts::quoted_phrases(&self.query) } else { self.term_phrases() };
        let fuzzy_phrases = self.lexical_fuzzy;
        let phrase_gap: u32 = if fuzzy_phrases { LEXICAL_FUZZY_PHRASE_SLOP } else { 0 };
        let literal: Vec<usize> = if fuzzy_phrases { Vec::new() } else { quoted.iter().flatten().copied().collect() };
        let words = if self.terms.is_empty() {
            typed_from_query(&self.query, keep_marks, |i| match self.words.get(&i) {
                Some(w) => (w.apply(global), Some(w)),
                None => (global, None),
            })
        } else {
            typed_from_specs(&positive, global, keep_marks)
        };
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
            let mut request = self.lower_rest(keep_marks, global, vocalized)?;
            request.groups = groups;
            request.proximity = proximity;
            // Otzaria's lexical fuzzy phrase is per line
            request.cross_line = !fuzzy_phrases;
            request.same_section = false;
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
            let mut seen = std::collections::HashSet::new();
            let groups: Vec<GroupSpec> = main
                .searched_groups()
                .into_iter()
                .filter(|g| seen.insert(serde_json::to_string(g).unwrap_or_default()))
                .collect();
            let mut request = self.lower_rest(keep_marks, global, vocalized)?;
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
        let mut request = self.lower_rest(keep_marks, global, vocalized)?;
        request.groups = groups;
        request.max_word_distance = self.max_word_distance;
        request.require_ordered = self.require_ordered;
        request.min_groups = if self.word_match.is_some() { None } else { self.min_groups };
        request.proximity = proximity;
        request.required_phrases = required_phrases;
        request.required_phrase_gaps = required_gaps;
        Ok(request)
    }

    /// Everything of the request but the main query's slots and their
    /// distance, order and partial-matching rules (left at their defaults).
    fn lower_rest(&self, keep_marks: bool, global: WalkOptionsSpec, vocalized: bool) -> Result<SearchRequest> {
        let global_vocalized = global.match_nikud || global.match_teamim;
        let exclude = match &self.exclude {
            Some(e) => {
                // per word, exactly as the positive words: the global
                // options are the default, `e.words` the word's own
                let negative = self.negative_terms();
                let ex = if self.terms.is_empty() {
                    slots(&e.query, keep_marks, |i| match e.words.get(&i) {
                        Some(w) => (w.apply(global), Some(w)),
                        None => (global, None),
                    })
                } else {
                    lower_words(typed_from_specs(&negative, global, keep_marks), keep_marks, &[])
                };
                // No rule of its own: the positive query's (Otzaria's
                // `negativeDistance ?? distance` with the query's any order;
                // its negative custom spacing defaults to none).
                let own_rule = e.proximity.is_some() || e.max_word_distance.is_some() || e.require_ordered;
                // (FtsLib's distance / order fields, when the positive
                // query has no proximity, are inherited as they are; the
                // user's rule is kept even when a whole quoted phrase
                // replaces it for the positive query, as Otzaria passes
                // its distance to the negative query then too)
                let (max_word_distance, require_ordered) = if own_rule || self.proximity_base.is_some() || self.proximity.is_some() {
                    (e.max_word_distance, e.require_ordered)
                } else {
                    (self.max_word_distance, self.require_ordered)
                };
                let inherited = if !own_rule {
                    match self.proximity_base {
                        Some(b) if b.any_order => Some(ProximitySpec::AnyOrder { distance: b.distance }),
                        Some(b) => Some(ProximitySpec::Ordered {
                            gaps: vec![b.distance; ex.typed.len().saturating_sub(1)],
                        }),
                        None => self.proximity.as_ref().and_then(|p| inherited_proximity(p, ex.typed.len())),
                    }
                } else {
                    None
                };
                let (groups, proximity) = match e.proximity.as_ref().or(inherited.as_ref()) {
                    Some(p) => (ex.searched_groups(), Some(ex.lower(p)?)),
                    None => (ex.groups.clone(), None),
                };
                Some(ExcludeSpec {
                    proximity,
                    groups,
                    max_word_distance,
                    require_ordered,
                    gaps: None,
                    phrase_alternatives: phrases(&e.phrase_alternatives, keep_marks),
                    // Otzaria: `voc.or(options_vocalized_flags(negative_search_options))`
                    vocalized: global_vocalized
                        || e.words
                            .values()
                            .chain(negative.iter().map(|t| &t.options))
                            .any(|w| w.match_nikud == Some(true) || w.match_teamim == Some(true)),
                    same_section: e.same_section,
                })
            }
            None => None,
        };
        let phrase_alternatives = phrases(&self.phrase_alternatives, keep_marks);
        Ok(SearchRequest {
            groups: Vec::new(),
            max_word_distance: None,
            require_ordered: false,
            context_words: self.context_words,
            gaps: None,
            min_groups: None,
            exclude,
            phrase_alternatives,
            required_phrases: Vec::new(),
            required_phrase_gaps: Vec::new(),
            proximity: None,
            books: self.books.clone(),
            position_ranges: self.position_ranges.clone(),
            skip_positions: self.skip_positions.clone(),
            decline_over_cap: self.decline_over_cap,
            order: self.order,
            book_generations: self.book_generations.clone(),
            base_books: self.base_books.clone(),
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
            path_prefixes: self.path_prefixes.clone(),
            with_scores: self.with_scores,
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
            match_nikud: self.match_nikud.unwrap_or(base.match_nikud),
            match_teamim: self.match_teamim.unwrap_or(base.match_teamim),
            prefix_max_letters: self.prefix_max_letters.or(base.prefix_max_letters),
            suffix_max_letters: self.suffix_max_letters.or(base.suffix_max_letters),
            part_of_word_max_letters: self.part_of_word_max_letters.or(base.part_of_word_max_letters),
            grammar_prefix_max_letters: self.grammar_prefix_max_letters.or(base.grammar_prefix_max_letters),
        }
    }
}

/// Phrase alternatives as slot lists: each phrase's words matched as
/// written (plus its quote option).
fn phrases(list: &[PhraseOptions], keep_marks: bool) -> Vec<Vec<GroupSpec>> {
    list.iter()
        .map(|p| {
            let o = WalkOptionsSpec { ignore_quotes: p.ignore_quotes, ..Default::default() };
            slots(&p.query, keep_marks, |_| (o, None)).groups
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
            // the divine name in its other spellings (issue #39, always on):
            // the word's options but no ktiv variants (FtsLib adds the
            // ketiv variants of the typed word only), ORed in the slot
            let name_options = WalkOptionsSpec { ktiv_male_haser: false, ..o };
            let names: Vec<GroupSpec> = hebrew_fts::divine_names::divine_name_alternatives(&word)
                .into_iter()
                .map(|word| GroupSpec::Word { word, options: name_options })
                .collect();
            with_variants(GroupSpec::Word { word, options: o }, names)
        }
        QueryTerm::Unindexed(word) => GroupSpec::Unindexed { word },
        QueryTerm::Wildcard(pattern) => {
            let pattern = required_marks_form(&pattern, o.match_nikud, o.match_teamim);
            // spelling variants are other letters: the typed marks have no
            // place on them (Otzaria), so they match mark-free
            let plain = hebrew_fts::chars::strip_term_marks(&pattern);
            let variants: Vec<GroupSpec> = match (o.ktiv_male_haser, star_core(&plain)) {
                (true, Some((lead, core, trail))) => ktiv_variants(core, o.ktiv_rules)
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
            if word.chars().any(hebrew_fts::chars::is_term_mark) {
                // the exact form with its typed marks, or a typo variant mark-free
                let exact = GroupSpec::Word { word, options: exact_options(o) };
                GroupSpec::Any { alternatives: [exact, fuzzy].into_iter().chain(twin).collect() }
            } else {
                with_variants(fuzzy, twin.into_iter().collect())
            }
        }
        QueryTerm::Grammar { word, prefixes, suffixes } => {
            let variants: Vec<GroupSpec> = if o.ktiv_male_haser {
                ktiv_variants(&word, o.ktiv_rules)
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

/// A quoted phrase's word options: none of the expansions, only the base
/// word model's rules (quotes, nikud / te'amim).
fn exact_options(o: WalkOptionsSpec) -> WalkOptionsSpec {
    WalkOptionsSpec {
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
    if !word.chars().any(hebrew_fts::chars::is_term_quote) {
        return None;
    }
    let clean: String = word.chars().filter(|&c| !hebrew_fts::chars::is_term_quote(c)).collect();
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
    match hebrew_fts::word_terms(&word, WordKind::Plain, keep_marks).into_iter().next() {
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

/// The ktiv male / haser variants of `word`, the word itself left out.
fn ktiv_variants(word: &str, rules: KtivRulesSpec) -> Vec<String> {
    match rules {
        KtivRulesSpec::FtsLib => hebrew_fts::ftslib_ketiv::ftslib_ketiv_variants(
            word,
            hebrew_fts::ftslib_ketiv::FTSLIB_KTIV_MAX_VARIANTS,
        ),
        KtivRulesSpec::Otzaria => {
            hebrew_fts::variants::ktiv_male_haser_variants(word).into_iter().filter(|v| v != word).collect()
        }
    }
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

/// The positive query's proximity rule for a negative query of `typed`
/// typed words: its any-order distance as is, an ordered rule when its gaps
/// are one distance (that distance for every negative pair). Per-pair
/// custom spacing is not inherited (Otzaria's negative custom spacing
/// defaults to none, and the plain distance under it is not in the
/// request), nor a resolved `Window`.
fn inherited_proximity(p: &ProximitySpec, typed: usize) -> Option<ProximitySpec> {
    match p {
        ProximitySpec::AnyOrder { distance } => Some(ProximitySpec::AnyOrder { distance: *distance }),
        ProximitySpec::Ordered { gaps } => {
            let d = *gaps.first()?;
            gaps.iter()
                .all(|&g| g == d)
                .then(|| ProximitySpec::Ordered { gaps: vec![d; typed.saturating_sub(1)] })
        }
        ProximitySpec::Window { .. } => None,
    }
}

/// What one sub-word or alternative searches before its options apply.
#[derive(Debug, Clone)]
enum Term {
    Query(QueryTerm),
    Regex(String),
}

/// An alternative of a typed word, resolved: its terms, options and fuzzy
/// distance (a string alternative takes its word's; a [`WordSpec`] its own).
#[derive(Debug, Clone)]
struct Alt {
    terms: Vec<Term>,
    options: WalkOptionsSpec,
    fuzzy: Option<u8>,
    unmarked: bool,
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
    /// A `|` before it (query syntax): its first searching sub-word joins
    /// the previous slot.
    joins_previous: bool,
    alternatives: Vec<Alt>,
    /// Dictionary forms: one plain word each, and whether it is marked.
    forms: Vec<(String, bool)>,
    cap: Option<usize>,
    fuzzy: Option<u8>,
}

impl Typed {
    fn bare(terms: Vec<Option<Term>>, options: WalkOptionsSpec) -> Self {
        Typed { terms, options, joins_previous: false, alternatives: Vec::new(), forms: Vec::new(), cap: None, fuzzy: None }
    }
}

/// How the strings of a word (alternatives, forms) are read: in the query
/// syntax (the transitional `query` path) or as plain words (`terms`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strings {
    Syntax,
    Plain,
}

/// The searching terms of a string alternative / form.
fn string_terms(text: &str, strings: Strings, keep_marks: bool) -> Vec<QueryTerm> {
    match strings {
        Strings::Syntax => tokenize_query(text, keep_marks)
            .into_iter()
            .filter_map(|t| match t {
                QueryToken::Word { term, .. } => term,
                QueryToken::Pipe => None,
            })
            .collect(),
        Strings::Plain => hebrew_fts::word_terms(text, WordKind::Plain, keep_marks).into_iter().flatten().collect(),
    }
}

/// A [`WordSpec`]'s own terms by its kind flags (no syntax read).
fn spec_terms(spec: &WordSpec, keep_marks: bool) -> Vec<Term> {
    let o = &spec.options;
    if let Some(re) = &o.regex {
        // checked by `terms_options`: one word's pattern
        return vec![Term::Regex(word_regex(re).unwrap_or_else(|_| re.clone()))];
    }
    let (text, kind) = match (&o.wildcard, o.ftslib_grammar) {
        (Some(p), _) => (p.as_str(), WordKind::Wildcard),
        (None, Some(g)) if g.prefixes || g.suffixes => {
            (spec.text.as_str(), WordKind::Grammar { prefixes: g.prefixes, suffixes: g.suffixes })
        }
        _ => (spec.text.as_str(), WordKind::Plain),
    };
    hebrew_fts::word_terms(text, kind, keep_marks).into_iter().flatten().map(Term::Query).collect()
}

/// One word's regex (no slashes) as the engine's term pattern (Otzaria's
/// user regex rules: folded, case-insensitive). Errors when it is invalid
/// or not one word.
fn word_regex(pattern: &str) -> Result<String> {
    match hebrew_fts::user_regex::parse(&format!("/{pattern}/")) {
        Ok(re) if re.words.len() == 1 => Ok(re.words.into_iter().next().unwrap_or_default()),
        Ok(_) | Err(hebrew_fts::UserRegexError::LineKind) => Err(Error::Unsupported(format!(
            "a word's regex matches one word (several words: several words; a line pattern: `line_regex`): {pattern:?}"
        ))),
        Err(e) => Err(Error::Unsupported(format!("invalid regex {pattern:?}: {e}"))),
    }
}

/// A word's string or [`WordSpec`] alternatives (and unmarked ones),
/// resolved against the word's options `o` and fuzzy distance.
fn alternatives_of(w: &WordOptions, o: WalkOptionsSpec, strings: Strings, keep_marks: bool) -> Vec<Alt> {
    let mut out = Vec::new();
    for (list, unmarked) in [(&w.alternatives, false), (&w.unmarked_alternatives, true)] {
        for form in list {
            out.push(match form {
                WordForm::Text(t) => Alt {
                    terms: string_terms(t, strings, keep_marks).into_iter().map(Term::Query).collect(),
                    options: o,
                    // (as before: the word's fuzzy distance reaches its marked alternatives only)
                    fuzzy: if unmarked { None } else { w.fuzzy_distance },
                    unmarked,
                },
                WordForm::Word(spec) => Alt {
                    terms: spec_terms(spec, keep_marks),
                    options: spec.options.apply(o),
                    fuzzy: if unmarked { None } else { spec.options.fuzzy_distance },
                    unmarked,
                },
            });
        }
    }
    out
}

/// A word's dictionary forms: each one index term (Otzaria's
/// to_index_term): a form of several words, or that is no plain word, is
/// not a form.
fn forms_of(w: &WordOptions, strings: Strings, keep_marks: bool) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for (list, marked) in [(&w.lexical_forms, true), (&w.unmarked_lexical_forms, false)] {
        for form in list {
            let terms = match form {
                WordForm::Text(t) if strings == Strings::Syntax => {
                    let mut tokens = tokenize_query(t, keep_marks).into_iter();
                    match (tokens.next(), tokens.next()) {
                        (Some(QueryToken::Word { term: Some(t), .. }), None) => vec![t],
                        _ => Vec::new(),
                    }
                }
                WordForm::Text(t) => string_terms(t, strings, keep_marks),
                WordForm::Word(spec) => hebrew_fts::word_terms(&spec.text, WordKind::Plain, keep_marks).into_iter().flatten().collect(),
            };
            if let [QueryTerm::Word(word)] = terms.as_slice() {
                out.push((word.clone(), marked));
            }
        }
    }
    out
}

/// The typed words of a query string (the transitional `query` path):
/// [`tokenize_query`]'s tokens by typed word, `word(i)` giving typed word
/// i's options and overrides.
fn typed_from_query<'a>(
    query: &str,
    keep_marks: bool,
    word: impl Fn(usize) -> (WalkOptionsSpec, Option<&'a WordOptions>),
) -> Vec<Typed> {
    let mut out: Vec<Typed> = Vec::new();
    let mut pipe = false;
    for token in tokenize_query(query, keep_marks) {
        let (index, term) = match token {
            QueryToken::Pipe => {
                pipe = true;
                continue;
            }
            QueryToken::Word { index, term } => (index, term),
        };
        while out.len() <= index {
            let i = out.len();
            let (o, w) = word(i);
            let mut t = Typed::bare(Vec::new(), o);
            t.joins_previous = std::mem::take(&mut pipe);
            if let Some(w) = w {
                t.alternatives = alternatives_of(w, o, Strings::Syntax, keep_marks);
                t.forms = forms_of(w, Strings::Syntax, keep_marks);
                t.cap = w.max_expanded_terms;
                t.fuzzy = w.fuzzy_distance;
            }
            out.push(t);
        }
        out[index].terms.push(term.map(Term::Query));
    }
    out
}

/// The typed words of `terms` (no syntax read), `global` the default
/// options.
fn typed_from_specs(specs: &[&WordSpec], global: WalkOptionsSpec, keep_marks: bool) -> Vec<Typed> {
    specs
        .iter()
        .map(|spec| {
            let w = &spec.options;
            let o = w.apply(global);
            let mut terms: Vec<Option<Term>> = spec_terms(spec, keep_marks).into_iter().map(Some).collect();
            if terms.is_empty() {
                terms.push(None);
            }
            Typed {
                terms,
                options: o,
                joins_previous: false,
                alternatives: alternatives_of(w, o, Strings::Plain, keep_marks),
                forms: forms_of(w, Strings::Plain, keep_marks),
                cap: w.max_expanded_terms,
                fuzzy: w.fuzzy_distance,
            }
        })
        .collect()
}

/// The slots of a query string with `word(i)` per typed word.
fn slots<'a>(query: &str, keep_marks: bool, word: impl Fn(usize) -> (WalkOptionsSpec, Option<&'a WordOptions>)) -> Slots {
    lower_words(typed_from_query(query, keep_marks, word), keep_marks, &[])
}

/// The ONE lowering, typed words to slots: FtsLib's grouping
/// (`QueryParser.Parse`): a `|` joins its neighbours into one OR slot; a
/// word that cannot search is skipped without breaking a pending `|`. A
/// typed word's options and alternatives go to every sub-word cut from it;
/// the alternatives join the sub-word's slot (and stand for the word when it
/// cannot search itself); the unmarked alternatives too, each as a
/// [`GroupSpec::Unmarked`] member. The typed words in `literal` (a quoted
/// phrase's words) are searched as written: the word itself, its operators
/// (`*` `?` `~N` `%`) dropped, no alternatives, and of its options only the
/// base word model's (quotes, nikud / te'amim).
fn lower_words(words: Vec<Typed>, keep_marks: bool, literal: &[usize]) -> Slots {
    let mut groups = Vec::new();
    let mut typed: Vec<Option<(usize, usize)>> = vec![None; words.len()];
    let mut pending: Vec<GroupSpec> = Vec::new();
    let mut last_was_pipe = false;
    let flush = |pending: &mut Vec<GroupSpec>, groups: &mut Vec<GroupSpec>| match pending.len() {
        0 => {}
        1 => groups.push(pending.pop().unwrap()),
        _ => groups.push(GroupSpec::Any { alternatives: std::mem::take(pending) }),
    };
    for (index, word) in words.into_iter().enumerate() {
        if word.joins_previous {
            last_was_pipe = true;
        }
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
            Term::Regex(pattern) => GroupSpec::Regex { pattern: pattern.clone() },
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
            push_slot(&mut members, index, &mut typed, &mut pending, &mut groups, &mut last_was_pipe, &flush);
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

/// Adds one sub-word's members as a slot (or to the pending `|` slot).
fn push_slot(
    members: &mut Vec<GroupSpec>,
    index: usize,
    typed: &mut [Option<(usize, usize)>],
    pending: &mut Vec<GroupSpec>,
    groups: &mut Vec<GroupSpec>,
    last_was_pipe: &mut bool,
    flush: &dyn Fn(&mut Vec<GroupSpec>, &mut Vec<GroupSpec>),
) {
    if !*last_was_pipe {
        flush(pending, groups);
    }
    // the slot `pending` becomes
    let slot = groups.len();
    typed[index] = Some(match typed[index] {
        Some((first, _)) => (first, slot),
        None => (slot, slot),
    });
    pending.append(members);
    *last_was_pipe = false;
}


#[cfg(test)]
mod tests {
    use super::*;

    /// The per-word `fuzzy_distance` is 0..=2 (Otzaria refuses a larger
    /// distance, "fuzzy distance is limited to 2"), on a negative word too;
    /// distance 0 on a word with a quote ORs the quote-free form's walk
    /// (Otzaria's distance-0 token clause), not with ignored quotes or
    /// without a quote.
    #[test]
    fn word_fuzzy_distance_range_and_quote_free_twin() {
        let fuzzy = |q: &str, d: u8, ignore_quotes: bool| {
            let mut o = SearchOptions { ignore_quotes, ..crate::test_syntax::opts_plain(q) };
            o.terms[0].options.fuzzy_distance = Some(d);
            o
        };
        assert!(matches!(fuzzy("abcd", 3, false).to_request(false), Err(Error::Unsupported(_))));
        let r = fuzzy("abcd", 2, false).to_request(false).unwrap();
        assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 2, .. }));
        let mut negative = crate::test_syntax::opts_plain("abcd");
        negative.terms.extend(crate::test_syntax::negative("efgh"));
        negative.terms[1].options.fuzzy_distance = Some(3);
        assert!(matches!(negative.to_request(false), Err(Error::Unsupported(_))));
        // distance 0: no quote, one group; a quote, the twin
        let r = fuzzy("abcd", 0, false).to_request(false).unwrap();
        assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 0, .. }));
        let r = fuzzy("ab\"cd", 0, false).to_request(false).unwrap();
        let GroupSpec::Any { alternatives } = &r.groups[0] else { panic!("{:?}", r.groups[0]) };
        assert!(matches!(&alternatives[0], GroupSpec::Fuzzy { word, distance: 0, .. } if word == "ab\"cd"));
        assert!(matches!(&alternatives[1], GroupSpec::Word { word, options } if word == "abcd" && !options.exact_quotes));
        let r = fuzzy("ab\"cd", 0, true).to_request(false).unwrap();
        assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 0, ignore_quotes: true, .. }));
        // a distance above 0 reaches the quote-free form with one edit
        let r = fuzzy("ab\"cd", 1, false).to_request(false).unwrap();
        assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 1, .. }));
    }

    /// `ktiv_rules: "ftslib"` (here per word) makes a wildcard core's
    /// variants FtsLib's `KetivExpander` output, in its order.
    #[test]
    fn ktiv_rules_ftslib_uses_ftslib_variants() {
        let word = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let json = format!(
            r#"{{"terms":[{{"text":"*{word}*","wildcard":"*{word}*","ktiv_rules":"ftslib"}}],"ktiv_male_haser":true}}"#
        );
        let o: SearchOptions = serde_json::from_str(&json).unwrap();
        assert_eq!(o.ktiv_rules, KtivRulesSpec::Otzaria);
        let want: Vec<String> = hebrew_fts::ftslib_ketiv::ftslib_ketiv_variants(word, 40)
            .into_iter()
            .map(|v| format!("*{v}*"))
            .collect();
        match &o.to_request(false).unwrap().groups[0] {
            GroupSpec::Any { alternatives } => {
                let got: Vec<String> = alternatives[1..]
                    .iter()
                    .map(|a| match a {
                        GroupSpec::Wildcard { pattern, .. } => pattern.clone(),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                assert_eq!(got, want);
            }
            other => panic!("{other:?}"),
        }
    }

    /// FtsLib 71162c83: with ktiv on, a star-only wildcard core and a `%`
    /// word take their spelling variants (ORed); off, the slot is unchanged.
    #[test]
    fn ktiv_varies_wildcard_cores_and_grammar_words() {
        // shin lamed vav final-mem: a haser variant exists (vav dropped)
        let word = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let lower = |q: String, ktiv: bool| {
            let o = SearchOptions { ktiv_male_haser: ktiv, ..crate::test_syntax::opts_plain(&q) };
            o.to_request(false).unwrap().groups
        };
        let g = lower(format!("*{word}*"), true);
        match &g[0] {
            GroupSpec::Any { alternatives } => {
                assert!(alternatives.len() > 1);
                assert!(matches!(&alternatives[0], GroupSpec::Wildcard { pattern, .. } if *pattern == format!("*{word}*")));
                assert!(alternatives[1..].iter().all(|a| matches!(a, GroupSpec::Wildcard { pattern, .. } if pattern.starts_with('*') && pattern.ends_with('*'))));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&lower(format!("*{word}*"), false)[0], GroupSpec::Wildcard { .. }));
        // a `?` pattern is not a star-only core: unchanged
        assert!(matches!(&lower(format!("{word}?"), true)[0], GroupSpec::Wildcard { .. }));
        assert!(matches!(&lower(format!("%{word}"), true)[0], GroupSpec::Any { .. }));
        assert!(matches!(&lower(format!("%{word}"), false)[0], GroupSpec::Grammar { .. }));
        assert_eq!(star_core("**ab*"), Some(("**", "ab", "*")));
        assert_eq!(star_core("a*b"), None);
    }

    /// Issue #10: a negative query with no rule of its own takes the
    /// positive query's (Otzaria's negativeDistance ?? distance).
    #[test]
    fn exclude_proximity_defaults_to_the_positive_rule() {
        let (a, b, c) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}");
        // the negative words: three, as terms; `three()` holds the rest
        let neg3 = || crate::test_syntax::negative(&format!("{a} {b} {c}"));
        let three = ExcludeOptions::default;
        let ex = |e: ExcludeOptions, p: Option<ProximitySpec>| {
            let mut o = SearchOptions { proximity: p, exclude: Some(e), ..crate::test_syntax::opts_plain(&format!("{a} {b}")) };
            o.terms.extend(neg3());
            o.to_request(false).unwrap().exclude.unwrap().proximity
        };
        let ordered = |g: Vec<u32>| Some(ProximitySpec::Ordered { gaps: g });
        // one distance: every negative pair
        assert_eq!(ex(three(), ordered(vec![2])), ordered(vec![2, 2]));
        // any order: its distance, resolved for three words
        assert_eq!(
            ex(three(), Some(ProximitySpec::AnyOrder { distance: 3 })),
            Some(ProximitySpec::AnyOrder { distance: 3 })
        );
        // none on the positive query: anywhere in the line
        assert_eq!(ex(three(), None), None);
        // its own rule wins, and so do its own distance / order fields
        let own = ExcludeOptions { proximity: ordered(vec![0, 1]), ..three() };
        assert_eq!(ex(own, ordered(vec![2])), ordered(vec![0, 1]));
        let dist = ExcludeOptions { max_word_distance: Some(4), ..three() };
        assert_eq!(ex(dist, ordered(vec![2])), None);
        // per-pair custom spacing is not inherited
        let mut o = SearchOptions {
            proximity: ordered(vec![0, 3]),
            exclude: Some(three()),
            ..crate::test_syntax::opts_plain(&format!("{a} {b} {c}"))
        };
        o.terms.extend(neg3());
        assert_eq!(o.to_request(false).unwrap().exclude.unwrap().proximity, None);
        // FtsLib's distance / order fields are inherited as they are
        let mut o = SearchOptions {
            max_word_distance: Some(5),
            require_ordered: true,
            exclude: Some(three()),
            ..crate::test_syntax::opts_plain(&format!("{a} {b}"))
        };
        o.terms.extend(neg3());
        let e = o.to_request(false).unwrap().exclude.unwrap();
        assert_eq!((e.max_word_distance, e.require_ordered, e.proximity), (Some(5), true, None));
        // the base rule under a custom spacing (Otzaria's distance / any
        // order): the negative default, also for a one-word query
        let based = |query: String, p: Option<ProximitySpec>, any_order: bool| {
            let mut o = SearchOptions {
                proximity: p,
                proximity_base: Some(ProximityBase { distance: 3, any_order }),
                exclude: Some(three()),
                ..crate::test_syntax::opts_plain(&query)
            };
            o.terms.extend(neg3());
            o.to_request(false).unwrap().exclude.unwrap().proximity
        };
        assert_eq!(based(format!("{a} {b} {c}"), ordered(vec![0, 3]), false), ordered(vec![3, 3]));
        assert_eq!(based(a.to_string(), None, false), ordered(vec![3, 3]));
        assert_eq!(based(format!("{a} {b} {c}"), ordered(vec![0, 3]), true), Some(ProximitySpec::AnyOrder { distance: 3 }));
    }

    fn word_of(g: &GroupSpec) -> (&str, WalkOptionsSpec) {
        match g {
            GroupSpec::Word { word, options } => (word, *options),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn globals_overrides_and_alternatives() {
        let word1 = WordOptions {
            grammar_prefixes: Some(false),
            part_of_word: Some(true),
            alternatives: vec!["ספר".into()],
            ..Default::default()
        };
        let mut o = SearchOptions {
            grammar_prefixes: true,
            ignore_quotes: true,
            ..crate::test_syntax::opts_plain("משה תורה שלו* | אבג~")
        };
        o.terms[1].options = word1;
        let r = o.to_request(false).unwrap();
        assert_eq!(r.groups.len(), 3);
        let (w, opts) = word_of(&r.groups[0]);
        assert_eq!(w, "משה");
        assert!(opts.grammar_prefixes && opts.ignore_quotes && !opts.part_of_word);
        let GroupSpec::Any { alternatives } = &r.groups[1] else { panic!() };
        let (w, opts) = word_of(&alternatives[0]);
        assert_eq!(w, "תורה");
        assert!(!opts.grammar_prefixes && opts.part_of_word && opts.ignore_quotes);
        let (w, alt_opts) = word_of(&alternatives[1]);
        assert_eq!(w, "ספר");
        assert!(alt_opts.part_of_word);
        let GroupSpec::Any { alternatives } = &r.groups[2] else { panic!() };
        assert!(matches!(&alternatives[0], GroupSpec::Wildcard { pattern, ignore_quotes: true } if pattern == "שלו*"));
        assert!(matches!(&alternatives[1], GroupSpec::Fuzzy { distance: 1, ignore_quotes: true, .. }));
    }

    /// The transitional `query` path (appendix H): its JSON shape.
    #[test]
    fn json_shape() {
        let o: SearchOptions = serde_json::from_str(
            r#"{"query":"משה תורה","ktiv_male_haser":true,"words":{"0":{"ktiv_male_haser":false,"alternatives":["משֶה"]}},
               "proximity":{"mode":"any_order","distance":2},"exclude":{"query":"סיני"},
               "phrase_alternatives":[{"query":"רבי משה"}]}"#,
        )
        .unwrap();
        let r = o.to_request(false).unwrap();
        let GroupSpec::Any { alternatives } = &r.groups[0] else { panic!() };
        assert!(!word_of(&alternatives[0]).1.ktiv_male_haser);
        assert!(word_of(&r.groups[1]).1.ktiv_male_haser);
        assert_eq!(r.exclude.unwrap().groups.len(), 1);
        assert_eq!(r.phrase_alternatives[0].len(), 2);
        assert_eq!(r.context_words, DEFAULT_CONTEXT_WORDS);
    }

    /// The transitional `query` path (appendix H): typed-word indexes.
    #[test]
    fn typed_word_index_reaches_every_sub_word() {
        // word 1 is typed as one word and split in two (maqaf); word 2 is
        // split at a comma; the override of word 3 must
        // not shift onto a sub-word
        let mut words = BTreeMap::new();
        words.insert(1, WordOptions { part_of_word: Some(true), ..Default::default() });
        words.insert(3, WordOptions { ktiv_male_haser: Some(true), ..Default::default() });
        let o = SearchOptions { query: "משה אשר־שמע abc,שלום תורה".into(), words, ..Default::default() };
        let r = o.to_request(false).unwrap();
        let got: Vec<_> = r.groups.iter().map(|g| { let (w, o) = word_of(g); (w.to_string(), o.part_of_word, o.ktiv_male_haser) }).collect();
        assert_eq!(
            got,
            [
                ("משה".into(), false, false),
                ("אשר".into(), true, false),
                ("שמע".into(), true, false),
                ("abc".into(), false, false),
                ("שלום".into(), false, false),
                ("תורה".into(), false, true),
            ]
        );
    }

    /// The transitional `query` path (appendix H): typed-word indexes.
    #[test]
    fn dropped_words_merge_their_gaps() {
        let prox = |q: &str, p: ProximitySpec| {
            SearchOptions { query: q.into(), proximity: Some(p), ..Default::default() }.to_request(false).map(|r| r.proximity.unwrap())
        };
        // a no-letter word in the middle: g0 + g1
        assert_eq!(
            prox("משה , תורה", ProximitySpec::Ordered { gaps: vec![2, 3] }).unwrap(),
            ProximitySpec::Ordered { gaps: vec![5] }
        );
        // one-letter words and digit runs are slots of their own
        assert_eq!(
            prox("משה ו 12 תורה", ProximitySpec::Ordered { gaps: vec![2, 3, 4] }).unwrap(),
            ProximitySpec::Ordered { gaps: vec![2, 3, 4] }
        );
        // leading / trailing dropped words take their gap with them; a split
        // typed word is adjacent; an OR slot uses the gap after its last word
        assert_eq!(
            prox(". משה|תורה אשר־שמע , ספר ;", ProximitySpec::Ordered { gaps: vec![9, 9, 1, 4, 2, 9] }).unwrap(),
            ProximitySpec::Ordered { gaps: vec![1, 0, 6] }
        );
        // wrong gap count (per typed word) is an error
        assert!(prox("משה , תורה", ProximitySpec::Ordered { gaps: vec![2] }).is_err());
        // any order: Otzaria's window for 3 words minus the dropped word
        assert_eq!(
            prox("משה , תורה", ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
            ProximitySpec::Window { max_span: 2 * 3 - 1 }
        );
        assert_eq!(
            prox("משה תורה", ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
            ProximitySpec::AnyOrder { distance: 2 }
        );
        // a word too long to be indexed keeps its one position: g0 + 1 + g1
        let long = "\u{05D0}".repeat(64);
        assert_eq!(
            prox(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), ProximitySpec::Ordered { gaps: vec![2, 3] }).unwrap(),
            ProximitySpec::Ordered { gaps: vec![6] }
        );
        // leading / trailing: its gap leaves with it
        assert_eq!(
            prox(&format!("{long} \u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4} {long}"), ProximitySpec::Ordered { gaps: vec![5, 2, 7] }).unwrap(),
            ProximitySpec::Ordered { gaps: vec![2] }
        );
        assert_eq!(
            prox(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
            ProximitySpec::Window { max_span: 2 * 3 - 1 }
        );
        // without a proximity it stays a skipped slot (counted in word distance)
        let r = SearchOptions { query: format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), ..Default::default() }
            .to_request(false)
            .unwrap();
        assert_eq!(r.groups.len(), 3);
        assert!(matches!(r.groups[1], GroupSpec::Unindexed { .. }));
        let r = SearchOptions {
            query: format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"),
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
            ..Default::default()
        }
        .to_request(false)
        .unwrap();
        assert_eq!(r.groups.len(), 2);
        // the negative query lowers its own proximity the same way
        let o = SearchOptions {
            query: "משה".into(),
            exclude: Some(ExcludeOptions {
                query: "סיני - הר".into(),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 1] }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(o.to_request(false).unwrap().exclude.unwrap().proximity, Some(ProximitySpec::Ordered { gaps: vec![1] }));
    }

    /// The transitional `query` path (appendix H): its JSON shape.
    #[test]
    fn exclude_words_are_words_with_their_own_options() {
        // typed word 1 of the negative query is split by a maqaf: its
        // override and alternative reach both parts; word 2 inherits
        let o: SearchOptions = serde_json::from_str(
            "{\"query\":\"\u{05D0}\u{05D1}\",\"grammar_prefixes\":true,\"exclude\":{\"query\":\"\u{05D2}\u{05D3} \u{05D4}\u{05D5}\u{05D6}\u{05BE}\u{05D7}\u{05D8} \u{05D9}\u{05DB}\",\
             \"words\":{\"1\":{\"grammar_prefixes\":false,\"part_of_word\":true,\"alternatives\":[\"\u{05DC}\u{05DE}\"]}},\
             \"phrase_alternatives\":[{\"query\":\"\u{05E0}\u{05E1} \u{05E2}\u{05E4}\",\"ignore_quotes\":true},{\"query\":\"\"}]}}",
        )
        .unwrap();
        let ex = o.to_request(false).unwrap().exclude.unwrap();
        assert_eq!(ex.groups.len(), 4);
        let (w, opts) = word_of(&ex.groups[0]);
        assert_eq!(w, "\u{05D2}\u{05D3}");
        assert!(opts.grammar_prefixes && !opts.part_of_word);
        let GroupSpec::Any { alternatives } = &ex.groups[1] else { panic!("{:?}", ex.groups[1]) };
        assert_eq!(word_of(&alternatives[0]).0, "\u{05D4}\u{05D5}\u{05D6}");
        assert_eq!(word_of(&alternatives[1]).0, "\u{05DC}\u{05DE}");
        let GroupSpec::Any { alternatives } = &ex.groups[2] else { panic!("{:?}", ex.groups[2]) };
        assert_eq!(word_of(&alternatives[0]).0, "\u{05D7}\u{05D8}");
        for a in alternatives {
            let o = word_of(a).1;
            assert!(!o.grammar_prefixes && o.part_of_word);
        }
        let (w, opts) = word_of(&ex.groups[3]);
        assert_eq!(w, "\u{05D9}\u{05DB}");
        assert!(opts.grammar_prefixes && !opts.part_of_word);
        // phrase alternatives: literal words with their quote option; an
        // empty phrase is dropped
        assert_eq!(ex.phrase_alternatives.len(), 1);
        let (w, opts) = word_of(&ex.phrase_alternatives[0][1]);
        assert_eq!(w, "\u{05E2}\u{05E4}");
        assert!(opts.ignore_quotes && !opts.grammar_prefixes);
    }

    #[test]
    fn word_match_counts_searched_slots() {
        let min = |q: &str, m: WordMatchSpec| {
            SearchOptions { word_match: Some(m), ..crate::test_syntax::opts_plain(&q) }.to_request(false).unwrap().min_groups
        };
        // a no-letter word is not a slot: most of 3 slots = 2
        assert_eq!(min("משה , תורה ספר", WordMatchSpec::MostWords), Some(2));
        assert_eq!(min("משה , תורה ספר", WordMatchSpec::AnyWord), Some(1));
        assert_eq!(min("משה , תורה ספר", WordMatchSpec::All), None);
        assert_eq!(min("משה , תורה ספר", WordMatchSpec::AtLeast { count: 3 }), None);
        assert_eq!(min("משה , תורה ספר", WordMatchSpec::AtLeast { count: 0 }), Some(1));
        // a one-letter word is a slot: most of 4 slots = 3
        assert_eq!(min("משה ו תורה ספר", WordMatchSpec::MostWords), Some(3));
        let j: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"א"},{"text":"ב"}],"word_match":{"mode":"at_least","count":2}}"#).unwrap();
        assert_eq!(j.word_match, Some(WordMatchSpec::AtLeast { count: 2 }));
    }
}

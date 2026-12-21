//! Search: one tantivy BooleanQuery of per-group walks, every matching line
//! with its placement in catalog order (or the requested order), and a [`SnippetSession`] holding the
//! groups' matched words (from the sinks) for FtsLib snippet location over
//! the texts the host fetches.
//!
//! Section: `streamed_hits` (a search whose hits a producer thread streams in batches).

use crate::{
    ExactTermsQuery, HebrewFuzzyQuery, HebrewRegexQuery, HebrewWalkQuery, HebrewWildcardQuery, PreparedQueryGroups,
    Proximity, SnippetWindowLocator, WalkOptions, DEFAULT_CONTEXT_WORDS,
};
use serde::{Deserialize, Serialize};
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::columnar::Column;
use std::sync::Arc;

use tantivy::query::{
    BooleanQuery, MatchedTermsSink, Occur, Query, SpanQuery, SpanTermSource,
};
use tantivy::{DocId, Score, SegmentOrdinal, SegmentReader};

use crate::search::_cross_line::{self as cross_line, CrossInput, CrossMatcher, CrossRule};
use crate::index::fm_index::expansion;
use crate::search::_same_section::{self as same_section, DocSetQuery, SectionColumns, SectionKey};
use crate::index::fm_index::FmIndex;
use crate::index::lines::LineIndex;
use crate::search::options::SearchOptions;
use crate::search::order::{self, ResultsOrder};
use crate::{Error, Result};

/// Cancels a running search from another thread (Otzaria's
/// `cancel_lexical_search`). Cheap to clone; every clone shares one flag. A
/// token cannot be reset: a new search takes a new token. Checked before
/// the query weight (the walks), per segment, every 4096 collected docs,
/// and per chunk of every snippet locate / count batch; a cancelled call
/// returns [`Error::Cancelled`].
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<std::sync::atomic::AtomicBool>);

/// Walks `scorer` from its current doc to the end, calling `step(doc,
/// alive)` for every doc (alive = not deleted: `for_each_no_score` and a
/// raw scorer do not skip deleted docs) and checking `cancel` every 4096
/// docs. `step` returning `Break` stops before consuming that doc. Returns
/// the doc it stopped at (`TERMINATED` when spent). The one alive-checked
/// drain every hand-walked scorer goes through.
pub(crate) fn drain_alive(
    scorer: &mut dyn tantivy::DocSet,
    alive: Option<&tantivy::fastfield::AliveBitSet>,
    cancel: Option<&CancelToken>,
    mut step: impl FnMut(DocId, bool) -> std::ops::ControlFlow<()>,
) -> Result<DocId> {
    let mut doc = scorer.doc();
    let mut seen = 0u32;
    while doc != tantivy::TERMINATED {
        if step(doc, alive.is_none_or(|a| a.is_alive(doc))).is_break() {
            break;
        }
        seen = seen.wrapping_add(1);
        if seen % 4096 == 0 {
            CancelToken::check(cancel)?;
        }
        doc = scorer.advance();
    }
    Ok(doc)
}

impl CancelToken {
    /// A token that is not cancelled.
    pub fn new() -> CancelToken {
        CancelToken::default()
    }

    /// Asks the search holding this token to stop. Returns at once.
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether [`cancel`](Self::cancel) has been called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The shared flag (for a tantivy operation that takes one).
    pub fn flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.0.clone()
    }

    pub(crate) fn check(token: Option<&CancelToken>) -> Result<()> {
        if token.is_some_and(|t| t.is_cancelled()) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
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
    /// capped at 2000 terms. Distance is clamped to 2 (tantivy's DFA limit;
    /// FtsLib allowed 3). A word with marks left (vocalized matching, needs
    /// `keep_marks`) matches its typo variants only, mark-free (Otzaria):
    /// [`SearchOptions`](crate::SearchOptions) ORs it with the exact form's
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
    /// first. `pattern` is a word of [`crate::UserRegex`].
    Regex { pattern: String },
    /// FtsLib's substring fragment (`FindSubstringCandidates`, issue G-K1):
    /// EVERY dictionary term containing `fragment` at any place, with no
    /// affix budget, read off the FM sidecar (quotes and marks ignored, as
    /// the sidecar's text). An empty fragment (a word with no indexable
    /// term) or an index without a usable sidecar cannot be answered: the
    /// search is declined ([`SearchResult::declined`]). Over the cap: the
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

/// Serializable mirror of [`crate::TypoMode`]: which typo behaviour
/// `spelling_errors` uses. JSON `"otzaria"` (default) / `"full_edit1"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypoModeSpec {
    /// Exactly Otzaria: the Levenshtein-1 scan for a lone 4+-letter word
    /// with typo as its only option, Otzaria's sampled list otherwise.
    #[default]
    Otzaria,
    /// Edit distance 1 in every combination (≥4 letters).
    #[serde(rename = "full_edit1")]
    FullEdit1,
}

/// Serializable mirror of [`crate::KtivRules`]: which rules
/// `ktiv_male_haser` uses. JSON `"otzaria"` (default) / `"ftslib"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KtivRulesSpec {
    /// Otzaria's vav / yod rules.
    #[default]
    Otzaria,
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
    /// Index terms must match as written (off: also by their quote-free form).
    pub exact_quotes: bool,
    pub spelling_errors: bool,
    /// Which typo behaviour `spelling_errors` uses.
    pub typo_mode: TypoModeSpec,
    /// Set by the engine: the word is one of several in the query.
    #[serde(skip)]
    pub phrase_word: bool,
    /// Otzaria's `match_nikud`: typed nikud required on its letter, untyped
    /// marks free (needs an index that keeps marks).
    pub match_nikud: bool,
    /// Otzaria's `match_taamim`: the same for te'amim.
    pub match_teamim: bool,
    /// Caller-set limits (Otzaria). Absent = the walk's defaults.
    pub prefix_max_letters: Option<u32>,
    pub suffix_max_letters: Option<u32>,
    pub part_of_word_max_letters: Option<u32>,
    pub grammar_prefix_max_letters: Option<u32>,
}

/// True when `group` has a [`GroupSpec::Unmarked`] member.
fn has_unmarked(group: &GroupSpec) -> bool {
    match group {
        GroupSpec::Unmarked { .. } => true,
        GroupSpec::Any { alternatives } => alternatives.iter().any(has_unmarked),
        GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => has_unmarked(group),
        _ => false,
    }
}

/// Sets `phrase_word` on every word of `group`.
fn mark_phrase_word(group: &mut GroupSpec) {
    match group {
        GroupSpec::Word { options, .. } => options.phrase_word = true,
        GroupSpec::Any { alternatives } => alternatives.iter_mut().for_each(mark_phrase_word),
        GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
            mark_phrase_word(group)
        }
        _ => {}
    }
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
                KtivRulesSpec::Otzaria => crate::KtivRules::Otzaria,
                KtivRulesSpec::FtsLib => crate::KtivRules::FtsLib,
            },
            part_of_word: s.part_of_word,
            advanced_prefixes: s.advanced_prefixes,
            advanced_suffixes: s.advanced_suffixes,
            ignore_quotes: s.ignore_quotes,
            exact_quotes: s.exact_quotes,
            spelling_errors: s.spelling_errors,
            typo_mode: match s.typo_mode {
                TypoModeSpec::Otzaria => crate::TypoMode::Otzaria,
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
    /// to. [`SearchOptions`](crate::SearchOptions) lowers its typed-word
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
    fn resolve(&self, group_count: usize) -> Result<Proximity> {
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
    /// its cap, the search returns no hit and [`SearchResult::declined`]
    /// instead of the capped (truncated) hits, so the host answers by
    /// reading the lines itself. A substring word that cannot be answered
    /// from the index (no indexable fragment, no FM sidecar) declines too,
    /// whatever this flag. Off (default): capped hits + the truncated flag.
    #[serde(default)]
    pub decline_over_cap: bool,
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
    /// Needs an index with section ids.
    pub same_section: bool,
    /// Word-level descriptors (issue #21 follow-up): on an index with
    /// positions every hit's best window, decided from the positions during
    /// the search, is kept as a [`WordWindow`] ([`SearchResult::word_windows`]),
    /// and [`SearchResult::finish_windows`] turns it plus the line text into
    /// the final snippet without searching for the window again. Every hit
    /// then reads its positions during the search (the decision does anyway
    /// whenever a text-level rule applies). Off (default): costs nothing.
    pub word_windows: bool,
    /// Otzaria's user regex of the `Line` kind (the whole wrapped query,
    /// `/.../`). Not a library search: a request carrying it is rejected
    /// with [`Error::Unsupported`]; the line kind runs in one book's text
    /// (a host's regex-in-book helper).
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
    /// [`SearchInfo::order_stamp`] of the search whose pages are resumed.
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
    /// ([`SearchResult::text_phrase`]) for the caller to decide from the line
    /// texts (the hybrid session's fuzzy side). Not part of the JSON request.
    #[serde(skip)]
    pub fuzzy_phrase_from_texts: bool,
    /// Which indexes of the set the search reads (issue #44, see
    /// [`LineIndex::attach_peers`]).
    pub sources: crate::index::lines::Sources,
    /// Opt-in per-hit score (default off, free when off): every hit carries
    /// its BM25 score (`SearchResult::scores`), computed over the statistics
    /// of the whole union searched (the library and every attached user
    /// index: identical to one combined index), the order staying the
    /// requested one (the hits are all collected first, so the first hit
    /// arrives after the collection). See `order::bm25_scores`.
    /// Not combined with `order: Relevance` (whose scores are Otzaria's).
    pub with_scores: bool,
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
            required_phrases: Vec::new(),
            required_phrase_gaps: Vec::new(),
            books: None,
            position_ranges: None,
            skip_positions: None,
            decline_over_cap: false,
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
}

/// One matching line (hits come in the requested order, catalog by default): only the ids the index keeps. The
/// host fetches its text (and any placement: line index, section) from
/// SQLite by `line_id` and locates the snippet through the session.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlacedHit {
    pub position: u64,
    pub line_id: u64,
    pub book_id: u64,
    /// Cross-line matching: the next line's id when the match may continue
    /// onto it (a cross-line hit, or an in-line candidate the text decides).
    /// The host then locates the hit with both texts
    /// ([`SnippetSession::locate_pair`]). None otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_line_id: Option<u64>,
}

/// Snippet flag: "…" before the window.
pub const SNIPPET_FLAG_LEADING_ELLIPSIS: u32 = 1;
/// Snippet flag: "…" after the window.
pub const SNIPPET_FLAG_TRAILING_ELLIPSIS: u32 = 2;

/// A located snippet that passed the match and word-distance filters
/// (FtsLib's descriptor, as copied onto `FtsHit`). Offsets are UTF-16 units
/// into the text the host passed in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snippet {
    /// Raw span of the tightest window (smaller = closer).
    pub score: usize,
    /// Words between the matched slots in the tightest window.
    pub word_distance: usize,
    /// Words the window spans after context expansion; fewer than the
    /// context means "short". What to do then is the host's business (the
    /// KitveiHakodesh host joins the line with its neighbours and locates
    /// again); the engine only locates the text it is given.
    pub window_word_count: usize,
    pub start: usize,
    pub end: usize,
    /// (start, length, termId) triples; termId indexes the session's term table.
    pub marks: Vec<u32>,
    pub flags: u32,
    /// A cross-line snippet: the offsets are into the two lines joined as
    /// `line + "\n" + next_line`, and this is the UTF-16 offset of that
    /// `\n` (the line break; a renderer shows it as `<br>`). None: an
    /// in-line snippet, offsets into the line itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_at: Option<usize>,
}

impl Snippet {
    /// True when the window holds fewer words than `context_words`.
    pub fn is_short(&self, context_words: usize) -> bool {
        self.window_word_count < context_words
    }
}

/// One search's matched-term strings, numbered in first-seen order.
#[derive(Debug, Default)]
struct TermTable {
    ids: std::collections::HashMap<String, u32>,
    terms: Vec<String>,
    sent: usize,
}

impl TermTable {
    fn id_of(&mut self, term: &str) -> u32 {
        if let Some(&id) = self.ids.get(term) {
            return id;
        }
        let id = self.terms.len() as u32;
        self.terms.push(term.to_string());
        self.ids.insert(term.to_string(), id);
        id
    }
}

/// The per-search state for snippet location: the prepared term→group map
/// (built once from the groups' sinks), the filters, and the term table.
pub struct SnippetSession {
    /// The main query's matcher (None when it cannot match), then one per
    /// phrase alternative. `locate` takes the first that passes.
    matchers: Vec<Matcher>,
    /// Main-query settings, used to build its matcher.
    original_group_count: usize,
    require_ordered: bool,
    max_word_distance: usize,
    /// Groups a window must cover (0 = all). See `SearchRequest::min_groups`.
    min_groups: usize,
    context_words: usize,
    keep_marks: bool,
    /// Text-level negative filters (see [`ExcludeSpec`]): the negative
    /// query and its phrase alternatives; a line any of them finds is dropped.
    negative: Vec<NegativeFilter>,
    terms: TermTable,
    locator: SnippetWindowLocator,
    /// One locator per `locate_many` worker, kept across batches.
    pool: Vec<SnippetWindowLocator>,
    /// True when some hits may fail the text-level checks (FtsLib's
    /// distance / order, proximity without positions, a looser phrase
    /// alternative, the text-level negative): an exact count then needs
    /// the lines' texts. False: every hit passes, the hit list is exact.
    count_needs_text: bool,
    /// The search's cancel token (None: not cancellable).
    cancel: Option<CancelToken>,
    /// Cross-line matching is on: a next line's text given with a hit may
    /// complete its match (see [`locate_pair`](Self::locate_pair)).
    cross_line: bool,
    /// An index with positions: the matched terms' postings, for
    /// [`try_locate_lines`](Self::try_locate_lines). None: text path only.
    positions: Option<crate::search::snippets::from_positions::PositionSource>,
    /// See [`force_positions`](Self::force_positions).
    force_positions: bool,
    /// Terms matched only by [`GroupSpec::Unmarked`] members: their marks
    /// are dropped. Empty (the usual case): nothing is checked.
    unmarked: std::collections::HashSet<String>,
    /// Each query group's matched index terms, by group (see
    /// [`group_terms`](Self::group_terms)).
    group_terms: Vec<Vec<String>>,
    /// See [`set_match_mode`](Self::set_match_mode).
    match_mode: crate::MatchMode,
    /// The locators pick the word-tightest window (an index with
    /// positions, issue #21; see `SnippetWindowLocator::set_word_span`).
    word_span: bool,
    /// See `SearchRequest::word_windows`.
    word_windows: bool,
}

/// Term id -> ordinal maps of a positioned locate (see `crate::search::snippets::from_positions`):
/// one per matcher and per negative filter. Empty: the text path.
#[derive(Clone, Copy, Default)]
pub(crate) struct TermMaps<'a> {
    pub matchers: &'a [Vec<u32>],
    pub negatives: &'a [Vec<u32>],
}

impl TermMaps<'_> {
    fn matcher(&self, i: usize) -> &[u32] {
        self.matchers.get(i).map_or(&[], |m| m.as_slice())
    }
    fn negative(&self, i: usize) -> &[u32] {
        self.negatives.get(i).map_or(&[], |m| m.as_slice())
    }
}

/// One way a line can match: prepared terms plus the filters to apply.
#[derive(Clone)]
pub(crate) struct Matcher {
    pub(crate) prepared: PreparedQueryGroups,
    original_group_count: usize,
    require_ordered: bool,
    max_word_distance: usize,
    min_groups: usize,
    /// Otzaria's proximity: replaces the three FtsLib filters above.
    proximity: Option<Proximity>,
    /// Across a line break, the rule a span query applied in-line (per-pair
    /// gaps, a phrase alternative) is checked on the joined text: the
    /// locator's own proximity, so both index flavours give the same
    /// cross-line hits. None: the in-line rule.
    cross_proximity: Option<Proximity>,
}

impl Matcher {
    /// A passing snippet with marks holding THIS matcher's term ordinals,
    /// over the text the locator last tokenized (`crossing`: two lines
    /// joined by `tokenize_pair`; the window must cross the break).
    /// `map`: the positioned locate's term map (see [`TermMaps`]).
    pub(crate) fn locate(&self, locator: &mut SnippetWindowLocator, crossing: bool, map: &[u32]) -> Option<Snippet> {
        if let Some(proximity) = self.cross_proximity.as_ref().filter(|_| crossing) {
            let d = locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity);
            return SnippetSession::raw(d, usize::MAX);
        }
        if let Some(proximity) = &self.proximity {
            let d = locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity);
            return SnippetSession::raw(d, usize::MAX);
        }
        locator.set_min_groups(self.min_groups);
        let d = locator.locate_tokenized_within(
            &self.prepared,
            map,
            self.require_ordered,
            self.original_group_count,
            self.max_word_distance,
        );
        SnippetSession::raw(d, self.max_word_distance)
    }
}

/// One hit's texts: the line, and the next line's when the match may
/// continue onto it (cross-line matching).
type HitText<'a> = (&'a str, Option<&'a str>);

/// First matcher that passes, with its index. The line alone first (an
/// in-line match wins); then, given the next line's text and cross-line
/// matching on, the two lines joined (the snippet's `break_at` set). The
/// negative filter reads the line alone (the hit's line, as the index-level
/// negative query).
fn locate_with(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    (text, next): HitText<'_>,
) -> Option<(usize, Snippet)> {
    if text.is_empty() {
        return None; // the locator never matches an empty text
    }
    // Scan the text once; the negative filter and every matcher reuse the
    // tokens (they depend on the text only, not on the query).
    locator.tokenize(text);
    locate_tokenized_with(matchers, negative, locator, (text, next), TermMaps::default())
}

/// [`locate_with`] over the text the locator already tokenized (plainly,
/// or from the positions with `maps`).
fn locate_tokenized_with(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    (text, next): HitText<'_>,
    maps: TermMaps<'_>,
) -> Option<(usize, Snippet)> {
    if negated(negative, locator, || crate::tokenizer::character_classifier::contains_attached_marks(text), maps) {
        return None;
    }
    if let Some(found) =
        matchers.iter().enumerate().find_map(|(i, m)| m.locate(locator, false, maps.matcher(i)).map(|s| (i, s)))
    {
        return Some(found);
    }
    let next = next.filter(|n| !n.is_empty())?;
    let at = locator.tokenize_pair(text, next);
    matchers.iter().enumerate().find_map(|(i, m)| {
        m.locate(locator, true, &[]).map(|mut s| {
            s.break_at = Some(at);
            (i, s)
        })
    })
}

/// True when the text-level negatives drop the tokenized line (an excluded
/// phrase present, a required one absent). `marked`: whether the line
/// carries an attached mark (asked only for a vocalized negative).
fn negated(
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    marked: impl Fn() -> bool,
    maps: TermMaps<'_>,
) -> bool {
    negative.iter().enumerate().any(|(i, n)| {
        // a vocalized negative sees only lines that carry a mark (Otzaria's
        // vocalized field)
        if n.required {
            return !n.excludes(locator, 0, maps.negative(i));
        }
        (!n.vocalized || marked()) && n.excludes(locator, 0, maps.negative(i))
    })
}

/// [`locate_tokenized_with`]'s decision for a line loaded from its index
/// positions ([`SnippetWindowLocator::tokenize_occurrences`]): the same
/// negatives and matchers, in-line only (issue #21, `crate::search::runner::streamed_hits`).
/// Whether a hit passes, decided on the tokens the locator holds (from the
/// index positions), with its word-level descriptor: the first matcher that
/// passes and its best window's word positions.
pub(crate) fn decide_tokenized(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    marked: bool,
    maps: TermMaps<'_>,
) -> Option<WordWindow> {
    if negated(negative, locator, || marked, maps) {
        return None;
    }
    for (i, m) in matchers.iter().enumerate() {
        if m.locate(locator, false, maps.matcher(i)).is_some() {
            // no window known: no descriptor (finishing then locates from the text)
            return Some(match locator.last_window_positions() {
                Some((left, right)) => WordWindow { matcher: i as u32, left: left as u32, right: right as u32 },
                None => WordWindow::NONE,
            });
        }
    }
    None
}

/// A hit's word-level descriptor (see `SearchRequest::word_windows`): which
/// way of matching passed (`matcher`, an index into the session's ways) and
/// its best window as the word positions of the first and last matched
/// words. Decided from the index positions with no text; turned into text
/// offsets by [`SearchResult::finish_windows`]. [`WordWindow::NONE`]: no
/// word-level descriptor (a cross-line pair: located from its two lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordWindow {
    pub matcher: u32,
    pub left: u32,
    pub right: u32,
}

impl WordWindow {
    pub const NONE: WordWindow = WordWindow { matcher: u32::MAX, left: u32::MAX, right: u32::MAX };

    /// False for [`WordWindow::NONE`].
    pub fn is_some(&self) -> bool {
        self.matcher != u32::MAX
    }
}

/// One hit for [`SnippetSession::try_locate_lines`]: its lines, and the
/// hit's index in [`SearchResult::hits`] when known (the line whose id is
/// that hit's `line_id` then needs no lookup).
#[derive(Debug, Clone, Copy)]
pub struct HitLines<'a> {
    pub hit: Option<usize>,
    /// `(line_id, text)` in document order; empty texts are skipped.
    pub lines: &'a [(u64, &'a str)],
}

/// A hit's lines joined as FtsLib's `JoinWithNeighbourLines` does: the
/// non-empty texts, single spaces between.
fn join_lines<'a>(lines: &[(u64, &'a str)]) -> std::borrow::Cow<'a, str> {
    let mut texts = lines.iter().map(|l| l.1).filter(|t| !t.is_empty());
    let Some(first) = texts.next() else { return std::borrow::Cow::Borrowed("") };
    let mut rest = texts.peekable();
    if rest.peek().is_none() {
        return std::borrow::Cow::Borrowed(first);
    }
    let mut s = first.to_string();
    for t in rest {
        s.push(' ');
        s.push_str(t);
    }
    std::borrow::Cow::Owned(s)
}

/// The excluded words checked on the line text: a line where they appear
/// within the limits is dropped.
#[derive(Clone)]
pub(crate) struct NegativeFilter {
    prepared: PreparedQueryGroups,
    max_word_distance: usize,
    require_ordered: bool,
    /// Otzaria's proximity: replaces the two FtsLib limits above.
    proximity: Option<Proximity>,
    /// Vocalized (see [`ExcludeSpec::vocalized`]): only a line carrying a
    /// mark can be excluded.
    vocalized: bool,
    /// A required quoted phrase (`SearchRequest::required_phrases`), not a
    /// negative: the line is dropped when it does NOT carry it.
    required: bool,
}

impl NegativeFilter {
    /// True when `text` carries the excluded words within the limits.
    /// Reads the text the locator last tokenized.
    fn excludes(&self, locator: &mut SnippetWindowLocator, min_groups: usize, map: &[u32]) -> bool {
        if let Some(proximity) = &self.proximity {
            return locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity).is_match;
        }
        // the negative always needs ALL its words, whatever the positive's mode
        locator.set_min_groups(0);
        // any occurrence set within the distance excludes (the locator's rule)
        let d = locator.locate_tokenized_within(&self.prepared, map, self.require_ordered, 0, self.max_word_distance);
        let hit = d.is_match && d.word_distance <= self.max_word_distance;
        locator.set_min_groups(min_groups);
        hit
    }
}

impl SnippetSession {
    /// What the locate calls return for a passing hit (issues #14 / #23):
    /// [`MatchMode::BestWindow`](crate::MatchMode) (the default, the
    /// snippet window) or `AllMatches` (the whole text, `start` 0, `end` its
    /// UTF-16 length, and the marks of EVERY full occurrence of the passing
    /// matcher in the text, by the best window's occurrence rule). Which hits pass, the order and the
    /// counts do not change. All matches locates from the text (an index
    /// with positions is not read).
    pub fn set_match_mode(&mut self, mode: crate::MatchMode) {
        self.match_mode = mode;
        self.locator.set_match_mode(mode);
        self.pool.iter_mut().for_each(|l| l.set_match_mode(mode));
    }

    /// The current match mode (see [`set_match_mode`](Self::set_match_mode)).
    pub fn match_mode(&self) -> crate::MatchMode {
        self.match_mode
    }

    /// Locates the snippet in one matched line. None when the line does not
    /// pass (not all groups present, wrong order, too far apart, or the
    /// excluded words present).
    pub fn locate(&mut self, text: &str) -> Option<Snippet> {
        self.locate_pair(text, None)
    }

    /// [`locate`](Self::locate) for a hit whose match may continue onto the
    /// next line (`next`: that line's text, for a hit with `next_line_id`;
    /// ignored unless the search has cross-line matching on). The line
    /// alone is tried first; a cross-line snippet's offsets are into
    /// `text + "\n" + next` and its `break_at` is the `\n`'s offset.
    pub fn locate_pair(&mut self, text: &str, next: Option<&str>) -> Option<Snippet> {
        let next = next.filter(|_| self.cross_line);
        let (i, s) = locate_with(&self.matchers, &self.negative, &mut self.locator, (text, next))?;
        Some(self.number_marks(i, s))
    }

    /// Locates a batch of matched lines across all cores (one locator per
    /// thread; the prepared map is shared read-only), then numbers the marks'
    /// terms in document order. Same results as calling [`locate`](Self::locate)
    /// on each text in turn, term ids included. Once the search's cancel
    /// token is cancelled every entry is None; use
    /// [`try_locate_many`](Self::try_locate_many) to see the cancellation.
    pub fn locate_many(&mut self, texts: &[&str]) -> Vec<Option<Snippet>> {
        let n = texts.len();
        self.try_locate_many(texts).unwrap_or_else(|_| vec![None; n])
    }

    /// [`try_locate_many`](Self::try_locate_many) for hits given with their
    /// next line's text when they have one (see [`locate_pair`](Self::locate_pair)).
    pub fn try_locate_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        if self.matchers.is_empty() {
            return Ok(vec![None; texts.len()]);
        }
        let items: Vec<HitText<'_>> = if self.cross_line {
            texts.to_vec()
        } else {
            texts.iter().map(|&(t, _)| (t, None)).collect()
        };
        let located = self.run_many(&items, locate_with)?;
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// [`locate_many`](Self::locate_many), stopping with
    /// [`Error::Cancelled`] when the search's token is cancelled (checked
    /// per chunk of work).
    pub fn try_locate_many(&mut self, texts: &[&str]) -> Result<Vec<Option<Snippet>>> {
        if self.matchers.is_empty() {
            return Ok(vec![None; texts.len()]);
        }
        // Snippets with marks still holding the query's term ORDINALS.
        let items: Vec<HitText<'_>> = texts.iter().map(|&t| (t, None)).collect();
        let located = self.run_many(&items, locate_with)?;
        // Ordinals -> search-wide term ids, in document order (deterministic).
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// Locates a batch of hits given as their LINES: each hit is one or more
    /// `(line_id, text)` lines in document order (the matched line, and for
    /// a short window its neighbour lines), located over the non-empty texts
    /// joined by single spaces, offsets into that joined text (FtsLib's
    /// `JoinWithNeighbourLines`; one line: the line itself). Same snippets
    /// as [`try_locate_many`](Self::try_locate_many) on the joined texts.
    ///
    /// On an index with positions the matched words come from the postings
    /// (see `crate::search::snippets::from_positions`): no word of the text is hashed and the scan
    /// stops after the last word a window can use. A line the index does not
    /// hold, or a text that disagrees with its positions, is located from
    /// the text. Cross-line pairs go through
    /// [`try_locate_pairs`](Self::try_locate_pairs).
    pub fn try_locate_lines(&mut self, hits: &[HitLines<'_>]) -> Result<Vec<Option<Snippet>>> {
        let joined: Vec<std::borrow::Cow<'_, str>> = hits.iter().map(|h| join_lines(h.lines)).collect();
        // all matches needs every word of the text: the text path
        let all = self.match_mode == crate::MatchMode::AllMatches;
        if self.positions.is_none() || self.matchers.is_empty() || all {
            let refs: Vec<&str> = joined.iter().map(|j| j.as_ref()).collect();
            return self.try_locate_many(&refs);
        }
        CancelToken::check(self.cancel.as_ref())?;
        let timing = std::env::var_os("SEFORIM_ENGINE_TIMING").is_some();
        let t = std::time::Instant::now();
        let source = self.positions.as_mut().unwrap();
        // only where it should be faster (see `PositionSource::pays_off`)
        let bytes: usize = joined.iter().map(|j| j.len()).sum();
        if !self.force_positions && !source.pays_off(hits.len(), bytes) {
            if timing {
                eprintln!("  [timing] positions: {} hits, text path", hits.len());
            }
            let refs: Vec<&str> = joined.iter().map(|j| j.as_ref()).collect();
            return self.try_locate_many(&refs);
        }
        // every non-empty line, flat, with its hit
        let mut ids: Vec<(u64, Option<usize>)> = Vec::new();
        for h in hits {
            ids.extend(h.lines.iter().filter(|l| !l.1.is_empty()).map(|l| (l.0, h.hit)));
        }
        let source = self.positions.as_mut().unwrap();
        let docs = source.docs_of(&ids)?;
        let t_docs = t.elapsed().as_secs_f64() * 1000.0;
        let occurrences = source.occurrences(&docs)?;
        if timing {
            eprintln!(
                "  [timing] positions: {} lines, {} terms, docs {t_docs:.2} ms, postings {:.2} ms",
                ids.len(),
                source.terms.len(),
                t.elapsed().as_secs_f64() * 1000.0 - t_docs
            );
        }
        // per hit: its text, line starts and per-line occurrences (None: text path)
        let mut items: Vec<(&str, Option<(Vec<usize>, Vec<&[(u32, u32)]>)>)> = Vec::with_capacity(hits.len());
        let mut flat = 0;
        for (h, text) in hits.iter().zip(&joined) {
            let mut starts = Vec::new();
            let mut occ: Vec<&[(u32, u32)]> = Vec::new();
            let mut found = true;
            let mut at = 0;
            for &(_, t) in h.lines.iter().filter(|l| !l.1.is_empty()) {
                found &= docs[flat].is_some();
                starts.push(at);
                occ.push(&occurrences[flat]);
                at += t.len() + 1;
                flat += 1;
            }
            items.push((text.as_ref(), found.then_some((starts, occ))));
        }
        // `run_items` borrows the session mutably: share what it reads
        let source = self.positions.as_ref().unwrap();
        let (terms, mm, nm) = (source.terms.clone(), source.matcher_maps.clone(), source.negative_maps.clone());
        let fallbacks = source.fallbacks.clone();
        let t_run = std::time::Instant::now();
        let located = self.run_items(
            &items,
            |i| i.0.len(),
            |m, n, l, (text, positioned)| {
                if text.is_empty() {
                    return None;
                }
                let maps = TermMaps { matchers: &mm, negatives: &nm };
                match positioned {
                    Some((starts, occ)) if l.tokenize_positioned(text, starts, occ, &terms[..]) => {
                        locate_tokenized_with(m, n, l, (text, None), maps)
                    }
                    _ => {
                        fallbacks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        locate_with(m, n, l, (text, None))
                    }
                }
            },
        )?;
        if timing {
            eprintln!(
                "  [timing] positioned locate: prepare {:.2} ms, locate {:.2} ms",
                (t_run - t).as_secs_f64() * 1000.0,
                t_run.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// Turns word-level descriptors (see `SearchRequest::word_windows`)
    /// into final snippets: each item is a hit's [`WordWindow`], its line's
    /// text and, for a hit with `next_line_id`, the next line's text. The
    /// window is NOT searched again: the text is tokenized, the descriptor's
    /// word positions name the best window, and only the context expansion,
    /// the occurrence marks and the UTF-16 offsets are computed, by the same
    /// rules as [`try_locate_lines`](Self::try_locate_lines) (so the result
    /// equals the located snippet). An item with [`WordWindow::NONE`] (a
    /// cross-line pair) is located from its texts as
    /// [`try_locate_pairs`](Self::try_locate_pairs) does. None: the text
    /// disagrees with the positions (the line changed since indexing).
    pub fn try_finish_windows(&mut self, items: &[(WordWindow, &str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        let mut out = Vec::with_capacity(items.len());
        for &(w, text, next) in items {
            CancelToken::check(self.cancel.as_ref())?;
            let usable = w.is_some() && (w.matcher as usize) < self.matchers.len();
            if !usable {
                out.push(self.locate_pair(text, next));
                continue;
            }
            if text.is_empty() {
                out.push(None);
                continue;
            }
            let i = w.matcher as usize;
            self.locator.tokenize(text);
            self.locator.force_window_positions(Some((w.left as usize, w.right as usize)));
            let located = self.matchers[i].locate(&mut self.locator, false, &[]);
            self.locator.force_window_positions(None);
            out.push(located.map(|s| self.number_marks(i, s)));
        }
        Ok(out)
    }

    /// [`try_locate_lines`](Self::try_locate_lines), every entry None once
    /// the search is cancelled.
    pub fn locate_lines(&mut self, hits: &[HitLines<'_>]) -> Vec<Option<Snippet>> {
        let n = hits.len();
        self.try_locate_lines(hits).unwrap_or_else(|_| vec![None; n])
    }

    /// The token positions of the matched words that form each line's match,
    /// read from the index positions with no text (lazy: only the lines
    /// asked; nothing is computed during the search). A position is the
    /// 0-based ordinal of a token in the line's indexed text as the index
    /// tokenizer counts them (every word the tokenizer emits, the first one
    /// 0), the same numbering as [`WordWindow`] and the postings.
    ///
    /// Each entry is the sorted, distinct positions of the matched tokens of
    /// the line's best window (the window the snippets pick, tightest in
    /// word positions): for a phrase / near / distance / ordered match only
    /// the occurrences that form it; for a single-group query the one
    /// occurrence the window chose. Wildcard, prefix, fuzzy and expansion
    /// words count by the index terms their walks matched (the session's
    /// matched terms), like the snippet marks. The way of matching is the
    /// first that passes (main query, then phrase alternatives); negatives
    /// are not re-checked (the line is a hit already).
    ///
    /// None: the line is not in the index, no way of matching passes on its
    /// positions, or the match exists only across a line break (a
    /// cross-line hit: no in-line window). Err(Unsupported): the index has
    /// no positions.
    pub fn try_hit_positions(&mut self, line_ids: &[u64]) -> Result<Vec<Option<Vec<u32>>>> {
        if self.matchers.is_empty() || line_ids.is_empty() {
            // nothing can match (no positions are read)
            return Ok(vec![None; line_ids.len()]);
        }
        let Some(source) = self.positions.as_mut() else {
            return Err(Error::Unsupported("hit positions need an index with positions".into()));
        };
        let lines: Vec<(u64, Option<usize>)> = line_ids.iter().map(|&id| (id, None)).collect();
        let docs = source.docs_of(&lines)?;
        let occurrences = source.occurrences(&docs)?;
        let maps = source.matcher_maps.clone();
        let mut out = Vec::with_capacity(line_ids.len());
        for (doc, o) in docs.iter().zip(&occurrences) {
            CancelToken::check(self.cancel.as_ref())?;
            if doc.is_none() || o.is_empty() {
                out.push(None);
                continue;
            }
            self.locator.tokenize_occurrences(o);
            let mut found = None;
            for (i, m) in self.matchers.iter().enumerate() {
                let map = maps.get(i).map_or(&[][..], |m| m.as_slice());
                if let Some(s) = m.locate(&mut self.locator, false, map) {
                    // after tokenize_occurrences a mark's start IS its word position
                    let window = self.locator.last_window_positions();
                    let mut p: Vec<u32> = s
                        .marks
                        .chunks_exact(3)
                        .map(|c| c[0])
                        .filter(|&pos| window.is_none_or(|(l, r)| (l..=r).contains(&(pos as usize))))
                        .collect();
                    p.sort_unstable();
                    p.dedup();
                    found = Some(p);
                    break;
                }
            }
            out.push(found);
        }
        Ok(out)
    }

    /// Each hit's (segment, doc), aligned with the hits (positions index).
    fn set_hit_docs(&mut self, hits: &[PlacedHit], docs: Vec<(u32, DocId)>) {
        if let Some(p) = self.positions.as_mut() {
            p.hit_docs = hits.iter().zip(docs).map(|(h, (s, d))| (h.line_id, s, d)).collect();
        }
    }

    /// Benchmarks and tests: read the positions for every batch, even
    /// where the cost model expects the text path to be faster.
    #[doc(hidden)]
    pub fn force_positions(&mut self, on: bool) {
        self.force_positions = on;
    }

    /// Hits [`try_locate_lines`](Self::try_locate_lines) located from the
    /// text on a positions index (their positions could not be used).
    #[doc(hidden)]
    pub fn positioned_fallbacks(&self) -> usize {
        self.positions.as_ref().map_or(0, |p| p.fallbacks.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// True when [`try_locate_lines`](Self::try_locate_lines) reads the
    /// matched words from the index positions.
    #[doc(hidden)]
    pub fn locates_from_positions(&self) -> bool {
        self.positions.is_some() && !self.matchers.is_empty()
    }

    /// Whether each text passes (the same test as [`locate`](Self::locate)
    /// returning Some), across all cores; the term table is not touched.
    /// Each hit comes with its next line's text when it has one.
    pub fn passes_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<Vec<bool>> {
        if self.matchers.is_empty() {
            return Ok(vec![false; texts.len()]);
        }
        let items: Vec<HitText<'_>> = if self.cross_line {
            texts.to_vec()
        } else {
            texts.iter().map(|&(t, _)| (t, None)).collect()
        };
        self.run_many(&items, |m, n, l, t| locate_with(m, n, l, t).is_some())
    }

    /// Matcher `i`'s snippet with its marks' term ordinals numbered as
    /// search-wide term ids, the marks of unmarked-only terms dropped.
    fn number_marks(&mut self, i: usize, mut s: Snippet) -> Snippet {
        let prepared = &self.matchers[i].prepared;
        if !self.unmarked.is_empty() {
            let unmarked = &self.unmarked;
            let mut kept = Vec::with_capacity(s.marks.len());
            for m in s.marks.chunks_exact(3) {
                if !unmarked.contains(prepared.term_at(m[2] as usize)) {
                    kept.extend_from_slice(m);
                }
            }
            s.marks = kept;
        }
        for m in s.marks.chunks_exact_mut(3) {
            m[2] = self.terms.id_of(prepared.term_at(m[2] as usize));
        }
        s
    }

    /// True when an exact count needs the hits' texts (see
    /// [`SearchResult::count_batch`]); false when every hit passes.
    pub fn count_needs_text(&self) -> bool {
        self.count_needs_text
    }

    /// Runs `f` on every text, in parallel for large batches (one locator
    /// per worker, kept across calls), results in input order. Stops with
    /// [`Error::Cancelled`] when the token is cancelled (checked per chunk).
    fn run_many<T: Send>(
        &mut self,
        texts: &[HitText<'_>],
        f: impl Fn(&[Matcher], &[NegativeFilter], &mut SnippetWindowLocator, HitText<'_>) -> T + Sync,
    ) -> Result<Vec<T>> {
        let size = |t: &HitText<'_>| t.0.len() + t.1.map_or(0, str::len);
        self.run_items(texts, size, |m, n, l, &t| f(m, n, l, t))
    }

    /// [`run_many`](Self::run_many) over any items, `size` giving each
    /// one's work in bytes.
    fn run_items<I: Sync, T: Send>(
        &mut self,
        texts: &[I],
        size: impl Fn(&I) -> usize,
        f: impl Fn(&[Matcher], &[NegativeFilter], &mut SnippetWindowLocator, &I) -> T + Sync,
    ) -> Result<Vec<T>> {
        let cancel = self.cancel.as_ref();
        CancelToken::check(cancel)?;
        let matchers = &self.matchers;
        let negative = self.negative.as_slice();
        let total: usize = texts.iter().map(&size).sum();
        let threads = crate::worker_pools::search_pool().current_num_threads().min(texts.len().max(1));
        let mut located: Vec<T> = Vec::with_capacity(texts.len());
        // a small batch runs on the caller's thread (worker_pools::PARALLEL_MIN_BYTES)
        if threads <= 1 || !crate::worker_pools::parallel(total, crate::worker_pools::PARALLEL_MIN_BYTES) {
            for t in texts {
                located.push(f(matchers, negative, &mut self.locator, t));
            }
            CancelToken::check(cancel)?;
        } else {
            // Work is split by BYTES, not by text count: locate cost is linear
            // in the text length, and count-based chunks left one thread with
            // the long lines. Contiguous chunks of ~1/8 of a thread's share are
            // handed out through an atomic counter (dynamic balancing), and
            // their results are reassembled by chunk index, so the output
            // order — and with it the term-id numbering below — is exactly
            // the sequential one.
            let target = (total / (threads * 8)).max(1);
            let mut bounds = vec![0usize];
            let mut acc = 0usize;
            for (i, t) in texts.iter().enumerate() {
                acc += size(t);
                if acc >= target && i + 1 < texts.len() {
                    bounds.push(i + 1);
                    acc = 0;
                }
            }
            bounds.push(texts.len());
            let chunks = bounds.len() - 1;
            let next = std::sync::atomic::AtomicUsize::new(0);
            // Locators are kept across calls (one per worker): their scratch
            // buffers are already grown, so a batch allocates nothing per line.
            let (context, keep_marks) = (self.context_words, self.keep_marks);
            while self.pool.len() < threads {
                let mut locator = if keep_marks {
                    SnippetWindowLocator::keeping_marks(context)
                } else {
                    SnippetWindowLocator::new(context)
                };
                locator.set_match_mode(self.match_mode);
                locator.set_word_span(self.word_span);
                self.pool.push(locator);
            }
            let mut parts: Vec<Option<Vec<T>>> = (0..chunks).map(|_| None).collect();
            let mut done: Vec<Vec<(usize, Vec<T>)>> = (0..threads).map(|_| Vec::new()).collect();
            let f = &f;
            // the persistent search pool: one task per locator, chunks taken
            // from the shared counter
            crate::worker_pools::search_pool().scope(|scope| {
                let (bounds, next) = (&bounds, &next);
                for (locator, done) in self.pool[..threads].iter_mut().zip(done.iter_mut()) {
                    scope.spawn(move |_| loop {
                        let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if c >= chunks || cancel.is_some_and(|t| t.is_cancelled()) {
                            break;
                        }
                        let part = &texts[bounds[c]..bounds[c + 1]];
                        let res: Vec<_> = part.iter().map(|t| f(matchers, negative, locator, t)).collect();
                        done.push((c, res));
                    });
                }
            });
            for (c, res) in done.into_iter().flatten() {
                parts[c] = Some(res);
            }
            for p in parts {
                // a chunk left undone: the token was cancelled
                located.extend(p.ok_or(Error::Cancelled)?);
            }
        }
        Ok(located)
    }

    /// A passing descriptor as a Snippet whose marks carry term ordinals.
    fn raw(d: crate::SnippetDescriptor<'_>, max_word_distance: usize) -> Option<Snippet> {
        if !d.is_match || d.word_distance > max_word_distance {
            return None;
        }
        Some(Snippet {
            score: d.score,
            word_distance: d.word_distance,
            window_word_count: d.window_word_count,
            start: d.snap_start,
            end: d.snap_end,
            marks: d.mark_ranges.iter().map(|&v| v as u32).collect(),
            flags: (if d.leading_ellipsis { SNIPPET_FLAG_LEADING_ELLIPSIS } else { 0 })
                | (if d.trailing_ellipsis { SNIPPET_FLAG_TRAILING_ELLIPSIS } else { 0 }),
            break_at: None,
        })
    }

    /// Words of context per side this session uses.
    pub fn context_words(&self) -> usize {
        self.context_words
    }

    /// True when the index keeps marks (the session's tokenizer does too).
    pub fn keeps_marks(&self) -> bool {
        self.keep_marks
    }

    /// Terms added to the term table since the previous call, in id order.
    pub fn take_new_terms(&mut self) -> Vec<String> {
        let fresh = self.terms.terms[self.terms.sent..].to_vec();
        self.terms.sent = self.terms.terms.len();
        fresh
    }

    /// Every term so far, by id.
    pub fn all_terms(&self) -> &[String] {
        &self.terms.terms
    }

    /// The index terms each of the request's groups matched (the walks'
    /// `MatchedTermsSink` sets), aligned with `SearchRequest::groups`: a
    /// group that was not searched or matched nothing has an empty list.
    /// Always one list per group (all empty when the search returned before the
    /// main query's terms were read); empty for a line-regex search.
    pub fn group_terms(&self) -> &[Vec<String>] {
        &self.group_terms
    }

    /// Every group's matched words, in query order (skipped slots absent).
    pub fn group_count(&self) -> usize {
        self.matchers.first().map(|m| m.prepared.group_count()).unwrap_or(0)
    }
}

/// What a search returns: every matching line in the requested order
/// (catalog order by default), and the session to locate their snippets.
pub struct SearchResult {
    pub hits: Vec<PlacedHit>,
    pub session: SnippetSession,
    /// Text validation progress for the exact count (see `count_batch`).
    tally: CountTally,
    /// Relevance order only: each hit's score, aligned with `hits`.
    scores: Option<Vec<Score>>,
    /// The adjacency boost's words left to the texts (see
    /// [`SearchRequest::fuzzy_phrase_from_texts`]).
    text_phrase: Option<Vec<Vec<String>>>,
    /// Notices about how the search was served (see [`notices`](Self::notices)).
    notices: Vec<String>,
    /// A walk hit its expansion cap (see [`truncated`](Self::truncated)).
    truncated: bool,
    /// The search was declined (see [`declined`](Self::declined)).
    declined: bool,
    /// See [`SearchInfo::order_stamp`].
    order_stamp: String,
    /// The hits still being decided from the index positions (issue #21,
    /// `crate::search::runner::streamed_hits`): `hits` holds the ones decided so far, every one
    /// passing. None: `hits` is complete.
    stream: Option<crate::search::runner::streamed_hits::HitStream>,
    /// See `SearchRequest::word_windows`: aligned with `hits`. None: not asked.
    windows: Option<Vec<WordWindow>>,
}

/// How a search was served (see [`SearchResult::info`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchInfo {
    /// See [`SearchResult::notices`].
    pub notices: Vec<String>,
    /// See [`SearchResult::truncated`].
    pub truncated: bool,
    /// See [`SearchResult::declined`].
    #[serde(default)]
    pub declined: bool,
    /// The identity of the catalog order the hits' positions belong to
    /// (the index snapshot searched: its segments and their deletes). Pass
    /// it back as `resume_stamp` with `after_position` to resume safely
    /// (issue #12); any commit, merge or rebuild changes it.
    #[serde(default)]
    pub order_stamp: String,
}

/// Exact totals of a search: the lines that pass every filter (including
/// the distance / order / proximity / negative checks), in all and per
/// book (Otzaria's `count` / `count_by_book`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitCounts {
    /// Lines that passed, among the hits counted so far.
    pub total: u64,
    /// `(book_id, lines)`, ascending book id; books with no line absent.
    pub books: Vec<(u64, u64)>,
    /// Hits counted so far (from the first, in hit order).
    pub validated: u64,
    /// True when every hit is counted: `total` and `books` are final.
    pub exact: bool,
}

#[derive(Debug, Default)]
struct CountTally {
    validated: usize,
    books: std::collections::BTreeMap<u64, u64>,
    total: u64,
}

impl SearchResult {
    pub(crate) fn new(hits: Vec<PlacedHit>, session: SnippetSession) -> SearchResult {
        SearchResult {
            hits,
            session,
            tally: CountTally::default(),
            scores: None,
            text_phrase: None,
            notices: Vec::new(),
            truncated: false,
            declined: false,
            order_stamp: String::new(),
            stream: None,
            windows: None,
        }
    }

    /// A result whose hits a producer thread streams (see `crate::search::runner::streamed_hits`).
    fn streamed(
        mut session: SnippetSession,
        source: crate::search::runner::streamed_hits::Source,
        filter: Option<crate::search::runner::streamed_hits::HitFilter>,
        relevance: bool,
    ) -> Result<SearchResult> {
        // decided from positions, the hits are exact as they arrive: no text decides
        // them (without a filter the flag already says what the hits need: an index
        // without positions streams candidates the text still decides)
        if filter.is_some() {
            session.count_needs_text = false;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = session.cancel.clone();
        std::thread::Builder::new()
            .name("seforim-search-stream".into())
            .spawn(move || {
                // a panic must not read as a complete stream (the sender
                // dropped): it ends the stream with an error
                let fail = tx.clone();
                let run = std::panic::AssertUnwindSafe(|| crate::search::runner::streamed_hits::produce(source, filter, cancel, tx));
                if std::panic::catch_unwind(run).is_err() {
                    let _ = fail.send(Err(Error::Unsupported("internal panic in the search stream".into())));
                }
            })
            .map_err(Error::Io)?;
        let windows = session.word_windows;
        let mut r = SearchResult::new(Vec::new(), session);
        r.stream = Some(crate::search::runner::streamed_hits::HitStream { rx });
        if windows {
            r.windows = Some(Vec::new());
        }
        if relevance {
            r.scores = Some(Vec::new());
        }
        Ok(r)
    }

    /// Streaming (issue #21): takes in the hits decided so far, waiting
    /// until at least `min_hits` hits are in, the search is complete, or
    /// `timeout` passes (None: no limit). Returns true once every hit is in
    /// ([`hits`](Self::hits) final, [`counts`](Self::counts) exact). A
    /// result that does not stream is complete at once. A cancelled search
    /// returns [`Error::Cancelled`].
    ///
    /// On an index with positions every search streams: the blocking
    /// [`LineIndex::search`] drains it before returning;
    /// [`LineIndex::search_streaming`] returns after the first batch.
    pub fn pull(&mut self, min_hits: usize, timeout: Option<std::time::Duration>) -> Result<bool> {
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        while let Some(stream) = &self.stream {
            let got = if self.hits.len() >= min_hits {
                // enough: take only what has already arrived
                match stream.rx.try_recv() {
                    Ok(Ok(batch)) => Ok(Some(batch)),
                    Ok(Err(e)) => Err(Some(e)),
                    Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(false),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Ok(None),
                }
            } else {
                stream.recv(deadline)
            };
            match got {
                Ok(Some(batch)) => self.append(batch),
                Ok(None) => self.stream = None,
                Err(Some(e)) => {
                    self.stream = None;
                    return Err(e);
                }
                Err(None) => return Ok(false),
            }
        }
        Ok(true)
    }

    /// True once every hit is in (see [`pull`](Self::pull)).
    pub fn is_complete(&self) -> bool {
        self.stream.is_none()
    }

    fn append(&mut self, batch: crate::search::runner::streamed_hits::Batch) {
        if let Some(all) = self.windows.as_mut() {
            match &batch.windows {
                Some(w) => all.extend_from_slice(w),
                None => all.extend(std::iter::repeat(WordWindow::NONE).take(batch.hits.len())),
            }
        }
        self.hits.extend_from_slice(&batch.hits);
        if let Some(p) = self.session.positions.as_mut() {
            p.hit_docs.extend_from_slice(&batch.docs);
        }
        if let (Some(all), Some(s)) = (self.scores.as_mut(), batch.scores) {
            all.extend(s);
        }
    }

    fn with_notices(mut self, notices: Vec<String>) -> SearchResult {
        self.notices = notices;
        self
    }

    /// A declined search: no hit, [`declined`](Self::declined) set.
    fn declined_with(session: SnippetSession, notices: Vec<String>) -> SearchResult {
        let mut r = SearchResult::new(Vec::new(), session).with_notices(notices);
        r.declined = true;
        r.truncated = true;
        r
    }

    /// True when the index could not answer this search exactly and gave no
    /// hit (issue G-K1, FtsLib `FindSubstringCandidates` returning null):
    /// with `decline_over_cap` a word's expansion exceeded its cap; or a
    /// substring word had no indexable fragment, or the index has no usable
    /// FM sidecar. The host answers by reading the lines itself.
    pub fn declined(&self) -> bool {
        self.declined
    }

    fn with_truncated(mut self, truncated: bool) -> SearchResult {
        self.truncated = truncated;
        self
    }

    /// True when a walk of this search (any word, alternative or negative
    /// word, FM-sidecar expansions included) hit its expansion cap (2000 per
    /// segment): matching terms beyond the cap were not searched. Costs
    /// nothing when no cap is hit.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Notices about how the search was served, not errors:
    /// [`NOTICE_RELEVANCE_NEEDS_POSITIONS`](crate::search::order::NOTICE_RELEVANCE_NEEDS_POSITIONS)
    /// (relevance order asked for a phrase / proximity / multi-word fuzzy
    /// query on an index without positions: the hits are in catalog order),
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`](crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE)
    /// (the FM sidecar file is corrupt or stale: walks served, same hits).
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// The word-level descriptors of hits `[offset, offset + count)`, in
    /// hit order (see `SearchRequest::word_windows`). Empty when the search
    /// did not keep them (not asked, or an index without positions).
    pub fn word_windows(&self, offset: usize, count: usize) -> &[WordWindow] {
        match &self.windows {
            Some(w) if offset < w.len() => &w[offset..(offset + count).min(w.len())],
            _ => &[],
        }
    }

    /// See [`SnippetSession::try_finish_windows`].
    pub fn finish_windows(&mut self, items: &[(WordWindow, &str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        self.session.try_finish_windows(items)
    }

    /// How the search was served (the C ABI's `se_search_info`).
    pub fn info(&self) -> SearchInfo {
        SearchInfo { notices: self.notices.clone(), truncated: self.truncated(), declined: self.declined, order_stamp: self.order_stamp.clone() }
    }

    /// The relevance score of each hit (aligned with `hits`), when the
    /// search was ordered by relevance.
    pub fn scores(&self) -> Option<&[Score]> {
        self.scores.as_deref()
    }

    /// With [`SearchRequest::fuzzy_phrase_from_texts`] on an index without
    /// positions: the adjacency boost the scores leave out, as each typed
    /// word's spelling terms (in order; within one word of each other, worth
    /// [`crate::search::order::FUZZY_BOOST_PHRASE`] when the line holds them).
    pub fn text_phrase(&self) -> Option<&[Vec<String>]> {
        self.text_phrase.as_deref()
    }

    /// True when the exact count needs the hits' texts: feed them in
    /// hit order with [`count_batch`](Self::count_batch). False: every
    /// hit passes and [`counts`](Self::counts) is exact at once.
    pub fn count_needs_text(&self) -> bool {
        self.session.count_needs_text && !self.hits.is_empty()
    }

    /// Validates the texts of the next `texts.len()` hits (hit order,
    /// continuing from the previous batch) across all cores and adds the
    /// passing ones to the counts. Returns how many passed. The test is
    /// exactly [`SnippetSession::locate`]'s. When no text is needed the
    /// texts are not read (every hit passes).
    pub fn count_batch(&mut self, texts: &[&str]) -> Result<usize> {
        let items: Vec<HitText<'_>> = texts.iter().map(|&t| (t, None)).collect();
        self.count_batch_pairs(&items)
    }

    /// [`count_batch`](Self::count_batch) for hits given with their next
    /// line's text when they have `next_line_id` (cross-line matching).
    pub fn count_batch_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<usize> {
        let start = self.tally.validated;
        let end = start + texts.len();
        if end > self.hits.len() {
            return Err(Error::Unsupported(format!(
                "count_batch: {} texts past the last hit ({} of {} counted)",
                texts.len(),
                start,
                self.hits.len()
            )));
        }
        let pass = if self.session.count_needs_text {
            self.session.passes_pairs(texts)?
        } else {
            CancelToken::check(self.session.cancel.as_ref())?;
            vec![true; texts.len()]
        };
        let mut passed = 0;
        for (hit, ok) in self.hits[start..end].iter().zip(pass) {
            if ok {
                *self.tally.books.entry(hit.book_id).or_default() += 1;
                passed += 1;
            }
        }
        self.tally.total += passed as u64;
        self.tally.validated = end;
        Ok(passed)
    }

    /// The counts so far. Exact at once when no text is needed (every hit
    /// passes: counted from the hits' book ids, no text read); otherwise
    /// exact once [`count_batch`](Self::count_batch) has seen every hit.
    pub fn counts(&self) -> HitCounts {
        if !self.count_needs_text() {
            let mut books = std::collections::BTreeMap::<u64, u64>::new();
            for h in &self.hits {
                *books.entry(h.book_id).or_default() += 1;
            }
            // streaming: the hits so far, exact once the stream is complete
            return HitCounts {
                total: self.hits.len() as u64,
                books: books.into_iter().collect(),
                validated: self.hits.len() as u64,
                exact: self.stream.is_none(),
            };
        }
        HitCounts {
            total: self.tally.total,
            books: self.tally.books.iter().map(|(&b, &n)| (b, n)).collect(),
            validated: self.tally.validated as u64,
            exact: self.stream.is_none() && self.tally.validated == self.hits.len(),
        }
    }
}

// ── Hit scope: the book filter and the position ranges ───────────────

/// Which lines a search may return: the book filter (`books`) and the
/// catalog-position ranges (`position_ranges`) together. One check per
/// doc, shared by the collector, the cross-line pass and the line regex.
#[derive(Debug, Clone, Default)]
pub(crate) struct HitScope {
    books: Option<std::collections::HashSet<u64>>,
    /// Positions the caller already holds (`SearchRequest::skip_positions`).
    skip: Option<PositionSet>,
    /// Sorted by start, overlapping ranges merged.
    ranges: Option<Vec<(u64, u64)>>,
}

/// A set of catalog positions as a bitmap (FtsLib's `FtsPositionSet`):
/// bit `p & 7` of byte `p >> 3` is position `p`. Base64 on the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionSet(pub Arc<Vec<u8>>);

impl PositionSet {
    /// Whether `position` is in the set.
    pub fn contains(&self, position: u64) -> bool {
        let at = (position >> 3) as usize;
        self.0.get(at).is_some_and(|b| b & (1 << (position & 7)) != 0)
    }
}

impl Serialize for PositionSet {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&crate::base64::encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PositionSet {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::base64::decode(&text).map(|b| PositionSet(Arc::new(b))).map_err(serde::de::Error::custom)
    }
}

/// Each book's (first, last) doc in one segment.
pub(crate) type BookDocs = Arc<std::collections::HashMap<u64, (DocId, DocId)>>;

impl HitScope {
    /// The scope of `request`; None when it restricts nothing.
    pub(crate) fn of(request: &SearchRequest) -> Option<Arc<HitScope>> {
        let mut scope = Self::new(request.books.as_deref(), request.position_ranges.as_deref());
        if let Some(skip) = &request.skip_positions {
            let mut s = scope.map(|s| Arc::try_unwrap(s).unwrap_or_else(|a| (*a).clone())).unwrap_or_default();
            s.skip = Some(skip.clone());
            scope = Some(Arc::new(s));
        }
        scope
    }

    pub(crate) fn new(books: Option<&[u64]>, ranges: Option<&[(u64, u64)]>) -> Option<Arc<HitScope>> {
        if books.is_none() && ranges.is_none() {
            return None;
        }
        let ranges = ranges.map(|r| {
            let mut v: Vec<(u64, u64)> = r.iter().copied().filter(|(a, b)| a <= b).collect();
            v.sort_unstable();
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(v.len());
            for (a, b) in v {
                match merged.last_mut() {
                    Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                    _ => merged.push((a, b)),
                }
            }
            merged
        });
        Some(Arc::new(HitScope { books: books.map(|b| b.iter().copied().collect()), skip: None, ranges }))
    }

    /// The check reads the hit's book id (a book filter).
    fn reads_book(&self) -> bool {
        self.books.is_some()
    }

    /// The check reads the hit's position (position ranges).
    fn reads_position(&self) -> bool {
        self.ranges.is_some() || self.skip.is_some()
    }

    /// True when a line of `book_id` at `position` is in scope.
    pub(crate) fn admits(&self, book_id: u64, position: u64) -> bool {
        if self.books.as_ref().is_some_and(|b| !b.contains(&book_id)) {
            return false;
        }
        if self.skip.as_ref().is_some_and(|s| s.contains(position)) {
            return false;
        }
        match &self.ranges {
            None => true,
            Some(r) => {
                let i = r.partition_point(|&(first, _)| first <= position);
                i > 0 && r[i - 1].1 >= position
            }
        }
    }
}

/// The parts of `a` inside `b` (both sorted by start after this sorts them).
fn intersect_ranges(mut a: Vec<(DocId, DocId)>, mut b: Vec<(DocId, DocId)>) -> Vec<(DocId, DocId)> {
    a.sort_unstable();
    b.sort_unstable();
    let mut out = Vec::new();
    for &(x0, x1) in &a {
        let from = b.partition_point(|&(_, y1)| y1 < x0);
        for &(y0, y1) in &b[from..] {
            if y0 > x1 {
                break;
            }
            out.push((x0.max(y0), x1.min(y1)));
        }
    }
    out
}

/// Which of the engine's equivalent internal paths a search on one index
/// takes ([`LineIndex::set_search_paths`]): every choice returns the same
/// hits and words; they differ in speed and memory only. For A/B speed runs
/// and for checks that two paths agree. [`Default`] is the production choice;
/// the environment variables `SEFORIM_FUZZY_PATH` (`fm` / `walk`) and
/// `SEFORIM_CROSS_LINE` (`chained`) set the default for a whole process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchPaths {
    /// Leading-`*`, inner and open-letter words expand through the FM-index
    /// sidecar when the index has a usable one (default); false: FST walks
    /// over the term dictionary.
    pub fm_sidecar: bool,
    /// Fuzzy words expand through the FM sidecar too (when `fm_sidecar` and
    /// a sidecar is there); default false: the Levenshtein DFA walk (shortest
    /// first, capped inside the walk), unless `SEFORIM_FUZZY_PATH=fm`.
    pub fuzzy_through_fm: bool,
    /// An index with positions decides its hits (distance, order, cross-line
    /// pairs) on the postings' positions (default); false: the hits stay
    /// undecided and the texts the host fetches decide them.
    pub decide_by_positions: bool,
    /// A catalog-ordered index streams its hits from the scorer in catalog
    /// order (default); false: every hit is collected first (one cross-line
    /// pass over every line).
    pub stream: bool,
    /// Cross-line pairs through the chained pass (one walk over the slots'
    /// postings); default false: the bitmap pass, unless
    /// `SEFORIM_CROSS_LINE=chained`.
    pub chained_cross_line: bool,
}

impl Default for SearchPaths {
    fn default() -> Self {
        static FUZZY_FM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static CHAINED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        SearchPaths {
            fm_sidecar: true,
            // The FST walk (Levenshtein DFA) by default (user's design, appendix A): the FM
            // sidecar serves word end / inside only. Same words both ways (the FM == walk
            // tests); typespeed run 46339044079 measured FM faster (distance 2 medium 43 vs
            // 77 ms), both well under a second.
            fuzzy_through_fm: *FUZZY_FM.get_or_init(|| std::env::var("SEFORIM_FUZZY_PATH").as_deref() == Ok("fm")),
            decide_by_positions: true,
            stream: true,
            chained_cross_line: *CHAINED.get_or_init(|| std::env::var("SEFORIM_CROSS_LINE").as_deref() == Ok("chained")),
        }
    }
}

// ── Collector: every matching doc with its placement, from fast fields ───

pub(crate) struct PlacedCollector {
    /// The index's field handles (placement and scope columns).
    pub(crate) fields: crate::index::lines::LineFields,
    /// Book filter and position ranges (see [`HitScope`]).
    pub(crate) scope: Option<Arc<HitScope>>,
    /// Sections the negative query's section scope dropped.
    pub(crate) drop_sections: Option<Arc<std::collections::HashSet<SectionKey>>>,
    /// Keep each hit's doc id (relevance order scores them after the search).
    pub(crate) keep_docs: bool,
    /// Only positions after this one (see `SearchRequest::after_position`).
    pub(crate) after: Option<u64>,
}

pub(crate) struct PlacedSegmentCollector {
    columns: [Column<u64>; 3],
    scope: Option<Arc<HitScope>>,
    drop_sections: Option<(Arc<std::collections::HashSet<SectionKey>>, SectionColumns)>,
    /// The kept hits as doc numbers: `collect` reads only what its filters
    /// need; the hits' columns are read in bulk when they are taken.
    kept: Vec<DocId>,
    /// Relevance order only: keep each hit's doc id.
    keep_docs: bool,
    after: Option<u64>,
}

impl Collector for PlacedCollector {
    type Fruit = Vec<PlacedHit>;
    type Child = PlacedSegmentCollector;

    fn for_segment(
        &self,
        _segment_local_id: SegmentOrdinal,
        segment: &SegmentReader,
    ) -> tantivy::Result<PlacedSegmentCollector> {
        Ok(PlacedSegmentCollector {
            columns: [
                crate::index::lines::fast_u64(segment, self.fields.position)?,
                crate::index::lines::fast_u64(segment, self.fields.line_id)?,
                crate::index::lines::fast_u64(segment, self.fields.book_id)?,
            ],
            scope: self.scope.clone(),
            drop_sections: match &self.drop_sections {
                Some(d) => Some((d.clone(), SectionColumns::open(segment, self.fields.section_id).map_err(|e| match e {
                    Error::Tantivy(t) => t,
                    other => tantivy::TantivyError::InternalError(other.to_string()),
                })?)),
                None => None,
            },
            kept: Vec::new(),
            keep_docs: self.keep_docs,
            after: self.after,
        })
    }

    fn requires_scoring(&self) -> bool {
        false
    }

    fn merge_fruits(&self, fruits: Vec<Vec<PlacedHit>>) -> tantivy::Result<Vec<PlacedHit>> {
        Ok(fruits.into_iter().flatten().collect())
    }
}

impl SegmentCollector for PlacedSegmentCollector {
    type Fruit = Vec<PlacedHit>;

    fn collect(&mut self, doc: DocId, _score: Score) {
        // only the columns a filter reads; the rest in bulk on take
        let get = |c: &Column<u64>| c.first(doc).unwrap_or(0);
        let scope = self.scope.as_deref();
        let position = if self.after.is_some() || scope.is_some_and(HitScope::reads_position) {
            get(&self.columns[0])
        } else {
            0
        };
        if self.after.is_some_and(|a| position <= a) {
            return;
        }
        if let Some(scope) = scope {
            let book_id = if scope.reads_book() { get(&self.columns[2]) } else { 0 };
            if !scope.admits(book_id, position) {
                return;
            }
        }
        if let Some((drop, sections)) = &self.drop_sections {
            if drop.contains(&sections.key(doc)) {
                return;
            }
        }
        self.kept.push(doc);
    }

    fn harvest(mut self) -> Vec<PlacedHit> {
        self.take().0
    }
}

impl PlacedSegmentCollector {
    /// [`collect`](SegmentCollector::collect) without a score.
    pub(crate) fn collect_doc(&mut self, doc: DocId) {
        self.collect(doc, 0.0);
    }

    /// Hits collected and not yet drained.
    pub(crate) fn collected(&self) -> usize {
        self.kept.len()
    }

    /// The kept hits with their columns, read in bulk (one block read per
    /// column instead of a lookup per hit and column), and their doc ids
    /// (relevance order only, else empty); the collector is left empty.
    fn take(&mut self) -> (Vec<PlacedHit>, Vec<DocId>) {
        let docs = std::mem::take(&mut self.kept);
        let read = |c: &Column<u64>| {
            let mut v = vec![None; docs.len()];
            c.first_vals(&docs, &mut v);
            v
        };
        let (positions, lines, books) = (read(&self.columns[0]), read(&self.columns[1]), read(&self.columns[2]));
        let hits = (0..docs.len())
            .map(|i| PlacedHit {
                position: positions[i].unwrap_or(0),
                line_id: lines[i].unwrap_or(0),
                book_id: books[i].unwrap_or(0),
                next_line_id: None,
            })
            .collect();
        (hits, if self.keep_docs { docs } else { Vec::new() })
    }

    /// The hits collected so far and their doc ids (aligned), leaving the
    /// collector empty for the next chunk (`crate::search::runner::streamed_hits`).
    pub(crate) fn drain(&mut self) -> (Vec<PlacedHit>, Vec<DocId>) {
        self.take()
    }
}

/// A span slot satisfied by any of several sources (FtsLib `a | b`).
struct AnySource(Vec<Arc<dyn SpanTermSource>>);

impl SpanTermSource for AnySource {
    fn match_term_infos(&self, reader: &SegmentReader) -> tantivy::Result<Vec<tantivy::postings::TermInfo>> {
        let mut all = Vec::new();
        for source in &self.0 {
            all.extend(source.match_term_infos(reader)?);
        }
        Ok(all)
    }
}

/// What every walk of one search shares: the FM sidecar (leading `*`,
/// fuzzy) and the expansion cap (one cap across all segments; 0 =
/// uncapped).
#[derive(Clone, Copy)]
struct Walk<'a> {
    fm: &'a FmSlot<'a>,
    cap: usize,
    /// Checked while an FM expansion verifies its candidates.
    cancel: Option<&'a CancelToken>,
    /// `SearchRequest::decline_over_cap`: an expansion over its cap may stop
    /// reading terms (the search is declined anyway).
    decline: bool,
}

/// What a search reads (see [`LineIndex::plan`]).
struct Plan {
    /// The index that runs the search when it is not this one.
    lead: Option<Arc<LineIndex>>,
    /// The other indexes of the union.
    peers: Vec<Arc<LineIndex>>,
    request: SearchRequest,
}

/// The search's FM sidecar, looked up on first use (issue #30): a search
/// with no leading-`*` or fuzzy word never touches the sidecar, so it never
/// waits for another search's open of it.
struct FmSlot<'a> {
    /// One part per index the search reads (this index and its attached
    /// peers on a search over both, issue #44): each has its own
    /// segment and sidecar.
    parts: Vec<FmPart<'a>>,
    cancel: Option<&'a CancelToken>,
}

struct FmPart<'a> {
    index: &'a LineIndex,
    /// The index's snapshot (the search's searcher is these, or their union).
    searcher: tantivy::Searcher,
    /// The sidecar, and whether a sidecar file exists but is unusable.
    found: std::sync::OnceLock<(Option<Arc<FmIndex>>, bool)>,
}

impl<'a> FmSlot<'a> {
    fn new(index: &'a LineIndex, peers: &'a [Arc<LineIndex>], cancel: Option<&'a CancelToken>) -> Self {
        let part = |index: &'a LineIndex| FmPart { index, searcher: index.reader.searcher(), found: Default::default() };
        FmSlot { parts: std::iter::once(index).chain(peers.iter().map(|p| p.as_ref())).map(part).collect(), cancel }
    }

    /// The search's searcher: the one index's, or the union of the parts'.
    fn searcher(&self) -> Result<tantivy::Searcher> {
        if let [one] = self.parts.as_slice() {
            return Ok(one.searcher.clone());
        }
        let all: Vec<_> = self.parts.iter().map(|p| p.searcher.clone()).collect();
        Ok(tantivy::Searcher::union(&all)?)
    }

    /// Whether every part has a usable sidecar (looked up once per search).
    fn all_ready(&self) -> Result<bool> {
        for p in &self.parts {
            if p.get(self.cancel)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a lookup (if one ran) met an unusable sidecar file.
    fn unusable(&self) -> bool {
        self.parts.iter().any(|p| p.found.get().is_some_and(|f| f.1))
    }
}

impl FmPart<'_> {
    /// The sidecar (looked up once per search). [`Error::Cancelled`] when
    /// the token was cancelled, e.g. while waiting for another open.
    fn get(&self, cancel: Option<&CancelToken>) -> Result<Option<&FmIndex>> {
        let found = self.found.get_or_init(|| self.index.fm_sidecar_for(&self.searcher, cancel));
        CancelToken::check(cancel)?;
        Ok(found.0.as_deref())
    }
}

impl LineIndex {
    /// The doc ranges (inclusive, sorted, merged) that can hold a hit of
    /// `scope` in the catalog-ordered `segment`. Every in-scope doc is
    /// inside them; the collector still checks each hit.
    pub(crate) fn scope_doc_ranges(&self, segment: &SegmentReader, scope: &HitScope) -> Result<Vec<(DocId, DocId)>> {
        let max_doc = segment.max_doc();
        let mut out: Vec<(DocId, DocId)> = Vec::new();
        if let Some(books) = &scope.books {
            let map = self.book_docs(segment)?;
            out.extend(books.iter().filter_map(|b| map.get(b).copied()));
        } else {
            out.push((0, max_doc.saturating_sub(1)));
        }
        if let Some(ranges) = &scope.ranges {
            let mut by_position = Vec::with_capacity(ranges.len());
            for &(first, last) in ranges {
                let a = if first == 0 { 0 } else { self.first_doc_after(segment, first - 1)? };
                let b = self.first_doc_after(segment, last)?;
                if a < b {
                    by_position.push((a, b - 1));
                }
            }
            out = intersect_ranges(out, by_position);
        }
        out.sort_unstable();
        let mut merged: Vec<(DocId, DocId)> = Vec::with_capacity(out.len());
        for (a, b) in out {
            match merged.last_mut() {
                Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        Ok(merged)
    }

    /// Each book's first and last doc in `segment`, read once per segment.
    fn book_docs(&self, segment: &SegmentReader) -> Result<BookDocs> {
        let id = segment.segment_id();
        let mut cache = self.book_docs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached, map)) = cache.as_ref() {
            if *cached == id {
                return Ok(map.clone());
            }
        }
        let column = crate::index::lines::fast_u64(segment, self.fields.book_id)?;
        let mut map: std::collections::HashMap<u64, (DocId, DocId)> = std::collections::HashMap::new();
        // a book's docs are one run in catalog order: the map is touched
        // once per run, and a full column is read in blocks (one doc = one row)
        let mut run: Option<(u64, DocId)> = None;
        let close = |map: &mut std::collections::HashMap<u64, (DocId, DocId)>, book: u64, first: DocId, last: DocId| {
            map.entry(book).and_modify(|r| { r.0 = r.0.min(first); r.1 = r.1.max(last) }).or_insert((first, last));
        };
        let max_doc = segment.max_doc();
        let full = matches!(column.index, tantivy::columnar::ColumnIndex::Full);
        let mut block = vec![0u64; (max_doc as usize).min(65_536)];
        let mut doc: DocId = 0;
        while doc < max_doc {
            let n = (max_doc - doc).min(block.len() as u32) as usize;
            if full {
                column.values.get_range(doc as u64, &mut block[..n]);
            } else {
                for (i, v) in block[..n].iter_mut().enumerate() {
                    *v = column.first(doc + i as u32).unwrap_or(0);
                }
            }
            for (i, &book) in block[..n].iter().enumerate() {
                let d = doc + i as u32;
                match run {
                    Some((b, _)) if b == book => {}
                    Some((b, first)) => {
                        close(&mut map, b, first, d - 1);
                        run = Some((book, d));
                    }
                    None => run = Some((book, d)),
                }
            }
            doc += n as u32;
        }
        if let Some((b, first)) = run {
            close(&mut map, b, first, max_doc - 1);
        }
        let map = Arc::new(map);
        *cache = Some((id, map.clone()));
        Ok(map)
    }

    /// The span slot for one group, reporting into `sink`. None when the
    /// group cannot search.
    fn group_slot(
        &self,
        group: &GroupSpec,
        sink: &MatchedTermsSink,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<Option<Arc<dyn SpanTermSource>>> {
        let field = self.fields.text;
        if let Some((terms, truncated)) = self.fm_terms(walk, searcher, group)? {
            if truncated {
                sink.mark_truncated();
            }
            let mut q = ExactTermsQuery::new(field, terms);
            q.set_matched_terms_sink(sink.clone());
            return Ok(Some(q.span_slot()));
        }
        Ok(match group {
            GroupSpec::Word { word, options } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = HebrewWalkQuery::new(field, word.clone(), self.walk_options(options));
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(q.span_slot(searcher)?)
            }
            GroupSpec::Wildcard { pattern, ignore_quotes } => {
                let q = if *ignore_quotes {
                    HebrewWildcardQuery::new_ignoring_quotes(field, pattern)
                } else {
                    HebrewWildcardQuery::new(field, pattern)
                };
                let Ok(mut q) = q else { return Ok(None) };
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(q.span_slot(searcher)?)
            }
            GroupSpec::Grammar { word, prefixes, suffixes, ignore_quotes } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = crate::HebrewGrammarQuery::new(field, word.clone(), *prefixes, *suffixes);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(q.span_slot(searcher)?)
            }
            GroupSpec::Fuzzy { word, distance, ignore_quotes, exact_quotes } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = HebrewFuzzyQuery::new(field, word.clone(), *distance);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_quote_free_terms(!*exact_quotes);
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(q.span_slot(searcher)?)
            }
            GroupSpec::Unindexed { .. } | GroupSpec::Substring { .. } => None,
            GroupSpec::Regex { pattern } => {
                let mut q = HebrewRegexQuery::new(field, pattern).map_err(|e| Error::Unsupported(e.to_string()))?;
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(q.span_slot(searcher)?)
            }
            GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } => {
                self.group_slot(group, sink, searcher, walk)?
            }
            GroupSpec::Capped { group, cap } => self.group_slot(group, sink, searcher, Walk { cap: *cap, ..walk })?,
            GroupSpec::Any { alternatives } => {
                let mut sources = Vec::new();
                for a in alternatives {
                    if let Some(s) = self.group_slot(a, sink, searcher, walk)? {
                        sources.push(s);
                    }
                }
                match sources.len() {
                    0 => None,
                    1 => sources.pop(),
                    _ => Some(Arc::new(AnySource(sources))),
                }
            }
        })
    }

    /// The span query over `groups` with per-pair `gaps` (`ordered` or
    /// pairwise either order), or, with `window`, all groups in any order
    /// inside one window of that many positions (gaps then unused). Every
    /// group must be searchable (a skipped group would shift the gaps);
    /// None when one is not.
    fn span_query(
        &self,
        groups: &[GroupSpec],
        gaps: &[u32],
        ordered: bool,
        window: Option<u32>,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
        sinks: &mut Vec<MatchedTermsSink>,
    ) -> Result<Option<SpanQuery>> {
        if !self.options.positions {
            return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(
                "per-pair word spacing needs an index built with positions".into(),
            )));
        }
        if window.is_none() && gaps.len() + 1 != groups.len() {
            return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                "gaps must have one entry per consecutive pair: {} groups, {} gaps",
                groups.len(),
                gaps.len()
            ))));
        }
        let mut span: Option<SpanQuery> = None;
        let first_sink = sinks.len();
        for (i, group) in groups.iter().enumerate() {
            let sink = MatchedTermsSink::new();
            let Some(slot) = self.group_slot(group, &sink, searcher, walk)? else {
                // no partial matcher over the groups before this one
                sinks.truncate(first_sink);
                return Ok(None);
            };
            sinks.push(sink);
            span = Some(match span {
                None => SpanQuery::new(self.fields.text, slot),
                Some(s) => s.then_within(gaps.get(i - 1).copied().unwrap_or(0), slot),
            });
        }
        let mut span = span.expect("at least one group");
        span.set_ordered(ordered);
        span.set_window(window);
        Ok(Some(span))
    }

    /// The query for one slot, reporting into `sink`; None when the slot
    /// cannot search (skipped).
    fn group_query(
        &self,
        group: &GroupSpec,
        sink: &MatchedTermsSink,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<Option<Box<dyn Query>>> {
        if let Some((terms, truncated)) = self.fm_terms(walk, searcher, group)? {
            if truncated {
                sink.mark_truncated();
            }
            let mut q = ExactTermsQuery::new(self.fields.text, terms);
            q.set_matched_terms_sink(sink.clone());
            return Ok(Some(Box::new(q)));
        }
        Ok(match group {
            GroupSpec::Word { word, options } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = HebrewWalkQuery::new(self.fields.text, word.clone(), self.walk_options(options));
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(Box::new(q))
            }
            GroupSpec::Wildcard {
                pattern,
                ignore_quotes,
            } => {
                let parsed = if *ignore_quotes {
                    HebrewWildcardQuery::new_ignoring_quotes(self.fields.text, pattern)
                } else {
                    HebrewWildcardQuery::new(self.fields.text, pattern)
                };
                let Ok(mut q) = parsed else { return Ok(None) };
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(Box::new(q))
            }
            GroupSpec::Grammar {
                word,
                prefixes,
                suffixes,
                ignore_quotes,
            } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = crate::HebrewGrammarQuery::new(self.fields.text, word.clone(), *prefixes, *suffixes);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(Box::new(q))
            }
            GroupSpec::Fuzzy { word, distance, ignore_quotes, exact_quotes } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let mut q = HebrewFuzzyQuery::new(self.fields.text, word.clone(), *distance);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_quote_free_terms(!*exact_quotes);
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(Box::new(q))
            }
            GroupSpec::Unindexed { .. } | GroupSpec::Substring { .. } => None,
            GroupSpec::Regex { pattern } => {
                let mut q =
                    HebrewRegexQuery::new(self.fields.text, pattern).map_err(|e| Error::Unsupported(e.to_string()))?;
                q.set_marked_terms(self.options.keep_marks);
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                Some(Box::new(q))
            }
            GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } => {
                self.group_query(group, sink, searcher, walk)?
            }
            GroupSpec::Capped { group, cap } => self.group_query(group, sink, searcher, Walk { cap: *cap, ..walk })?,
            GroupSpec::Any { alternatives } => {
                let mut parts: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                for a in alternatives {
                    if let Some(q) = self.group_query(a, sink, searcher, walk)? {
                        parts.push((Occur::Should, q));
                    }
                }
                match parts.len() {
                    0 => None,
                    1 => parts.into_iter().next().map(|(_, q)| q),
                    _ => Some(Box::new(BooleanQuery::new(parts))),
                }
            }
        })
    }

    /// The terms matched by the [`GroupSpec::Unmarked`] members of the main
    /// query and not by any marked member of it or of its phrase
    /// alternatives (Otzaria paints the union of the marked terms). The
    /// members are walked again on their own, only when a search has one.
    fn unmarked_terms(
        &self,
        request: &SearchRequest,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<std::collections::HashSet<String>> {
        fn split<'g>(g: &'g GroupSpec, under: bool, u: &mut Vec<&'g GroupSpec>, m: &mut Vec<&'g GroupSpec>) {
            match g {
                GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| split(a, under, u, m)),
                GroupSpec::Unmarked { group } => split(group, true, u, m),
                GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => split(group, under, u, m),
                _ if under => u.push(g),
                _ => m.push(g),
            }
        }
        let (mut u, mut m) = (Vec::new(), Vec::new());
        for g in request.groups.iter().chain(request.phrase_alternatives.iter().flatten()) {
            split(g, false, &mut u, &mut m);
        }
        let terms_of = |members: &[&GroupSpec]| -> Result<std::collections::HashSet<String>> {
            let sink = MatchedTermsSink::new();
            for g in members {
                if let Some(q) = self.group_query(g, &sink, searcher, walk)? {
                    let w = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(searcher))?;
                    for segment in searcher.segment_readers() {
                        let _ = w.scorer(segment, 1.0)?;
                    }
                }
            }
            Ok(sink.take_strings().into_iter().collect())
        };
        let unmarked = terms_of(&u)?;
        if unmarked.is_empty() {
            return Ok(unmarked);
        }
        let marked = terms_of(&m)?;
        Ok(unmarked.into_iter().filter(|t| !marked.contains(t)).collect())
    }

    /// `query` restricted to the lines that carry an attached mark (the
    /// `marked` flag of a `keep_marks` index).
    fn marked_lines_only(&self, query: Box<dyn Query>) -> Result<Box<dyn Query>> {
        let field = self.marked_field()?;
        let marked = tantivy::query::TermQuery::new(
            tantivy::Term::from_field_u64(field, crate::index::lines::MARKED_LINE),
            tantivy::schema::IndexRecordOption::Basic,
        );
        Ok(Box::new(BooleanQuery::new(vec![(Occur::Must, query), (Occur::Must, Box::new(marked))])))
    }

    /// The `marked` line flag, or the error a vocalized search gets on an
    /// index that cannot serve it.
    pub(crate) fn marked_field(&self) -> Result<tantivy::schema::Field> {
        if !self.options.keep_marks {
            return Err(Error::Unsupported(
                "nikud / te'amim matching (match_nikud, match_teamim) needs an index built with keep_marks".into(),
            ));
        }
        self.fields.marked.ok_or_else(|| {
            Error::Unsupported("this keep_marks index predates the vocalized line flag: rebuild it".into())
        })
    }

    /// Errors when `request` asks for vocalized matching the index cannot serve.
    fn check_vocalized(&self, request: &SearchRequest) -> Result<()> {
        fn wants(g: &GroupSpec) -> bool {
            match g {
                GroupSpec::Word { options, .. } => options.match_nikud || options.match_teamim,
                // a wildcard / fuzzy word with typed marks left is vocalized
                GroupSpec::Wildcard { pattern: w, .. } | GroupSpec::Fuzzy { word: w, .. } => {
                    w.chars().any(crate::tokenizer::character_classifier::is_term_mark)
                }
                GroupSpec::Any { alternatives } => alternatives.iter().any(wants),
                GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
                    wants(group)
                }
                _ => false,
            }
        }
        let ex = request.exclude.as_ref();
        let any = request.vocalized
            || ex.is_some_and(|e| e.vocalized || e.groups.iter().any(wants) || e.phrase_alternatives.iter().flatten().any(wants))
            || request.groups.iter().any(wants)
            || request.phrase_alternatives.iter().flatten().any(wants);
        if any {
            self.marked_field()?;
        }
        Ok(())
    }

    /// A word's walk options, with the index's mark layout.
    fn walk_options(&self, spec: &WalkOptionsSpec) -> WalkOptions {
        WalkOptions { marked_terms: self.options.keep_marks, ..(*spec).into() }
    }

    /// The FM-index sidecar to expand with, if the index has one for its
    /// current single segment, and whether a sidecar file exists but is
    /// unusable (the search then runs walks and carries
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`](crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE)).
    fn fm_sidecar_for(&self, searcher: &tantivy::Searcher, cancel: Option<&CancelToken>) -> (Option<Arc<FmIndex>>, bool) {
        if !self.search_paths().fm_sidecar {
            return (None, false);
        }
        let found = match self.fm.lookup_cancellable(&self.dir, searcher, self.fields.text, cancel) {
            // a cancelled wait for another open says nothing about the file
            _ if cancel.is_some_and(|t| t.is_cancelled()) => return (None, false),
            crate::index::fm_index::file::FmLookup::Ready(fm) => return (Some(fm), false),
            crate::index::fm_index::file::FmLookup::Missing => (None, false),
            crate::index::fm_index::file::FmLookup::Unusable(_) => (None, true),
        };
        // no usable sidecar: the engine mends it in the background (once per
        // problem, never while a writer is open); this search walks
        self.fm_repair.maybe_start(&self.fm, searcher, self.fields.text, &self.dir);
        found
    }

    /// The exact terms for a group the sidecar can expand (a leading-`*`
    /// wildcard of FtsLib's FM shape, or a fuzzy word under `SEFORIM_FUZZY_PATH=fm`),
    /// verified and capped
    /// like the walk, and whether the cap left terms out. None: the group
    /// runs as a walk.
    fn fm_terms(
        &self,
        walk: Walk<'_>,
        _searcher: &tantivy::Searcher,
        group: &GroupSpec,
    ) -> Result<Option<(Vec<Vec<u8>>, bool)>> {
        // 0 = uncapped (the FM expansion takes a count).
        let cap = if walk.cap == 0 { usize::MAX } else { walk.cap };
        let field = self.fields.text;
        // Every index the search reads (this index and its attached peers on
        // a search over both, issue #44) expands through its own sidecar over
        // its own dictionary; one cap ranks them together (doc counts summed).
        // None: a part has no usable sidecar, so the group walks.
        let sidecars = || -> Result<Option<Vec<(&FmIndex, Arc<tantivy::InvertedIndexReader>)>>> {
            let mut out = Vec::new();
            for part in &walk.fm.parts {
                let Some(fm) = part.get(walk.cancel)? else { return Ok(None) };
                let inverted = part.searcher.segment_readers()[0].inverted_index(field)?;
                out.push((fm, inverted));
            }
            Ok(Some(out))
        };
        match group {
            GroupSpec::Wildcard { pattern, ignore_quotes } => {
                let Some((core, suffix_only)) = expansion::fm_wildcard_shape(pattern, *ignore_quotes) else {
                    return Ok(None);
                };
                let parsed = if *ignore_quotes {
                    HebrewWildcardQuery::new_ignoring_quotes(field, pattern)
                } else {
                    HebrewWildcardQuery::new(field, pattern)
                };
                // A rejected pattern is rejected on both paths (the slot is skipped).
                let Ok(q) = parsed else { return Ok(None) };
                let Some(sidecars) = sidecars()? else { return Ok(None) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                let terms = expansion::expand_wildcard(
                    &parts,
                    &q.automaton(),
                    &core,
                    suffix_only,
                    cap,
                    self.options.keep_marks,
                    walk.cancel,
                )?;
                Ok(Some(terms))
            }
            GroupSpec::Fuzzy { word, distance, ignore_quotes, exact_quotes } => {
                if word.is_empty() || !self.search_paths().fuzzy_through_fm {
                    return Ok(None);
                }
                let mut q = HebrewFuzzyQuery::new(field, word.clone(), *distance);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_quote_free_terms(!*exact_quotes);
                q.set_marked_terms(self.options.keep_marks);
                let Some(sidecars) = sidecars()? else { return Ok(None) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                let terms = if *ignore_quotes {
                    expansion::expand_fuzzy_quote_free(
                        &parts,
                        q.word(),
                        q.distance_limit(),
                        cap,
                        self.options.keep_marks,
                        walk.cancel,
                    )?
                } else {
                    expansion::expand_fuzzy(
                        &parts,
                        &q.automaton(),
                        q.word(),
                        q.distance_limit(),
                        cap,
                        self.options.keep_marks,
                        walk.cancel,
                    )?
                };
                Ok(Some(terms))
            }
            GroupSpec::Substring { fragment } => {
                // checked by `substring_declined` before any slot is built
                let Some(sidecars) = sidecars()? else { return Ok(Some((Vec::new(), true))) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                Ok(Some(expansion::expand_substring(
                    &parts,
                    fragment,
                    cap,
                    self.options.keep_marks,
                    walk.decline,
                    walk.cancel,
                )?))
            }
            GroupSpec::Word { word, options } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let q = HebrewWalkQuery::new(field, word.clone(), self.walk_options(options));
                let Some(cores) = q.substring_cores() else { return Ok(None) };
                let Some(sidecars) = sidecars()? else { return Ok(None) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                let pinned = crate::search::word_matching::ignore_nikud::exact_forms(word);
                let accepts = q.acceptor();
                let rank = q.expansion_rank();
                expansion::expand_cores(
                    &parts,
                    &*accepts,
                    &cores,
                    cap,
                    self.options.keep_marks,
                    &pinned,
                    rank.as_deref().map(|r| r as &dyn Fn(&[u8]) -> u32),
                    walk.cancel,
                )
            }
            _ => Ok(None),
        }
    }

    /// True when a substring slot of `request` cannot be answered from the
    /// index (FtsLib's null): a word with no indexable fragment, or no
    /// usable FM sidecar.
    fn substring_declined(&self, request: &SearchRequest, fm: &FmSlot<'_>) -> Result<bool> {
        fn walk(g: &GroupSpec, out: &mut Vec<String>) {
            match g {
                GroupSpec::Substring { fragment } => out.push(fragment.clone()),
                GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| walk(a, out)),
                GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
                    walk(group, out)
                }
                _ => {}
            }
        }
        let mut fragments = Vec::new();
        request.groups.iter().for_each(|g| walk(g, &mut fragments));
        if fragments.is_empty() {
            return Ok(false);
        }
        if fragments.iter().any(|f| crate::index::fm_index::file::text_form(f).is_empty()) {
            return Ok(true);
        }
        Ok(!fm.all_ready()?)
    }

    /// Runs a search given as [`SearchOptions`] (the public API): the query
    /// string is parsed by FtsLib's rules and each word becomes one walk with
    /// its options (global, overridden per word).
    pub fn search_options(&self, options: &SearchOptions) -> Result<SearchResult> {
        self.search(&options.to_request(self.options.keep_marks)?)
    }

    /// Runs `request`. Every matching line comes back in `request.order`
    /// (catalog order by default);
    /// the host fetches texts (in its own batches) and locates snippets
    /// through the returned session, which applies the word-distance and
    /// order filters.
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResult> {
        self.search_cancellable(request, None)
    }

    /// [`search_options`](Self::search_options) with a cancel token: the
    /// search, and the returned session's locate / count calls, stop with
    /// [`Error::Cancelled`] once `cancel` is cancelled.
    pub fn search_options_cancellable(
        &self,
        options: &SearchOptions,
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        self.search_cancellable(&options.to_request(self.options.keep_marks)?, cancel)
    }

    /// [`search`](Self::search) with a cancel token (see
    /// [`search_options_cancellable`](Self::search_options_cancellable)).
    pub fn search_cancellable(&self, request: &SearchRequest, cancel: Option<CancelToken>) -> Result<SearchResult> {
        let plan = self.plan(request)?;
        if let Some(lead) = &plan.lead {
            return lead.search_in(&plan.request, &plan.peers, cancel);
        }
        self.search_in(&plan.request, &plan.peers, cancel)
    }

    fn search_in(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        // Resume guard (issue #12): positions are only comparable within
        // one order identity. (A commit landing between this stamp and the
        // search's own snapshot is caught by the next page's check.)
        let stamp = self.order_stamp_for(peers)?;
        if request.after_position.is_some() && request.resume_stamp.as_ref().is_some_and(|s| *s != stamp) {
            return Err(Error::StaleResume);
        }
        let mut result = self.search_unstamped(request, peers, cancel)?;
        result.order_stamp = stamp;
        // a streamed search (an index with positions) is complete on return
        result.pull(usize::MAX, None)?;
        Ok(result)
    }

    /// [`search_cancellable`](Self::search_cancellable) that returns as soon
    /// as the first hits are decided (issue #21): on an index with positions
    /// the rest stream in, in the search's order, while the host reads them;
    /// take them in with [`SearchResult::pull`] (the hit list, its counts
    /// and the snippet session work on the hits taken in so far; the counts
    /// are exact once [`SearchResult::is_complete`]). Cancelling `cancel`
    /// stops the stream (the next pull returns [`Error::Cancelled`]). On an
    /// index without positions a catalog-order search streams its candidates
    /// the same way, as the scan reads them (the host checks each fetched
    /// line's text, as FtsLib's FTS5 stream); with cross-line matching (no
    /// positions), relevance or generation order the result is complete at
    /// once, as from [`search`](Self::search).
    pub fn search_streaming(&self, request: &SearchRequest, cancel: Option<CancelToken>) -> Result<SearchResult> {
        let plan = self.plan(request)?;
        if let Some(lead) = &plan.lead {
            return lead.stream_in(&plan.request, &plan.peers, cancel);
        }
        self.stream_in(&plan.request, &plan.peers, cancel)
    }

    fn stream_in(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        let stamp = self.order_stamp_for(peers)?;
        if request.after_position.is_some() && request.resume_stamp.as_ref().is_some_and(|s| *s != stamp) {
            return Err(Error::StaleResume);
        }
        let mut result = self.search_unstamped(request, peers, cancel)?;
        result.order_stamp = stamp;
        result.pull(1, None)?;
        Ok(result)
    }

    /// [`search_streaming`](Self::search_streaming) for [`SearchOptions`].
    pub fn search_options_streaming(
        &self,
        options: &SearchOptions,
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        self.search_streaming(&options.to_request(self.options.keep_marks)?, cancel)
    }

    /// The index's current order identity (see [`SearchInfo::order_stamp`]):
    /// a hash of the searchable segments' ids and delete opstamps, read from
    /// the index meta (no reader is opened).
    pub fn order_stamp(&self) -> Result<String> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        // a writer's refreshed view (LineWriter::refresh) is not in the index
        // meta: its identity is the snapshot's segments and generation, so
        // every refresh is a new order and a resume across one fails
        if self.reader.is_live() {
            let searcher = self.reader.searcher();
            eat(b"live");
            for segment in searcher.segment_readers() {
                eat(segment.segment_id().uuid_string().as_bytes());
            }
            eat(&searcher.generation().generation_id().to_le_bytes());
            return Ok(format!("{h:016x}"));
        }
        for segment in self.index.searchable_segment_metas()? {
            eat(segment.id().uuid_string().as_bytes());
            eat(&segment.delete_opstamp().map_or(u64::MAX, |o| o).to_le_bytes());
        }
        Ok(format!("{h:016x}"))
    }

    /// The indexes a request reads and the request to run on them
    /// (issue #44): the set is this index plus its attached peers, one union.
    /// `Own` reads this index alone, `Peers` the peers (this index too when
    /// its rules make it one): without that, the first peer leads and the
    /// rest are its peers.
    fn plan(&self, request: &SearchRequest) -> Result<Plan> {
        use crate::index::lines::Sources;
        let attached = self.peers();
        let (lead, peers) = match request.sources {
            Sources::Own => (None, Vec::new()),
            Sources::All => (None, attached),
            Sources::Peers if self.rules().peer => (None, attached),
            Sources::Peers => {
                let mut it = attached.into_iter();
                let first = it.next().ok_or_else(|| Error::Unsupported("no peer index is attached".into()))?;
                (Some(first), it.collect())
            }
        };
        let mut request = request.clone();
        request.sources = Sources::Own;
        Ok(Plan { lead, peers, request })
    }

    /// The searcher of a search over this index and `peers`: one index's,
    /// or the union of their segments.
    pub(crate) fn request_searcher(&self, peers: &[Arc<LineIndex>]) -> Result<tantivy::Searcher> {
        let own = self.reader.searcher();
        if peers.is_empty() {
            return Ok(own);
        }
        let all: Vec<_> = std::iter::once(own).chain(peers.iter().map(|p| p.reader.searcher())).collect();
        Ok(tantivy::Searcher::union(&all)?)
    }

    /// [`Self::order_stamp`] of this index and `peers`.
    fn order_stamp_for(&self, peers: &[Arc<LineIndex>]) -> Result<String> {
        let mut stamp = self.order_stamp()?;
        for p in peers {
            stamp = format!("{stamp}+{}", p.order_stamp()?);
        }
        Ok(stamp)
    }

    fn search_unstamped(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        CancelToken::check(cancel.as_ref())?;
        if request.line_regex.is_some() {
            return Err(Error::Unsupported(
                "a line regex (a pattern crossing spaces, or with ^, $ or \\b) is not a library search: it runs in one book's text (the book view)".into(),
            ));
        }
        self.check_vocalized(request)?;
        // Otzaria's word options know whether the word stands alone (its
        // single-word vs phrase budgets): mark the words of a multi-word query.
        // The negative query is built the same way (Otzaria builds it with
        // the positive's builder): its words are phrase words when it has several.
        let phrase;
        let negative_phrase = request.exclude.as_ref().is_some_and(|e| e.groups.len() > 1);
        let request = if request.groups.len() > 1 || negative_phrase {
            let mut r = request.clone();
            if r.groups.len() > 1 {
                r.groups.iter_mut().for_each(mark_phrase_word);
            }
            if let Some(e) = r.exclude.as_mut().filter(|e| e.groups.len() > 1) {
                e.groups.iter_mut().for_each(mark_phrase_word);
            }
            phrase = r;
            &phrase
        } else {
            request
        };
        let keep_marks = self.options.keep_marks;
        let locator = if keep_marks {
            SnippetWindowLocator::keeping_marks(request.context_words)
        } else {
            SnippetWindowLocator::new(request.context_words)
        };
        // Partial matching: at least `min` of the searchable groups. Clamped
        // to 1..n like Otzaria's WordMatch::min_words; n or more = all. (n
        // counts the request's groups; Otzaria counts distinct materialized
        // words, which differs only for duplicate words or rejected wildcards.)
        let partial_min = request
            .min_groups
            .filter(|&k| k < request.groups.len())
            .map(|k| k.max(1));
        let partial = partial_min.is_some();
        // Otzaria's proximity (partial matching wins over it).
        // The same-section scope: no distance, order or proximity (Otzaria).
        let section = request.same_section;
        let proximity = match (&request.proximity, partial || section) {
            (Some(p), false) if !request.groups.is_empty() => Some(p.resolve(request.groups.len())?),
            _ => None,
        };
        // Cross-line: per-pair gaps cross the break in order only.
        let cross = request.cross_line && !section && request.required_phrases.is_empty();
        if cross && request.gaps.is_some() && !partial && proximity.is_none() && !request.require_ordered {
            return Err(Error::Unsupported(
                "cross-line matching with per-pair gaps needs the words in order (require_ordered)".into(),
            ));
        }
        let mut session = SnippetSession {
            matchers: Vec::new(),
            original_group_count: request.groups.len(),
            require_ordered: request.require_ordered && !partial,
            max_word_distance: if partial { usize::MAX } else { request.max_word_distance.unwrap_or(usize::MAX) },
            context_words: request.context_words,
            keep_marks,
            min_groups: 0,
            negative: Vec::new(),
            terms: TermTable::default(),
            locator,
            pool: Vec::new(),
            count_needs_text: false,
            cancel: cancel.clone(),
            cross_line: cross,
            positions: None,
            force_positions: false,
            unmarked: Default::default(),
            group_terms: vec![Vec::new(); request.groups.len()],
            match_mode: crate::MatchMode::BestWindow,
            word_span: self.options.positions,
            word_windows: request.word_windows && self.options.positions,
        };
        session.locator.set_word_span(session.word_span);
        if section {
            session.require_ordered = false;
            session.max_word_distance = usize::MAX;
        }

        let fm = FmSlot::new(self, peers, cancel.as_ref());
        let searcher = fm.searcher()?;
        let walk = Walk { fm: &fm, cap: request.max_expanded_terms, cancel: cancel.as_ref(), decline: request.decline_over_cap };
        if self.substring_declined(request, &fm)? {
            let notices = if fm.unusable() {
                vec![crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE.to_string()]
            } else {
                Vec::new()
            };
            return Ok(SearchResult::declined_with(session, notices));
        }
        let mut sinks = Vec::new();
        let mut relevance = request.order == ResultsOrder::Relevance;
        if request.with_scores && relevance {
            return Err(Error::Unsupported("with_scores is BM25; order \"relevance\" has its own scores: use one".into()));
        }
        let bm25_scoring = request.with_scores;
        // The request groups the main sinks belong to, when not all of them
        // (the plain AND skips the slots that cannot search).
        let mut main_slot_ids: Option<Vec<usize>> = None;

        let main_query: Option<Box<dyn Query>> = if section {
            // Same-section scope: each word's walk gives its lines (and
            // fills its sink); sections holding all (or `min`) of the words
            // survive; the hits are their lines holding a word.
            same_section::require(self)?;
            let mut weights = Vec::new();
            let mut searched = Vec::new();
            for (gi, group) in request.groups.iter().enumerate() {
                let sink = MatchedTermsSink::new();
                if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                    // a vocalized search: a word counts only on a marked line
                    let q = if request.vocalized { self.marked_lines_only(q)? } else { q };
                    weights.push(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?);
                    sinks.push(sink);
                    searched.push(gi);
                }
            }
            main_slot_ids = Some(searched);
            if weights.is_empty() {
                None
            } else {
                // pass 1: each word's lines and sections, (word, segment) in parallel
                let per_word = same_section::collect(&weights, &searcher, self.fields.section_id, true, cancel.as_ref())?;
                let n = per_word.len();
                let min = partial_min.map_or(n, |m| m.min(n));
                let union = same_section::union_docs(&per_word, searcher.segment_readers().len());
                let union: Box<dyn Query> = Box::new(DocSetQuery::new(&searcher, union));
                if min > 1 {
                    // pass 2: the words' lines, gated to the surviving sections
                    let allowed = same_section::surviving(per_word.into_iter().map(|w| w.sections).collect(), min);
                    Some(Box::new(same_section::SectionFilteredQuery::new(union, self.fields.section_id, Arc::new(allowed))) as Box<dyn Query>)
                } else {
                    Some(union)
                }
            }
        } else if let Some(prox) = &proximity {
            if self.options.positions && request.groups.len() > 1 {
                // One span query: the rule checked on each candidate's positions.
                let (gaps, window) = match prox {
                    Proximity::Ordered { gaps } => (gaps.clone(), None),
                    Proximity::AnyOrder { max_span } => (Vec::new(), Some(*max_span)),
                };
                self.span_query(&request.groups, &gaps, true, window, &searcher, walk, &mut sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                // Without positions: every group present; the locator
                // validates the rule on the text. All groups must search.
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in &request.groups {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                if !complete {
                    sinks.clear();
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            }
        } else if let (Some(gaps), false) = (&request.gaps, partial) {
            // Per-pair spacing: a span query, one slot per group, each gap its own limit.
            self.span_query(&request.groups, gaps, request.require_ordered, None, &searcher, walk, &mut sinks)?
                .map(|q| Box::new(q) as Box<dyn Query>)
        } else {
            // One query + one sink per searchable slot. Rejected wildcards skip
            // their slot (it still counts in original_group_count).
            let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
            let mut searched = Vec::new();
            for (gi, group) in request.groups.iter().enumerate() {
                let sink = MatchedTermsSink::new();
                if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                    clauses.push((Occur::Must, q));
                    sinks.push(sink);
                    searched.push(gi);
                }
            }
            main_slot_ids = Some(searched);
            if clauses.is_empty() {
                None
            } else {
                Some(match partial_min {
                    Some(min) if min < clauses.len() => {
                        let should: Vec<(Occur, Box<dyn Query>)> =
                            clauses.into_iter().map(|(_, q)| (Occur::Should, q)).collect();
                        Box::new(BooleanQuery::with_minimum_required_clauses(should, min))
                            as Box<dyn Query>
                    }
                    _ => Box::new(BooleanQuery::new(clauses)),
                })
            }
        };

        // Every sink of this search (main query, phrase alternatives, negative
        // query): the result is truncated when any walk hit its cap.
        let mut watched: Vec<MatchedTermsSink> = sinks.clone();
        // Decline over the cap (issue G-K1): an expansion answered while the
        // slots were built (the FM sidecar's) declines before any doc is read.
        if request.decline_over_cap && watched.iter().any(|s| s.is_truncated()) {
            return Ok(SearchResult::declined_with(session, Vec::new()));
        }
        // Phrase alternatives (Otzaria's acronym expansions): each an
        // adjacent, ordered, all-words phrase, ORed with the main query.
        let mut alternatives: Vec<(Vec<MatchedTermsSink>, Box<dyn Query>)> = Vec::new();
        let mut alternative_groups: Vec<&[GroupSpec]> = Vec::new();
        for phrase in &request.phrase_alternatives {
            if phrase.is_empty() {
                continue;
            }
            let mut alt_sinks = Vec::new();
            let q: Option<Box<dyn Query>> = if self.options.positions && phrase.len() > 1 {
                self.span_query(phrase, &vec![0; phrase.len() - 1], true, None, &searcher, walk, &mut alt_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            alt_sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            if let Some(q) = q {
                watched.extend(alt_sinks.iter().cloned());
                alternatives.push((alt_sinks, q));
                alternative_groups.push(phrase.as_slice());
            }
        }
        // Relevance order: the main query's slots, the shape of its score,
        // and a copy of it to tell its hits from the phrases' (the score adds
        // the main query's part only to its own hits).
        let main_slots: Vec<&GroupSpec> = match &main_slot_ids {
            Some(ids) => ids.iter().map(|&i| &request.groups[i]).collect(),
            None => request.groups.iter().collect(),
        };
        let shape = order::Shape::of(
            main_slots.len(),
            partial || section,
            proximity.as_ref(),
            request.gaps.as_deref(),
            request.require_ordered,
        );
        // A relevance score that needs positions the index lacks: the hits
        // come back in catalog order, with a notice (not an error).
        let mut notices: Vec<String> = Vec::new();
        // The sidecar is looked up on first use, possibly by an exclude or
        // cross-line query built further down: its notice is added on return.
        let with_fm_notice = |mut notices: Vec<String>| {
            if fm.unusable() {
                notices.insert(0, crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE.to_string());
            }
            notices
        };
        if relevance
            && order::lacks_positions(
                self.options.positions,
                !request.vocalized,
                main_query.is_some().then_some((shape, main_slots.as_slice())),
                &alternative_groups,
                request.fuzzy_phrase_from_texts,
            )
        {
            relevance = false;
            notices.push(order::NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string());
        }
        let main_membership: Option<Box<dyn Query>> = if relevance && !alternatives.is_empty() {
            main_query.as_ref().map(|q| q.box_clone())
        } else {
            None
        };
        let query: Box<dyn Query> = match (main_query, alternatives.is_empty()) {
            (None, true) => return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices))),
            (Some(q), true) => q,
            (main, false) => {
                let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                if let Some(q) = main {
                    should.push((Occur::Should, q));
                }
                for (_, q) in &alternatives {
                    should.push((Occur::Should, q.box_clone()));
                }
                Box::new(BooleanQuery::new(should))
            }
        };

        // Otzaria's vocalized mode: only the lines that carry a mark.
        let query = if request.vocalized { self.marked_lines_only(query)? } else { query };

        // The negative query (see ExcludeSpec) and its phrase alternatives:
        // each excluded in the query itself, or on the text at locate time.
        // Text-level parts: their sinks and limits (distance, order, proximity).
        let mut text_negatives: Vec<(Vec<MatchedTermsSink>, usize, bool, Option<Proximity>)> = Vec::new();
        // A vocalized negative (and its phrases) sees only lines that carry a mark.
        let negative_vocalized = request.exclude.as_ref().is_some_and(|e| e.vocalized);
        let mut query_negatives: Vec<Box<dyn Query>> = Vec::new();
        // Builds the scorers once so the walks report the excluded forms of
        // a text-level part; the docs themselves are not needed.
        let fill_sinks = |q: &dyn Query| -> Result<()> {
            let w = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?;
            for segment in searcher.segment_readers() {
                let _ = w.scorer(segment, 1.0)?;
            }
            Ok(())
        };
        let mut drop_sections: Option<Arc<std::collections::HashSet<SectionKey>>> = None;
        if let Some(ex) = request.exclude.as_ref().filter(|e| e.same_section) {
            // Otzaria's SameSection negative scope: every line of a section
            // holding every negative word (or a phrase alternative's words)
            // is dropped.
            same_section::require(self)?;
            let section_sinks = std::cell::RefCell::new(Vec::new());
            let sections_all = |groups: &[GroupSpec]| -> Result<std::collections::HashSet<SectionKey>> {
                let mut weights = Vec::new();
                for group in groups {
                    let sink = MatchedTermsSink::new();
                    if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                        section_sinks.borrow_mut().push(sink.clone());
                        let q = if ex.vocalized { self.marked_lines_only(q)? } else { q };
                        weights.push(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?);
                    }
                }
                // Otzaria's SectionIdsCollector per word, (word, segment) in parallel
                let per_word = same_section::collect(&weights, &searcher, self.fields.section_id, false, cancel.as_ref())?;
                let n = per_word.len();
                Ok(same_section::surviving(per_word.into_iter().map(|w| w.sections).collect(), n))
            };
            let mut blocked = sections_all(&ex.groups)?;
            for phrase in &ex.phrase_alternatives {
                blocked.extend(sections_all(phrase)?);
            }
            watched.extend(section_sinks.into_inner());
            if !blocked.is_empty() {
                drop_sections = Some(Arc::new(blocked));
            }
        }
        if let Some(ex) = request.exclude.as_ref().filter(|e| !e.same_section) {
            let mut negative_sinks: Vec<MatchedTermsSink> = Vec::new();
            let ex_proximity = match &ex.proximity {
                Some(p) if ex.groups.len() > 1 => Some(p.resolve(ex.groups.len())?),
                _ => None,
            };
            let negative: Option<Box<dyn Query>> = if let (Some(prox), true) = (&ex_proximity, self.options.positions) {
                let (gaps, window) = match prox {
                    Proximity::Ordered { gaps } => (gaps.clone(), None),
                    Proximity::AnyOrder { max_span } => (Vec::new(), Some(*max_span)),
                };
                self.span_query(&ex.groups, &gaps, true, window, &searcher, walk, &mut negative_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else if let (Some(gaps), None) = (&ex.gaps, &ex.proximity) {
                self.span_query(&ex.groups, gaps, ex.require_ordered, None, &searcher, walk, &mut negative_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                for group in &ex.groups {
                    let sink = MatchedTermsSink::new();
                    if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                        clauses.push((Occur::Must, q));
                        negative_sinks.push(sink);
                    }
                }
                (!clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            if let Some(negative) = negative {
                watched.extend(negative_sinks.iter().cloned());
                let needs_text = if ex_proximity.is_some() {
                    // without positions the rule is checked on the text; a
                    // skipped word would shift the pairs: no exclusion then
                    !self.options.positions && negative_sinks.len() == ex.groups.len()
                } else {
                    let bound = ex.max_word_distance.is_some() || ex.require_ordered;
                    ex.gaps.is_none() && negative_sinks.len() > 1 && bound
                };
                let skip = ex_proximity.is_some() && !self.options.positions && !needs_text;
                if needs_text {
                    fill_sinks(negative.as_ref())?;
                    text_negatives.push((
                        negative_sinks,
                        ex.max_word_distance.unwrap_or(usize::MAX),
                        ex.require_ordered,
                        ex_proximity.clone(),
                    ));
                } else if !skip {
                    query_negatives.push(negative);
                }
            }
            // Phrase alternatives of the negative query, built as the
            // positive's: a span query with positions; without, an AND
            // checked on the text (ordered, distance 0). A phrase with a
            // word that matches no term can never be present: it excludes
            // nothing.
            for phrase in &ex.phrase_alternatives {
                if phrase.is_empty() {
                    continue;
                }
                let mut sinks = Vec::new();
                if self.options.positions && phrase.len() > 1 {
                    if let Some(q) =
                        self.span_query(phrase, &vec![0; phrase.len() - 1], true, None, &searcher, walk, &mut sinks)?
                    {
                        query_negatives.push(Box::new(q));
                    }
                    watched.extend(sinks.iter().cloned());
                    continue;
                }
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                if !complete || clauses.is_empty() {
                    continue;
                }
                let q: Box<dyn Query> = Box::new(BooleanQuery::new(clauses));
                watched.extend(sinks.iter().cloned());
                if phrase.len() > 1 {
                    fill_sinks(q.as_ref())?;
                    text_negatives.push((sinks, 0, true, None));
                } else {
                    query_negatives.push(q);
                }
            }
        }
        // The query-level negatives, for the cross-line pass (applied to its line L).
        let negative_union: Option<Box<dyn Query>> = match query_negatives.len() {
            0 => None,
            _ if cross => {
                let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                for q in &query_negatives {
                    let q = if negative_vocalized { self.marked_lines_only(q.box_clone())? } else { q.box_clone() };
                    should.push((Occur::Should, q));
                }
                Some(Box::new(BooleanQuery::new(should)))
            }
            _ => None,
        };
        // Required quoted phrases: a Must clause each; without positions
        // their adjacency is checked on the text.
        let mut required_text: Vec<(Vec<MatchedTermsSink>, Vec<u32>)> = Vec::new();
        let mut required_queries: Vec<Box<dyn Query>> = Vec::new();
        // with relevance in lexical fuzzy mode, each phrase's slots and sinks
        let mut required_scored: Vec<(&[GroupSpec], Vec<MatchedTermsSink>)> = Vec::new();
        for (n, phrase) in request.required_phrases.iter().enumerate() {
            if phrase.len() < 2 {
                continue;
            }
            let gaps: Vec<u32> = match request.required_phrase_gaps.get(n) {
                Some(g) if !g.is_empty() => {
                    if g.len() + 1 != phrase.len() {
                        return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                            "required phrase gaps must have one entry per consecutive pair: {} slots, {} gaps",
                            phrase.len(),
                            g.len()
                        ))));
                    }
                    g.clone()
                }
                _ => vec![0; phrase.len() - 1],
            };
            let mut sinks = Vec::new();
            let q: Option<Box<dyn Query>> = if self.options.positions {
                self.span_query(phrase, &gaps, true, None, &searcher, walk, &mut sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            // a phrase that cannot match: no hit can carry it
            let Some(q) = q else {
                let truncated = watched.iter().chain(&sinks).any(|s| s.is_truncated());
                if request.decline_over_cap && truncated {
                    return Ok(SearchResult::declined_with(session, with_fm_notice(notices)));
                }
                return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
            };
            watched.extend(sinks.iter().cloned());
            if !self.options.positions {
                fill_sinks(q.as_ref())?;
                required_text.push((sinks, gaps));
            } else if relevance && request.lexical_fuzzy {
                required_scored.push((phrase.as_slice(), sinks));
            }
            required_queries.push(q);
        }
        let query: Box<dyn Query> = if required_queries.is_empty() {
            query
        } else {
            let mut clauses = vec![(Occur::Must, query)];
            clauses.extend(required_queries.into_iter().map(|q| (Occur::Must, q)));
            Box::new(BooleanQuery::new(clauses))
        };
        let query: Box<dyn Query> = if query_negatives.is_empty() {
            query
        } else {
            let mut clauses = vec![(Occur::Must, query)];
            for q in query_negatives {
                let q = if negative_vocalized { self.marked_lines_only(q)? } else { q };
                clauses.push((Occur::MustNot, q));
            }
            Box::new(BooleanQuery::new(clauses))
        };

        let timing = std::env::var_os("SEFORIM_ENGINE_TIMING").is_some();
        let t = std::time::Instant::now();
        CancelToken::check(cancel.as_ref())?;
        let weight = query.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?;
        if timing {
            eprintln!("  [timing] weight (walks + caps): {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = std::time::Instant::now();
        let mut hits = Vec::new();
        // Relevance order only: each hit's (segment, doc), aligned with `hits`.
        let mut keys: Vec<(u32, DocId)> = Vec::new();
        let books: Option<Arc<HitScope>> = HitScope::of(request);
        let collector = PlacedCollector {
            fields: self.fields,
            scope: books.clone(),
            drop_sections: drop_sections.clone(),
            // relevance scores the docs; positions locate the snippets from them
            keep_docs: relevance || bm25_scoring || self.options.positions,
            after: request.after_position,
        };
        // An index with positions decides every hit from its positions and
        // streams them (issue #21, `crate::search::runner::streamed_hits`); a catalog-order search
        // of the position-sorted index streams straight from the scorer.
        // Cross-line matching keeps the text path (its pairs need texts).
        let paths = self.search_paths();
        let stream = self.options.positions && paths.decide_by_positions;
        let mut scan: Option<crate::search::runner::streamed_hits::Source> = None;
        // (a cross-line search decides its pairs chunk by chunk, see below)
        // An index without positions streams the same way (FtsLib's FTS5 stream): the
        // scan hands out the candidates in catalog order as they are read, with no
        // decision step (the host checks each fetched line's text). Cross-line pairs
        // without positions keep the collected path.
        let may_scan = (stream || !request.cross_line) && paths.stream;
        if may_scan && !relevance && !bm25_scoring && request.order != ResultsOrder::Generation && self.catalog_ordered(&searcher) {
            let segment = &searcher.segment_readers()[0];
            let start = match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            let child = collector.for_segment(0, segment)?;
            let t_scorer = std::time::Instant::now();
            let scorer = weight.scorer(segment, 1.0)?;
            if timing {
                // the walks' scorers read every matching posting here (a walk
                // fills its whole-segment doc bitmap), before the scan starts
                eprintln!("  [timing] scorer (postings read): {:.1} ms", t_scorer.elapsed().as_secs_f64() * 1000.0);
            }
            // a scoped scan jumps between the scope's doc ranges instead of
            // checking every candidate of the whole library
            let ranges = match books.as_deref() {
                Some(scope) => Some(self.scope_doc_ranges(segment, scope)?),
                None => None,
            };
            scan = Some(crate::search::runner::streamed_hits::Source::scan(child, scorer, segment, start, ranges));
        }
        for (ord, segment) in searcher.segment_readers().iter().enumerate().filter(|_| scan.is_none()) {
            CancelToken::check(cancel.as_ref())?;
            // A resume on a position-sorted segment starts at the first doc
            // past the bound (the collector filters the rest either way).
            let start = match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            if start >= segment.max_doc() && start > 0 {
                continue;
            }
            let mut child = collector.for_segment(ord as SegmentOrdinal, segment)?;
            if cancel.is_some() || start > 0 {
                // Cancellable or resumed: walk the scorer (checking the
                // token every 4096 docs), seeking to `start`.
                let mut scorer = weight.scorer(segment, 1.0)?;
                if scorer.doc() < start {
                    scorer.seek(start);
                }
                drain_alive(scorer.as_mut(), segment.alive_bitset(), cancel.as_ref(), |doc, alive| {
                    if alive {
                        child.collect(doc, 0.0);
                    }
                    std::ops::ControlFlow::Continue(())
                })?;
                let (got, docs) = child.drain();
                keys.extend(docs.into_iter().map(|doc| (ord as u32, doc)));
                hits.extend(got);
                continue;
            }
            // `for_each_no_score` does NOT skip deleted docs (tantivy's own
            // collectors check the alive bitset themselves). Without this an
            // updated line (delete + add) came back in its OLD version too,
            // whenever its segment kept other live docs.
            match segment.alive_bitset() {
                Some(alive) => weight.for_each_no_score(segment, &mut |docs| {
                    for &doc in docs {
                        if alive.is_alive(doc) {
                            child.collect(doc, 0.0);
                        }
                    }
                })?,
                None => weight.for_each_no_score(segment, &mut |docs| {
                    for &doc in docs {
                        child.collect(doc, 0.0);
                    }
                })?,
            }
            let (got, docs) = child.drain();
            keys.extend(docs.into_iter().map(|doc| (ord as u32, doc)));
            hits.extend(got);
        }
        if timing {
            eprintln!("  [timing] collect {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
        // The walks ran inside scorer creation: their caps are known now.
        let truncated = watched.iter().any(|s| s.is_truncated());
        if request.decline_over_cap && truncated {
            return Ok(SearchResult::declined_with(session, with_fm_notice(notices)));
        }
        for (sinks, max_word_distance, require_ordered, proximity) in text_negatives {
            let negative_terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
            // a word with no indexed form can never be present: no exclusion
            if negative_terms.iter().all(|g| !g.is_empty()) {
                session.negative.push(NegativeFilter {
                    prepared: PreparedQueryGroups::from_groups(&negative_terms),
                    max_word_distance,
                    require_ordered,
                    proximity,
                    vocalized: negative_vocalized,
                    required: false,
                });
            }
        }

        for (sinks, gaps) in required_text {
            let terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
            if terms.iter().any(|g| g.is_empty()) {
                return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            session.negative.push(NegativeFilter {
                prepared: PreparedQueryGroups::from_groups(&terms),
                max_word_distance: 0,
                require_ordered: true,
                proximity: Some(Proximity::Ordered { gaps }),
                vocalized: false,
                required: true,
            });
        }

        // Terms only unmarked members matched (see GroupSpec::Unmarked).
        if request.groups.iter().chain(request.phrase_alternatives.iter().flatten()).any(has_unmarked) {
            session.unmarked = self.unmarked_terms(request, &searcher, walk)?;
        }

        // Cross-line over several segments: a slot reports a term only from
        // the segments where its scorer was built, and an AND skips the
        // later clauses' scorers in a segment where an earlier one has no
        // term. A pair whose lines sit in different segments (a per-book
        // update, or a build's writer threads) then lost the slot's terms of
        // the other segment. Walk every slot in every segment into its own
        // sink first (the same walk: the same terms; only when it matters).
        if cross && searcher.segment_readers().len() > 1 {
            let walk_all = |group: &GroupSpec, sink: &MatchedTermsSink| -> Result<()> {
                if let Some(q) = self.group_query(group, sink, &searcher, walk)? {
                    let w = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?;
                    for segment in searcher.segment_readers() {
                        let _ = w.scorer(segment, 1.0)?;
                    }
                }
                Ok(())
            };
            for (group, sink) in main_slots.iter().zip(&sinks) {
                walk_all(group, sink)?;
            }
            for ((alt_sinks, _), groups) in alternatives.iter().zip(&alternative_groups) {
                for (group, sink) in groups.iter().zip(alt_sinks) {
                    walk_all(group, sink)?;
                }
            }
        }
        // The main query's matcher, if it can match at all.
        let mut group_terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
        // every slot's terms, empty ones included (aligned with `main_slots`)
        let main_terms = (relevance || bm25_scoring).then(|| group_terms.clone());
        session.group_terms = vec![Vec::new(); request.groups.len()];
        for (k, terms) in group_terms.iter().enumerate() {
            let at = main_slot_ids.as_ref().map_or(k, |ids| ids[k]);
            if let Some(slot) = session.group_terms.get_mut(at) {
                *slot = terms.clone();
            }
        }
        let main_ok = if group_terms.is_empty() {
            false
        } else if let Some(min) = partial_min {
            // a group that matched no indexed word simply cannot be one of
            // the `min`; the others still can
            group_terms.retain(|g| !g.is_empty());
            session.min_groups = if section { 1 } else { min };
            group_terms.len() >= min
        } else if section {
            // a line holding any word of a surviving section is a hit
            group_terms.retain(|g| !g.is_empty());
            session.min_groups = 1;
            !group_terms.is_empty()
        } else {
            // a group that matched no indexed word: the main query cannot match
            group_terms.iter().all(|g| !g.is_empty())
        };
        if main_ok {
            session.matchers.push(Matcher {
                prepared: PreparedQueryGroups::from_groups(&group_terms),
                original_group_count: session.original_group_count,
                require_ordered: session.require_ordered,
                max_word_distance: session.max_word_distance,
                min_groups: session.min_groups,
                proximity: proximity.clone(),
                cross_proximity: match (&proximity, &request.gaps) {
                    (Some(p), _) => Some(p.clone()),
                    (None, Some(gaps)) if !partial => Some(Proximity::Ordered { gaps: gaps.clone() }),
                    _ => None,
                },
            });
        }
        let mut phrase_plans: Vec<(&[GroupSpec], Vec<Vec<String>>)> = Vec::new();
        // each phrase matcher's slot terms (cross-line pass)
        let mut phrase_terms: Vec<Vec<Vec<String>>> = Vec::new();
        for ((alt_sinks, _), groups) in alternatives.iter().zip(&alternative_groups) {
            let terms: Vec<Vec<String>> = alt_sinks.iter().map(|s| s.take_strings()).collect();
            if terms.iter().all(|g| !g.is_empty()) {
                if relevance {
                    phrase_plans.push((groups, terms.clone()));
                }
                session.matchers.push(Matcher {
                    original_group_count: terms.len(),
                    prepared: PreparedQueryGroups::from_groups(&terms),
                    require_ordered: true,
                    max_word_distance: 0,
                    min_groups: 0,
                    proximity: None,
                    cross_proximity: Some(Proximity::Ordered { gaps: vec![0; terms.len().saturating_sub(1)] }),
                });
                phrase_terms.push(terms);
            }
        }
        // Which hits the locator can still reject (see `count_needs_text`).
        // One group: no distance or order to check.
        let main_needs_text = main_ok
            && !section
            && request.groups.len() > 1
            && match &proximity {
                    // the span query already checked the rule on the positions
                    Some(_) => !self.options.positions,
                    None => {
                        !partial
                            && (request.max_word_distance.is_some()
                                || (request.require_ordered && request.gaps.is_none()))
                    }
                };
        let phrase_needs_text =
            !self.options.positions && request.phrase_alternatives.iter().any(|p| p.len() > 1);
        session.count_needs_text = main_needs_text || phrase_needs_text || !session.negative.is_empty();
        if self.options.positions && !session.matchers.is_empty() {
            session.positions = Some(crate::search::snippets::from_positions::PositionSource::new(
                searcher.clone(),
                self.fields.text,
                self.fields.line_id,
                session.matchers.iter().map(|m| &m.prepared),
                session.negative.iter().map(|n| &n.prepared),
            ));
        }
        if session.matchers.is_empty() {
            return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
        }

        // Cross-line matching (see `cross_line`): after the in-line hits.
        let mut cross_keys: Vec<(u32, DocId)> = Vec::new();
        if let (true, Some(crate::search::runner::streamed_hits::Source::Scorer { cross: slot, .. })) = (cross, scan.as_mut()) {
            // streamed: the cross-line pass runs per chunk of the scan, on
            // the chunk's lines (issue #21)
            let main_rule = if let Some(p) = &proximity {
                CrossRule::Proximity(p.clone())
            } else if let Some(min) = partial_min {
                CrossRule::Cover { min }
            } else if let Some(gaps) = &request.gaps {
                CrossRule::Proximity(Proximity::Ordered { gaps: gaps.clone() })
            } else if request.max_word_distance.is_none() && !request.require_ordered {
                CrossRule::Cover { min: usize::MAX }
            } else {
                CrossRule::Text { ordered: request.require_ordered }
            };
            let mut ways = Vec::new();
            let mut m_index = 0;
            if main_ok {
                ways.push((group_terms.clone(), session.matchers[0].clone(), main_rule));
                m_index = 1;
            }
            for (i, terms) in phrase_terms.iter().enumerate() {
                ways.push((
                    terms.clone(),
                    session.matchers[m_index + i].clone(),
                    CrossRule::Proximity(Proximity::Ordered { gaps: vec![0; terms.len().saturating_sub(1)] }),
                ));
            }
            let ix = cross_line::CrossIndex::of(self)?;
            *slot = Some(crate::search::runner::streamed_hits::CrossRun {
                ix,
                columns: cross_line::CrossColumns::open(&ix, &searcher, drop_sections.is_some())?,
                searcher: searcher.clone(),
                ways,
                books: books.clone(),
                negative: match &negative_union {
                    Some(q) => Some(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?),
                    None => None,
                },
                drop_sections: drop_sections.clone(),
                marked: if request.vocalized { Some(self.marked_field()?) } else { None },
                inline_exact: !session.count_needs_text,
                lo: request.after_position.map_or(0, |a| a + 1),
            });
        } else if cross {
            let t = std::time::Instant::now();
            let main_rule = if let Some(p) = &proximity {
                CrossRule::Proximity(p.clone())
            } else if let Some(min) = partial_min {
                CrossRule::Cover { min }
            } else if let Some(gaps) = &request.gaps {
                CrossRule::Proximity(Proximity::Ordered { gaps: gaps.clone() })
            } else if request.max_word_distance.is_none() && !request.require_ordered {
                CrossRule::Cover { min: usize::MAX }
            } else {
                CrossRule::Text { ordered: request.require_ordered }
            };
            let mut matchers = Vec::new();
            let mut m_index = 0;
            if main_ok {
                matchers.push(CrossMatcher {
                    terms: &group_terms,
                    prepared: &session.matchers[0].prepared,
                    rule: main_rule,
                    matcher: &session.matchers[0],
                });
                m_index = 1;
            }
            for (i, terms) in phrase_terms.iter().enumerate() {
                matchers.push(CrossMatcher {
                    terms,
                    prepared: &session.matchers[m_index + i].prepared,
                    matcher: &session.matchers[m_index + i],
                    rule: CrossRule::Proximity(Proximity::Ordered { gaps: vec![0; terms.len().saturating_sub(1)] }),
                });
            }
            let negative_weight = match &negative_union {
                Some(q) => Some(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?),
                None => None,
            };
            let out = cross_line::find(
                &cross_line::CrossIndex::of(self)?,
                &searcher,
                &CrossInput {
                    matchers,
                    inline: &hits,
                    inline_exact: !session.count_needs_text,
                    books: books.as_deref(),
                    negative: negative_weight.as_deref(),
                    drop_sections: drop_sections.as_deref(),
                    marked: if request.vocalized {
                        Some(self.marked_field()?)
                    } else {
                        None
                    },
                    cancel: cancel.as_ref(),
                    range: None,
                },
                None,
            )?;
            for h in &mut hits {
                if let Some(&next) = out.inline_next.get(&h.position) {
                    h.next_line_id = Some(next);
                }
            }
            session.count_needs_text |= out.needs_text;
            for (hit, key) in out.hits {
                if request.after_position.is_some_and(|a| hit.position <= a) {
                    continue;
                }
                hits.push(hit);
                cross_keys.push(key);
            }
            if timing {
                eprintln!("  [timing] cross-line: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        // Scores without a reorder: the hits are scored in the collection
        // order (aligned with `keys`), then sorted with their scores.
        if bm25_scoring {
            // only the main query's words are scored (not phrase alternatives)
            let terms = main_terms.as_deref().filter(|t| main_ok && t.len() == main_slots.len()).unwrap_or(&[]);
            let all_keys: Vec<(u32, DocId)> = keys.iter().chain(&cross_keys).copied().collect();
            // a cross-line hit (a pair of lines) is scored on its first line; the
            // keys must be asked in ascending order, then go back to hit order
            let mut by_key: Vec<usize> = (0..all_keys.len()).collect();
            by_key.sort_unstable_by_key(|&i| all_keys[i]);
            let sorted: Vec<(u32, DocId)> = by_key.iter().map(|&i| all_keys[i]).collect();
            let got = order::bm25_scores(&searcher, self.fields.text, terms, &sorted, cancel.as_ref())?;
            let aligned = all_keys.len() == hits.len();
            debug_assert!(aligned, "every collected hit keeps its doc");
            let mut scores = vec![0.0; hits.len()];
            for (&i, g) in by_key.iter().zip(got).filter(|_| aligned) {
                if let Some(slot) = scores.get_mut(i) {
                    *slot = g;
                }
            }
            let mut scored: Vec<(PlacedHit, Option<(u32, DocId)>, Score)> = hits
                .into_iter()
                .enumerate()
                .map(|(i, h)| (h, aligned.then(|| all_keys[i]), scores[i]))
                .collect();
            order::sort_hits(&mut scored, |t| &t.0, request.order, &request.book_generations);
            let mut hits = Vec::with_capacity(scored.len());
            let mut docs = Vec::new();
            let mut scores = Vec::with_capacity(scored.len());
            for (h, d, s) in scored {
                hits.push(h);
                docs.extend(d);
                scores.push(s);
            }
            if self.options.positions && docs.len() == hits.len() {
                session.set_hit_docs(&hits, docs);
            }
            if stream {
                let source = self.sorted_source(&mut session, hits, Some(scores));
                return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            let mut result = SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
            result.scores = Some(scores);
            return Ok(result);
        }
        // Relevance keeps the collection order (aligned with `keys`) until
        // the hits are scored, below.
        if !relevance {
            // (relevance turned off for want of positions sorts by catalog order)
            let order = if request.order == ResultsOrder::Relevance { ResultsOrder::Catalog } else { request.order };
            // A catalog-ordered index (sorted by position, one segment) yields
            // the in-line hits already in catalog order: no sort. Cross-line
            // hits are appended after them, so they still need it.
            let presorted =
                order == ResultsOrder::Catalog && cross_keys.is_empty() && self.catalog_ordered(&searcher);
            debug_assert!(!presorted || hits.windows(2).all(|w| w[0].position <= w[1].position));
            if presorted {
                if self.options.positions && keys.len() == hits.len() {
                    session.set_hit_docs(&hits, std::mem::take(&mut keys));
                }
            } else if self.options.positions && keys.len() + cross_keys.len() == hits.len() {
                // the hits' docs follow them (positioned snippet location)
                let mut pairs: Vec<(PlacedHit, (u32, DocId))> =
                    hits.into_iter().zip(keys.iter().chain(&cross_keys).copied()).collect();
                order::sort_hits(&mut pairs, |p| &p.0, order, &request.book_generations);
                let docs;
                (hits, docs) = pairs.into_iter().unzip();
                session.set_hit_docs(&hits, docs);
            } else {
                order::sort_hits(&mut hits, |h| h, order, &request.book_generations);
            }
        }
        if let Some(main_terms) = main_terms {
            CancelToken::check(cancel.as_ref())?;
            let t = std::time::Instant::now();
            let main_slots_len = main_slots.len();
            let plan = order::ScorePlan {
                field: self.fields.text,
                vocalized: request.vocalized,
                marked_terms: keep_marks,
                lexical_fuzzy: request.lexical_fuzzy,
                phrase_from_texts: request.fuzzy_phrase_from_texts && !self.options.positions,
                main: (main_ok && main_terms.len() == main_slots.len()).then(|| order::MainPlan {
                    shape,
                    slots: main_slots,
                    terms: main_terms,
                }),
                main_membership: match &main_membership {
                    Some(q) => Some(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?),
                    None => None,
                },
                phrases_as_count: order::phrases_as_count(shape, main_slots_len),
                phrases: phrase_plans,
                required: required_scored
                    .iter()
                    .map(|(groups, sinks)| (*groups, sinks.iter().map(|s| s.take_strings()).collect()))
                    .collect(),
                boosts: request.relevance_params.resolve(),
            };
            let (mut scores, text_phrase) = order::scores(&searcher, &plan, &keys, cancel.as_ref())?;
            // cross-line hits rank after every in-line hit (score 0)
            scores.extend(cross_keys.iter().map(|_| order::RankScore { cross_line: true, ..Default::default() }));
            let (hits, scores) = if self.options.positions && keys.len() + cross_keys.len() == hits.len() {
                let pairs: Vec<(PlacedHit, (u32, DocId))> =
                    hits.into_iter().zip(keys.iter().chain(&cross_keys).copied()).collect();
                let (pairs, scores) = order::sort_by_score(pairs, scores, |p| &p.0, &request.base_books);
                let (hits, docs): (Vec<PlacedHit>, Vec<(u32, DocId)>) = pairs.into_iter().unzip();
                session.set_hit_docs(&hits, docs);
                (hits, scores)
            } else {
                order::sort_by_score(hits, scores, |h| h, &request.base_books)
            };
            if timing {
                eprintln!("  [timing] relevance {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
            }
            if stream {
                let source = self.sorted_source(&mut session, hits, Some(scores));
                return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            let mut result = SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
            result.scores = Some(scores);
            result.text_phrase = text_phrase;
            return Ok(result);
        }
        if stream || scan.is_some() {
            let source = match scan {
                Some(source) => source,
                None => self.sorted_source(&mut session, hits, None),
            };
            return Ok(self.stream_result(session, source, false)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
        }
        Ok(SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated))
    }

    /// Sorted hits (and their docs, set on the session) as a stream source.
    fn sorted_source(
        &self,
        session: &mut SnippetSession,
        hits: Vec<PlacedHit>,
        scores: Option<Vec<Score>>,
    ) -> crate::search::runner::streamed_hits::Source {
        let docs = session.positions.as_mut().map(|p| std::mem::take(&mut p.hit_docs)).unwrap_or_default();
        debug_assert_eq!(docs.len(), hits.len());
        crate::search::runner::streamed_hits::Source::Hits { hits, docs, scores, at: 0 }
    }

    /// The streamed result (issue #21): the hits are decided from their
    /// positions when the locator could still reject some
    /// (`count_needs_text`), else every hit passes as it comes.
    fn stream_result(
        &self,
        session: SnippetSession,
        source: crate::search::runner::streamed_hits::Source,
        relevance: bool,
    ) -> Result<SearchResult> {
        let filter = match (&session.positions, session.count_needs_text || session.word_windows) {
            (Some(positions), true) => {
                let mut locator = SnippetWindowLocator::new(0);
                locator.set_word_span(true);
                Some(crate::search::runner::streamed_hits::HitFilter {
                    matchers: session.matchers.clone(),
                    negative: session.negative.clone(),
                    source: positions.clone(),
                    marked: if session.negative.iter().any(|n| n.vocalized) { self.fields.marked } else { None },
                    locator,
                    windows: session.word_windows,
                })
            }
            _ => None,
        };
        SearchResult::streamed(session, source, filter, relevance)
    }
}

pub(crate) mod streamed_hits {
//! Hits decided from the index positions during the search, streamed out in
//! batches in the search's order (issue #21).
//!
//! On an index built with positions the postings already say where every
//! matched word of a hit sits, so the snippet locator's own rules (the
//! FtsLib distance / order filters, Otzaria's proximity, partial matching,
//! the phrase alternatives, the text-level negatives and required phrases)
//! run on those positions during the search
//! ([`SnippetWindowLocator::tokenize_occurrences`]): a hit that fails is
//! dropped before the host ever sees it, so the hit list, the totals and the
//! per-book counts are exact with no text read, and any page (hit 100 000)
//! can be fetched at once. The window is the word-tightest one
//! ([`SnippetWindowLocator::set_word_span`]); the session's locate calls use
//! the same rule on the displayed rows' texts, so they find the same window.
//!
//! The work runs on a producer thread that sends the hits in batches as they
//! are decided (the first one small, for a fast first page): a catalog-order
//! scan of the position-sorted index streams straight from the query's
//! scorer; any other order (relevance, generation, an index of several
//! segments) collects and sorts first, then streams the decision. The
//! search's cancel token stops the producer at its next chunk.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::SnippetWindowLocator;
use tantivy::fastfield::AliveBitSet;
use tantivy::query::Scorer;
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED};

use std::collections::HashSet;
use std::sync::Arc;

use crate::search::_cross_line::{CrossIndex, CrossInput, CrossMatcher, CrossRule};
use crate::search::snippets::from_positions::{DocKey, PositionSource};
use crate::search::_same_section::SectionKey;
use crate::search::runner::{decide_tokenized, CancelToken, Matcher, NegativeFilter, PlacedHit, PlacedSegmentCollector, TermMaps, WordWindow};
use crate::{Error, Result};

/// Candidate hits in the first chunk (a first page arrives fast), doubling
/// per chunk up to [`LAST_CHUNK`].
const FIRST_CHUNK: usize = 1024;
const LAST_CHUNK: usize = 65_536;

/// One batch of decided hits: the hits, each one's `(line id, segment,
/// doc)`, and their relevance scores (relevance order only).
pub(crate) struct Batch {
    pub hits: Vec<PlacedHit>,
    pub docs: Vec<(u64, u32, DocId)>,
    pub scores: Option<Vec<Score>>,
    /// Each hit's word-level descriptor (`SearchRequest::word_windows`),
    /// aligned with `hits`; None: not asked.
    pub windows: Option<Vec<WordWindow>>,
}

/// Where the producer takes its candidate hits from.
pub(crate) enum Source {
    /// A catalog-order scan of the one position-sorted segment: the query's
    /// scorer (its walks already done), and the collector's filters (books,
    /// sections, resume bound).
    Scorer {
        child: PlacedSegmentCollector,
        scorer: Box<dyn Scorer>,
        alive: Option<AliveBitSet>,
        max_doc: DocId,
        /// Cross-line matching: each chunk's cross-line pairs, decided with it.
        cross: Option<CrossRun>,
    },
    /// Hits already collected and put in the requested order.
    Hits {
        hits: Vec<PlacedHit>,
        docs: Vec<(u64, u32, DocId)>,
        scores: Option<Vec<Score>>,
        at: usize,
    },
}

/// A scorer limited to doc ranges (inclusive, sorted, disjoint): it seeks
/// over the gaps, so docs outside every range are never visited.
struct Ranged {
    inner: Box<dyn Scorer>,
    ranges: Vec<(DocId, DocId)>,
    at: usize,
    doc: DocId,
}

impl Ranged {
    fn new(inner: Box<dyn Scorer>, ranges: Vec<(DocId, DocId)>) -> Ranged {
        let mut r = Ranged { inner, ranges, at: 0, doc: TERMINATED };
        let d = r.inner.doc();
        r.doc = r.settle(d);
        r
    }

    /// The first doc at or after `doc` (the inner scorer's) inside a range.
    fn settle(&mut self, mut doc: DocId) -> DocId {
        loop {
            if doc == TERMINATED {
                return TERMINATED;
            }
            while self.at < self.ranges.len() && self.ranges[self.at].1 < doc {
                self.at += 1;
            }
            let Some(&(first, _)) = self.ranges.get(self.at) else {
                return TERMINATED;
            };
            if doc >= first {
                return doc;
            }
            doc = self.inner.seek(first);
        }
    }
}

impl tantivy::DocSet for Ranged {
    fn advance(&mut self) -> DocId {
        if self.doc == TERMINATED {
            return TERMINATED;
        }
        let d = self.inner.advance();
        self.doc = self.settle(d);
        self.doc
    }

    fn seek(&mut self, target: DocId) -> DocId {
        if self.doc == TERMINATED || self.doc >= target {
            return self.doc;
        }
        let d = self.inner.seek(target);
        self.doc = self.settle(d);
        self.doc
    }

    fn doc(&self) -> DocId {
        self.doc
    }

    fn size_hint(&self) -> u32 {
        self.inner.size_hint()
    }
}

impl Scorer for Ranged {
    fn score(&mut self) -> tantivy::Score {
        self.inner.score()
    }
}

impl Source {
    pub(crate) fn scan(
        child: PlacedSegmentCollector,
        mut scorer: Box<dyn Scorer>,
        segment: &SegmentReader,
        start: DocId,
        ranges: Option<Vec<(DocId, DocId)>>,
    ) -> Source {
        let max_doc = segment.max_doc();
        if scorer.doc() < start && start < max_doc {
            scorer.seek(start);
        }
        if let Some(ranges) = ranges {
            scorer = Box::new(Ranged::new(scorer, ranges));
        }
        let alive = segment.alive_bitset().cloned();
        Source::Scorer {
            child,
            scorer,
            alive,
            max_doc: if start >= max_doc && start > 0 { 0 } else { max_doc },
            cross: None,
        }
    }

    /// Up to `chunk` candidates (whole), and whether the source is spent.
    fn next(&mut self, chunk: usize, cancel: Option<&CancelToken>) -> Result<(Batch, bool)> {
        match self {
            Source::Scorer { child, scorer, alive, max_doc, cross } => {
                let doc = if *max_doc == 0 {
                    TERMINATED
                } else {
                    crate::search::runner::drain_alive(scorer.as_mut(), alive.as_ref(), cancel, |doc, alive| {
                        if child.collected() >= chunk {
                            return std::ops::ControlFlow::Break(());
                        }
                        if alive {
                            child.collect_doc(doc);
                        }
                        std::ops::ControlFlow::Continue(())
                    })?
                };
                if doc == TERMINATED {
                    *max_doc = 0;
                }
                let (hits, docs) = child.drain();
                // segment 0: a scan runs only on the one position-sorted
                // segment (`LineIndex::catalog_ordered`)
                let docs: Vec<(u64, u32, DocId)> = hits.iter().zip(docs).map(|(h, d)| (h.line_id, 0, d)).collect();
                let done = doc == TERMINATED;
                let batch = Batch { hits, docs, scores: None, windows: None };
                match cross {
                    Some(run) => Ok((run.chunk(batch, done, cancel)?, done)),
                    None => Ok((batch, done)),
                }
            }
            Source::Hits { hits, docs, scores, at } => {
                let end = (*at + chunk).min(hits.len());
                let batch = Batch {
                    hits: hits[*at..end].to_vec(),
                    docs: docs[*at..end].to_vec(),
                    scores: scores.as_ref().map(|s| s[*at..end].to_vec()),
                    windows: None,
                };
                *at = end;
                Ok((batch, end == hits.len()))
            }
        }
    }
}

/// A streamed cross-line search's pass (see `crate::search::_cross_line`): the
/// lines `L` of each chunk, from the one before (`lo`) to the chunk's last
/// in-line hit, are decided with the chunk; `L + 1` may be the next chunk's
/// first line (read from the index, not from the chunk).
pub(crate) struct CrossRun {
    pub ix: CrossIndex,
    pub searcher: tantivy::Searcher,
    /// Each way of matching: its slots' terms, its matcher, its rule.
    pub ways: Vec<(Vec<Vec<String>>, Matcher, CrossRule)>,
    pub books: Option<Arc<crate::search::runner::HitScope>>,
    pub negative: Option<Box<dyn tantivy::query::Weight>>,
    pub drop_sections: Option<Arc<HashSet<SectionKey>>>,
    pub marked: Option<tantivy::schema::Field>,
    pub inline_exact: bool,
    pub columns: crate::search::_cross_line::CrossColumns,
    /// The first line `L` not decided yet.
    pub lo: u64,
}

impl CrossRun {
    /// The chunk's in-line hits with its cross-line hits merged in, in
    /// catalog order (in-line hits that continue get `next_line_id`).
    fn chunk(&mut self, mut batch: Batch, done: bool, cancel: Option<&CancelToken>) -> Result<Batch> {
        let hi = if done {
            self.columns.max_position() + 1
        } else {
            batch.hits.last().map_or(self.lo, |h| h.position + 1)
        };
        if hi <= self.lo {
            return Ok(batch);
        }
        let t = Instant::now();
        let matchers: Vec<CrossMatcher<'_>> = self
            .ways
            .iter()
            .map(|(terms, m, rule)| CrossMatcher { terms, prepared: &m.prepared, rule: rule.clone(), matcher: m })
            .collect();
        let out = crate::search::_cross_line::find(
            &self.ix,
            &self.searcher,
            &CrossInput {
                matchers,
                inline: &batch.hits,
                inline_exact: self.inline_exact,
                books: self.books.as_deref(),
                negative: self.negative.as_deref(),
                drop_sections: self.drop_sections.as_deref(),
                marked: self.marked,
                cancel,
                range: Some((self.lo, hi)),
            },
            Some(&self.columns),
        )?;
        if std::env::var_os("SEFORIM_ENGINE_TIMING").is_some() {
            eprintln!(
                "  [timing] cross-line lines {}..{}: {} pairs, {:.1} ms",
                self.lo,
                hi,
                out.hits.len() + out.inline_next.len(),
                t.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.lo = hi;
        // a scan runs on an index with positions: every pair is decided
        // there, none is left for the texts
        debug_assert!(!out.needs_text);
        for h in &mut batch.hits {
            if let Some(&next) = out.inline_next.get(&h.position) {
                h.next_line_id = Some(next);
            }
        }
        if out.hits.is_empty() {
            return Ok(batch);
        }
        let mut all: Vec<(PlacedHit, (u64, u32, DocId))> = batch.hits.into_iter().zip(batch.docs).collect();
        all.extend(out.hits.into_iter().map(|(h, (s, d))| (h, (h.line_id, s, d))));
        all.sort_by_key(|x| x.0.position);
        let (hits, docs) = all.into_iter().unzip();
        Ok(Batch { hits, docs, scores: None, windows: None })
    }
}

/// The session's matchers and filters, run on each hit's positions.
pub(crate) struct HitFilter {
    pub matchers: Vec<Matcher>,
    pub negative: Vec<NegativeFilter>,
    pub source: PositionSource,
    /// The `marked` line flag, when a vocalized negative must know whether
    /// a line carries a mark (Otzaria's `contains_attached_marks`).
    pub marked: Option<tantivy::schema::Field>,
    pub locator: SnippetWindowLocator,
    /// Keep each passing hit's word-level descriptor (`SearchRequest::word_windows`).
    pub windows: bool,
}

impl HitFilter {
    /// Whether each of `docs` passes, from its positions alone, with its
    /// word-level descriptor ([`WordWindow::NONE`] for a cross-line pair).
    fn passes(&mut self, docs: &[(u64, u32, DocId)], crossing: &[bool]) -> Result<Vec<Option<WordWindow>>> {
        let keys: Vec<Option<DocKey>> = docs.iter().map(|&(_, s, d)| Some((s, d))).collect();
        let occurrences = self.source.occurrences(&keys)?;
        let marked = match self.marked {
            Some(field) => Some(self.source.marked_docs(field, &keys)?),
            None => None,
        };
        let maps = TermMaps { matchers: &self.source.matcher_maps, negatives: &self.source.negative_maps };
        let mut out = Vec::with_capacity(docs.len());
        for (i, o) in occurrences.iter().enumerate() {
            if crossing[i] {
                // a cross-line pair the cross-line pass already decided on
                // the joined positions (`next_line_id`): it passes across
                out.push(Some(WordWindow::NONE));
                continue;
            }
            self.locator.tokenize_occurrences(o);
            let line_marked = marked.as_ref().is_none_or(|m| m[i]);
            out.push(decide_tokenized(&self.matchers, &self.negative, &mut self.locator, line_marked, maps));
        }
        Ok(out)
    }
}

/// Runs the producer: chunks of candidates, each decided (when `filter` is
/// given; otherwise every hit passes) and sent as one batch. Ends when the
/// source is spent, the receiver is gone, or the token is cancelled (an
/// error batch).
pub(crate) fn produce(
    mut source: Source,
    mut filter: Option<HitFilter>,
    cancel: Option<CancelToken>,
    tx: Sender<Result<Batch>>,
) {
    let timing = std::env::var_os("SEFORIM_ENGINE_TIMING").is_some();
    let t = Instant::now();
    let mut chunk = FIRST_CHUNK;
    let (mut candidates, mut kept) = (0usize, 0usize);
    loop {
        let step = (|| -> Result<(Batch, bool)> {
            CancelToken::check(cancel.as_ref())?;
            let (mut batch, done) = source.next(chunk, cancel.as_ref())?;
            candidates += batch.hits.len();
            if let Some(f) = filter.as_mut().filter(|_| !batch.hits.is_empty()) {
                let crossing: Vec<bool> = batch.hits.iter().map(|h| h.next_line_id.is_some()).collect();
                let decided = f.passes(&batch.docs, &crossing)?;
                let pass: Vec<bool> = decided.iter().map(Option::is_some).collect();
                let mut keep = pass.iter();
                batch.hits.retain(|_| *keep.next().unwrap());
                let mut keep = pass.iter();
                batch.docs.retain(|_| *keep.next().unwrap());
                if let Some(s) = batch.scores.as_mut() {
                    let mut keep = pass.iter();
                    s.retain(|_| *keep.next().unwrap());
                }
                if f.windows {
                    batch.windows = Some(decided.into_iter().flatten().collect());
                }
            }
            kept += batch.hits.len();
            Ok((batch, done))
        })();
        match step {
            Ok((batch, done)) => {
                if tx.send(Ok(batch)).is_err() || done {
                    break;
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e));
                break;
            }
        }
        chunk = (chunk * 2).min(LAST_CHUNK);
    }
    if timing {
        eprintln!(
            "  [timing] stream: {candidates} candidates, {kept} hits, {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
}

/// The receiving end, held by the search result.
pub(crate) struct HitStream {
    pub rx: Receiver<Result<Batch>>,
}

impl HitStream {
    /// The next batch: Ok(Some) a batch, Ok(None) the stream is complete,
    /// Err(None) the wait timed out.
    pub(crate) fn recv(&self, deadline: Option<Instant>) -> std::result::Result<Option<Batch>, Option<Error>> {
        let got = match deadline {
            None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(d) => self.rx.recv_timeout(d.saturating_duration_since(Instant::now()).max(Duration::ZERO)),
        };
        match got {
            Ok(Ok(batch)) => Ok(Some(batch)),
            Ok(Err(e)) => Err(Some(e)),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(RecvTimeoutError::Timeout) => Err(None),
        }
    }
}
}

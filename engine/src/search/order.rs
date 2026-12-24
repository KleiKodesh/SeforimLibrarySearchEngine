//! Result order: catalog (the default), Otzaria's relevance, or Otzaria's
//! generation order (its `ResultsOrder`, otzaria_search_engine v5.0.0).
//!
//! The default stays the catalog order and costs nothing: the hits are
//! sorted by position as always, no score is computed and no doc id kept.
//!
//! **Generation** is Otzaria's `OrderKind::Generation` (`book_order.rs`):
//! the books by the generation order the host gives per book (from
//! seforim.db, as Otzaria's app pushes its `generationOrder`), then by
//! catalog order, then by line. A book the host gave no generation comes
//! after every book it did.
//!
//! **Relevance** is Otzaria's `order_by_score()` over the query Otzaria
//! builds for the same search, ported per query shape (its
//! `api/search_engine.rs`, `gap_phrase.rs`, `quote_expansion.rs`,
//! `hebrew_query.rs::match_tier`). The hits sort by the score's constant
//! boosts (the tier: Otzaria's tier boosts, fuzzy floors, word counts),
//! then base books first (the host's per-book `isBaseBook`, issue #6: a base
//! book leads within its tier, never across tiers), then the rest of the
//! score (BM25 / span bonus), then the catalog order (Otzaria's `TopDocs`
//! breaks ties by ascending doc address). The score is computed
//! after the search, only for the hits, from the terms the walks matched:
//!
//! - one slot: Otzaria's relevance tiers (`ranked_term_query`): each matched
//!   term is put in a tier by [`match_tier`] against the typed word and its
//!   alternatives (0 the typed form, 1 that form inside a longer word, 2 a
//!   ktiv male/haser variant, 3 the rest), and a line scores the sum of
//!   1000 / 100 / 10 / 1 over the tiers it holds (`ADVANCED_TIER_BOOSTS`).
//! - a fuzzy slot (`word~N`, Otzaria's fuzzy mode, its plain builder
//!   `build_fuzzy_query_from_terms`): 1000 + BM25 for the exact word (its
//!   spellings: the word and every term that is the word with quotes
//!   inserted, one BM25 term over their summed frequencies), the same for
//!   the word without its quotes when it has some, + 1 for the fuzzy match.
//!   Several fuzzy words with no proximity: + 2000 when the typed words
//!   stand within one word of each other (`exact_phrase_boost`, slop 1).
//! - several slots with an ordered proximity (or per-pair `gaps`): BM25 of
//!   the phrase, tantivy's own `PhraseScorer` with the slop the sum of the
//!   gaps, as Otzaria's `RegexPhraseQuery` (+ `GapVerifiedPhraseQuery`).
//! - several slots in any order: the word count + 1 / (1 + the tightest
//!   span), every word at its own position (`TermListPhraseQuery`'s
//!   `rank_span`).
//! - several slots with no proximity (words anywhere in the line) and
//!   partial matching: 1 per slot the line holds (Otzaria's per-word
//!   `TermSetQuery`s, `scoped_words_query`); a fuzzy slot scores as above.
//! - lexical fuzzy mode with a quoted phrase among other words: the
//!   unquoted fuzzy words as above (a word typed inside a phrase scores
//!   no clause of its own), each phrase 1 per word + the typed words'
//!   phrase BM25 (slop 1), and the 2000 boost over all typed words.
//! - each phrase alternative (Otzaria's acronym expansion, ORed): its
//!   phrase BM25 (slop 0) when it has several words, 1 for one word, added
//!   to the main query's score when the line matches both.
//!
//! Index data: the tiers and the counts need only the postings (both index
//! flavours); fuzzy BM25 uses the term frequencies and field norms (an index
//! without positions has no frequencies: tantivy reads every one as 1, as
//! for Otzaria's own frequency-less terms); phrases and spans need positions.
//! On an index without positions those shapes do not fail: the search comes
//! back in catalog order with the notice [`NOTICE_RELEVANCE_NEEDS_POSITIONS`]
//! (`SearchResult::notices`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{Bm25StatisticsProvider, Bm25Weight, PhraseScorer, SimpleUnion, Weight};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, InvertedIndexReader, Score, Searcher, SegmentReader, Term};

use crate::search::_doc_union::DocUnion;
use crate::search::options::GroupSpec;
use crate::search::searcher::{CancelToken, PlacedHit};
use crate::{Error, Result};

/// The order of the hits (Otzaria's `ResultsOrder`). JSON `"catalog"`
/// (default; `"catalogue"` accepted) / `"relevance"` / `"generation"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultsOrder {
    /// The catalog order (the index's `position`), as FtsLib.
    #[default]
    #[serde(alias = "catalogue")]
    Catalog,
    /// Otzaria's relevance: best score first, ties in catalog order.
    Relevance,
    /// Otzaria's generation order: by the books' generation order (given by
    /// the host per book), then catalog order.
    Generation,
}

/// Otzaria's `ADVANCED_TIER_BOOSTS`: typed form, affixed, spelling variant, rest.
pub const TIER_BOOSTS: [Score; 4] = [1000.0, 100.0, 10.0, 1.0];
/// Otzaria's `FUZZY_BOOST_EXACT`: the constant floor of an exact fuzzy-mode hit.
pub const FUZZY_BOOST_EXACT: Score = 1000.0;
/// Otzaria's `FUZZY_BOOST_EXACT_REL`: the BM25 add-on of the exact word.
pub const FUZZY_BOOST_EXACT_REL: Score = 1.0;
/// Otzaria's `FUZZY_BOOST_LEXICAL`: a dictionary form (its lexical fuzzy query).
pub const FUZZY_BOOST_LEXICAL: Score = 30.0;
/// Otzaria's `FUZZY_BOOST_FUZZY`: an edit-distance match.
pub const FUZZY_BOOST_FUZZY: Score = 1.0;
/// Otzaria's `FUZZY_BOOST_PHRASE`: the typed words adjacent.
pub const FUZZY_BOOST_PHRASE: Score = 2000.0;
/// Otzaria's `LEXICAL_FUZZY_PHRASE_SLOP`.
pub const FUZZY_PHRASE_SLOP: u32 = 1;

/// The relevance order's scoring parameters, given by the host per search
/// (`SearchOptions::relevance_params`). Every field is optional: an unset
/// field keeps its default, Otzaria's value (the constants above), so a
/// request that sets nothing ranks exactly as before. The per-group rank is
/// the host's too: the base books (`base_books`, first within a tier) and
/// the generation order (`book_generations`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RelevanceParams {
    /// One slot's tier boosts by [`match_tier`]: the typed form, that form
    /// inside a longer word, a ktiv male/haser variant, the rest
    /// (default 1000 / 100 / 10 / 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_boosts: Option<[Score; 4]>,
    /// A fuzzy slot's constant floor for its exact word (default 1000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzy_exact: Option<Score>,
    /// The factor of the exact word's BM25 add-on (default 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzy_exact_bm25: Option<Score>,
    /// A dictionary (lexical) form of a fuzzy word (default 30).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzy_lexical: Option<Score>,
    /// An edit-distance match of a fuzzy word (default 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzy_edit: Option<Score>,
    /// Several fuzzy words: the typed words adjacent (default 2000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzy_phrase: Option<Score>,
    /// Several plain (non-fuzzy) words: a line holding the typed words
    /// adjacent, in the typed order, as typed, gets this bonus (as
    /// `fuzzy_phrase` does in fuzzy mode; NE-014); in an adjacent phrase only
    /// when a word is expanded (prefixes, ktiv...: a hit may hold another
    /// form). Unset (default): no bonus,
    /// the ranking as before. Needs an index with positions (without: no bonus).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typed_phrase: Option<Score>,
}

/// [`RelevanceParams`] with every default filled in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Boosts {
    pub tiers: [Score; 4],
    pub fuzzy_exact: Score,
    pub fuzzy_exact_bm25: Score,
    pub fuzzy_lexical: Score,
    pub fuzzy_edit: Score,
    pub fuzzy_phrase: Score,
    pub typed_phrase: Option<Score>,
    /// `SearchRequest::bm25_relevance`: Otzaria 7.6.2's own ranking
    /// (an unexpanded exact word by its BM25, no match tiers; an expanded one
    /// in the tiers; the base-books-first rule is the caller's).
    pub otzaria: bool,
}

impl RelevanceParams {
    /// The values in effect: each unset field takes its default.
    pub fn resolve(&self) -> Boosts {
        Boosts {
            tiers: self.tier_boosts.unwrap_or(TIER_BOOSTS),
            fuzzy_exact: self.fuzzy_exact.unwrap_or(FUZZY_BOOST_EXACT),
            fuzzy_exact_bm25: self.fuzzy_exact_bm25.unwrap_or(FUZZY_BOOST_EXACT_REL),
            fuzzy_lexical: self.fuzzy_lexical.unwrap_or(FUZZY_BOOST_LEXICAL),
            fuzzy_edit: self.fuzzy_edit.unwrap_or(FUZZY_BOOST_FUZZY),
            fuzzy_phrase: self.fuzzy_phrase.unwrap_or(FUZZY_BOOST_PHRASE),
            typed_phrase: self.typed_phrase,
            otzaria: false,
        }
    }
}

/// Sorts `hits` (any order) by catalog position, or by `generations`
/// (`(book_id, generation_order)`; a later pair for the same book wins)
/// then catalog position. Stable: ties (an in-line hit and a cross-line pair
/// on one line) keep the collection order, as the order keys' last part (the
/// hit's index) does, so a sorted list and a streamed lazy order agree.
pub(crate) fn sort_hits<T>(
    hits: &mut [T],
    hit: impl Fn(&T) -> &PlacedHit,
    order: ResultsOrder,
    generations: &[(u64, u32)],
) {
    match order {
        ResultsOrder::Generation => {
            let rank: HashMap<u64, u32> = generations.iter().copied().collect();
            hits.sort_by_key(|h| {
                let h = hit(h);
                (rank.get(&h.book_id).map_or(u64::MAX, |&g| u64::from(g)), h.position)
            });
        }
        _ => hits.sort_by_key(|h| hit(h).position),
    }
}

/// One hit's place in a requested order as plain integers, compared in
/// tuple order (see [`rank_keys`], [`generation_keys`]); the last is the
/// hit's index, so no two keys tie (an in-line hit and a cross-line pair
/// share their line's position) and every way of sorting them agrees.
pub(crate) type OrderKey = (u64, u64, u64, u32);

/// An f32 as a u32 in [`f32::total_cmp`] order.
fn float_key(f: Score) -> u32 {
    let b = f.to_bits();
    if b >> 31 == 1 {
        !b
    } else {
        b | 0x8000_0000
    }
}

/// [`sort_by_score`]'s order as keys, one per hit (aligned with `hits`):
/// in-line before cross-line, higher tier, base book, higher rest, then
/// catalog position, then the hit's index.
pub(crate) fn rank_keys<T: Sync>(
    hits: &[T],
    hit: impl Fn(&T) -> &PlacedHit + Sync,
    scores: &[RankScore],
    base_books: &[u64],
) -> Vec<OrderKey> {
    let base: rustc_hash::FxHashSet<u64> = base_books.iter().copied().collect();
    let key = |i: usize, h: &T, s: &RankScore| {
        let h = hit(h);
        let not_base = base.is_empty() || !base.contains(&h.book_id);
        let hi = (u64::from(s.cross_line) << 63) | (u64::from(!float_key(s.tier)) << 31) | (u64::from(not_base) << 30);
        (hi, u64::from(!float_key(s.rest)), h.position, i as u32)
    };
    if parallel_order(hits.len()) {
        use rayon::prelude::*;
        crate::search::searcher::pool::search_pool()
            .install(|| hits.par_iter().zip(scores).enumerate().with_min_len(4096).map(|(i, (h, s))| key(i, h, s)).collect())
    } else {
        hits.iter().zip(scores).enumerate().map(|(i, (h, s))| key(i, h, s)).collect()
    }
}

/// The combined search's full-text order as keys (aligned with `hits`): BM25 score, best first,
/// then the requested order ([`sort_hits`]: generation, else position), then the hit's index.
pub(crate) fn score_keys(hits: &[PlacedHit], scores: &[Score], order: ResultsOrder, generations: &[(u64, u32)]) -> Vec<OrderKey> {
    let rank: HashMap<u64, u32> = generations.iter().copied().collect();
    hits.iter()
        .zip(scores)
        .enumerate()
        .map(|(i, (h, &s))| {
            let g = match order {
                ResultsOrder::Generation => rank.get(&h.book_id).map_or(u64::MAX, |&g| u64::from(g)),
                _ => 0,
            };
            (u64::from(!float_key(s)), g, h.position, i as u32)
        })
        .collect()
}

/// Whether an order over `n` hits builds its keys and first places on the
/// search pool (below this one thread is faster).
fn parallel_order(n: usize) -> bool {
    n >= PARALLEL_SCORE_MIN && crate::search::searcher::pool::search_pool().current_num_threads() > 1
}

/// [`sort_hits`]'s generation order as keys, one per hit (aligned with
/// `hits`): the book's generation (books without one last), then position,
/// then the hit's index.
pub(crate) fn generation_keys<T>(hits: &[T], hit: impl Fn(&T) -> &PlacedHit, generations: &[(u64, u32)]) -> Vec<OrderKey> {
    let rank: HashMap<u64, u32> = generations.iter().copied().collect();
    // consecutive hits mostly share a book: one map lookup per run of a book
    let mut last: Option<(u64, u64)> = None;
    hits.iter()
        .enumerate()
        .map(|(i, h)| {
            let h = hit(h);
            let g = match last {
                Some((book, g)) if book == h.book_id => g,
                _ => {
                    let g = rank.get(&h.book_id).map_or(u64::MAX, |&g| u64::from(g));
                    last = Some((h.book_id, g));
                    g
                }
            };
            (g, h.position, 0, i as u32)
        })
        .collect()
}

/// A requested order kept as a permutation of the hits, sorted only as far
/// as it is read: the first `first` places at once (a selection, then a sort
/// of those few), the rest the first time a reader goes past them. The first
/// page of a relevance or generation order search so waits for no full sort.
pub(crate) struct LazyOrder {
    /// The first places, sorted; every place once `whole`.
    perm: Vec<u32>,
    keys: Vec<OrderKey>,
    whole: bool,
    /// The number of hits.
    len: usize,
    /// First places found by a bounded scan ([`bounded_first_places`]):
    /// every hit's key and score, computed the first time a reader goes
    /// past them (`keys` empty until then).
    pending: Option<PendingScores>,
    /// Every hit's score once `pending` ran; before, `first_totals` holds
    /// the first places' (aligned with `perm`).
    totals: Option<Vec<Score>>,
    first_totals: Vec<Score>,
}

impl LazyOrder {
    /// `keys` aligned with the hits (each key unique: they end with the
    /// hit's index); the first `first` places sorted. Many hits: each
    /// range of the search pool keeps its own `first` best, then the best of
    /// those.
    pub(crate) fn new(keys: Vec<OrderKey>, first: usize) -> LazyOrder {
        let n = keys.len();
        let first = first.min(n);
        if first == 0 || first == n {
            let mut order = LazyOrder::of(Vec::new(), keys);
            order.sort_whole();
            return order;
        }
        let best = |range: std::ops::Range<usize>| -> Vec<u32> {
            let mut part: Vec<u32> = (range.start as u32..range.end as u32).collect();
            if part.len() > first {
                part.select_nth_unstable_by_key(first - 1, |&i| keys[i as usize]);
                part.truncate(first);
            }
            part
        };
        let mut perm = if parallel_order(n) {
            use rayon::prelude::*;
            let pool = crate::search::searcher::pool::search_pool();
            let step = n.div_ceil(pool.current_num_threads() * 2).max(first);
            let ranges: Vec<std::ops::Range<usize>> = (0..n).step_by(step).map(|lo| lo..(lo + step).min(n)).collect();
            let parts: Vec<Vec<u32>> = pool.install(|| ranges.into_par_iter().map(best).collect());
            let mut all: Vec<u32> = parts.concat();
            if all.len() > first {
                all.select_nth_unstable_by_key(first - 1, |&i| keys[i as usize]);
                all.truncate(first);
            }
            all
        } else {
            best(0..n)
        };
        perm.sort_unstable_by_key(|&i| keys[i as usize]);
        LazyOrder::of(perm, keys)
    }

    /// The first places, sorted (every place when the order was given no more than that many).
    pub(crate) fn into_first_places(self) -> Vec<u32> {
        self.perm
    }

    fn of(perm: Vec<u32>, keys: Vec<OrderKey>) -> LazyOrder {
        let len = keys.len();
        LazyOrder { perm, keys, whole: false, len, pending: None, totals: None, first_totals: Vec::new() }
    }

    /// A relevance order whose first places (`perm`, sorted, with their
    /// scores) a bounded scan found: every other hit is scored when a
    /// reader goes past them.
    pub(crate) fn pending(perm: Vec<u32>, first_totals: Vec<Score>, len: usize, pending: PendingScores) -> LazyOrder {
        LazyOrder { perm, keys: Vec::new(), whole: false, len, pending: Some(pending), totals: None, first_totals }
    }

    /// Every place in order (the first places come out the same: the keys
    /// are unique).
    fn sort_whole(&mut self) {
        let keys = &self.keys;
        let mut perm: Vec<u32> = (0..keys.len() as u32).collect();
        if parallel_order(perm.len()) {
            use rayon::prelude::*;
            crate::search::searcher::pool::search_pool().install(|| perm.par_sort_unstable_by_key(|&i| keys[i as usize]));
        } else {
            perm.sort_unstable_by_key(|&i| keys[i as usize]);
        }
        self.perm = perm;
        self.whole = true;
    }

    /// The hit indexes of places `from..to`, sorting every place first when
    /// `to` reaches past the first places.
    pub(crate) fn places(&mut self, from: usize, to: usize, hits: &[PlacedHit]) -> Result<&[u32]> {
        if to > self.perm.len() && !self.whole {
            if let Some(pending) = self.pending.take() {
                let (keys, totals) = pending.run(hits)?;
                self.keys = keys;
                self.totals = Some(totals);
                self.first_totals = Vec::new();
            }
            self.sort_whole();
        }
        Ok(&self.perm[from..to])
    }

    /// The scores of places `from..to` (read by [`places`](Self::places)
    /// first) when this order holds them (a pending relevance order).
    pub(crate) fn scores(&self, from: usize, to: usize) -> Option<Vec<Score>> {
        match &self.totals {
            Some(all) => Some(self.perm[from..to].iter().map(|&i| all[i as usize]).collect()),
            None if !self.first_totals.is_empty() || self.pending.is_some() => Some(self.first_totals[from..to].to_vec()),
            None => None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

/// Which of Otzaria's scores a main query takes (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// One slot: tiers (fuzzy: the fuzzy tiers).
    Single,
    /// Several slots, words anywhere in the line, or partial matching.
    Count { partial: bool },
    /// Several slots in order: phrase BM25 with this slop.
    Phrase { slop: u32 },
    /// Several slots in any order: count + span bonus.
    AnyOrder,
}

impl Shape {
    /// The shape of a main query of `slots` searchable slots.
    /// `gaps` with `ordered` false (per-pair spacing in either order) has no
    /// Otzaria counterpart; it scores as the any-order shape, Otzaria's only
    /// order-free proximity.
    pub(crate) fn of(
        slots: usize,
        partial: bool,
        proximity: Option<&crate::Proximity>,
        gaps: Option<&[u32]>,
        ordered: bool,
    ) -> Shape {
        if partial {
            return Shape::Count { partial: true };
        }
        if slots <= 1 {
            return Shape::Single;
        }
        let sum = |g: &[u32]| g.iter().fold(0u32, |a, &x| a.saturating_add(x));
        match (proximity, gaps) {
            (Some(crate::Proximity::Ordered { gaps }), _) => Shape::Phrase { slop: sum(gaps) },
            (Some(crate::Proximity::AnyOrder { .. }), _) => Shape::AnyOrder,
            (None, Some(_)) if !ordered => Shape::AnyOrder,
            (None, Some(g)) => Shape::Phrase { slop: sum(g) },
            (None, None) => Shape::Count { partial: false },
        }
    }
}

/// The main query's part of the score.
pub(crate) struct MainPlan<'a> {
    pub shape: Shape,
    /// The searchable slots, in query order.
    pub slots: Vec<&'a GroupSpec>,
    /// The terms each slot's walk matched (aligned with `slots`).
    pub terms: Vec<Vec<String>>,
}

/// Everything a relevance score is made of.
pub(crate) struct ScorePlan<'a> {
    pub field: Field,
    /// Otzaria's vocalized mode (match_nikud / match_teamim): its vocalized
    /// field, which it never ranks in tiers.
    pub vocalized: bool,
    /// The index keeps marks in its terms: a word's spellings include its
    /// vocalized forms, tiers compare mark-free forms.
    pub marked_terms: bool,
    /// Otzaria's lexical fuzzy query (`SearchRequest::lexical_fuzzy`).
    pub lexical_fuzzy: bool,
    /// Fuzzy mode's adjacency boost is left out and its words returned (an
    /// index without positions; `SearchRequest::fuzzy_phrase_from_texts`).
    pub phrase_from_texts: bool,
    /// None: the main query cannot match.
    pub main: Option<MainPlan<'a>>,
    /// The main query's doc set, when phrase alternatives make a hit's main
    /// match uncertain (scoring disabled).
    pub main_membership: Option<Box<dyn Weight>>,
    /// Per phrase alternative: its slots and the terms each matched.
    pub phrases: Vec<(&'a [GroupSpec], Vec<Vec<String>>)>,
    /// The main query is several words anywhere in the line (Otzaria's
    /// paragraph scope): Otzaria builds each alternative in that scope too,
    /// so it scores 1 per word (all required), not a phrase BM25.
    pub phrases_as_count: bool,
    /// Lexical fuzzy mode's quoted phrases inside a longer query
    /// (`SearchRequest::required_phrases`): their slots and the terms each
    /// matched. Otzaria's `build_lexical_fuzzy_query` scores them in place
    /// of the quoted words' own clauses: its verified phrase (one per
    /// word) and the typed words' phrase BM25 (slop 1).
    pub required: Vec<(&'a [GroupSpec], Vec<Vec<String>>)>,
    /// The boosts in effect (the host's [`RelevanceParams`]).
    pub boosts: Boosts,
}

impl ScorePlan<'_> {
    /// This plan owning what it holds, for scores computed later ([`PendingScores`]): a
    /// [`score_bound`] plan (no phrase, no membership, no required phrase, so no borrowed group).
    pub(crate) fn owned(&self) -> ScorePlan<'static> {
        ScorePlan {
            field: self.field,
            vocalized: self.vocalized,
            marked_terms: self.marked_terms,
            lexical_fuzzy: self.lexical_fuzzy,
            phrase_from_texts: false,
            main: self.main.as_ref().map(|m| MainPlan { shape: m.shape, slots: Vec::new(), terms: m.terms.clone() }),
            main_membership: None,
            phrases_as_count: self.phrases_as_count,
            phrases: Vec::new(),
            required: Vec::new(),
            boosts: self.boosts,
        }
    }
}

/// True when the phrase alternatives score as a word count (see
/// [`ScorePlan::phrases_as_count`]): several main slots, words anywhere.
pub(crate) fn phrases_as_count(shape: Shape, slots: usize) -> bool {
    shape == Shape::Count { partial: false } && slots > 1
}

/// A fuzzy-mode slot: its fuzzy word, and the dictionary forms the host
/// gave it ([`GroupSpec::Lexical`] members).
struct FuzzySlot<'a> {
    word: &'a str,
    distance: u8,
    ignore_quotes: bool,
    exact_quotes: bool,
    forms: Vec<&'a str>,
}

/// `g` as a fuzzy-mode slot: a fuzzy word (its own cap aside), alone or
/// with dictionary forms only. None for any other slot.
fn fuzzy_slot_of(g: &GroupSpec) -> Option<FuzzySlot<'_>> {
    fn fuzzy(g: &GroupSpec) -> Option<(&str, u8, bool, bool)> {
        match g {
            GroupSpec::Fuzzy { word, distance, ignore_quotes, exact_quotes } => {
                Some((word, *distance, *ignore_quotes, *exact_quotes))
            }
            GroupSpec::Capped { group, .. } => fuzzy(group),
            _ => None,
        }
    }
    fn form(g: &GroupSpec) -> Option<&str> {
        match g {
            GroupSpec::Word { word, .. } => Some(word),
            GroupSpec::Unmarked { group } | GroupSpec::Capped { group, .. } => form(group),
            _ => None,
        }
    }
    if let Some((word, distance, ignore_quotes, exact_quotes)) = fuzzy(g) {
        return Some(FuzzySlot { word, distance, ignore_quotes, exact_quotes, forms: Vec::new() });
    }
    if let GroupSpec::Capped { group, .. } = g {
        return fuzzy_slot_of(group);
    }
    let GroupSpec::Any { alternatives } = g else { return None };
    let mut found = None;
    let mut forms = Vec::new();
    // a vocalized fuzzy word: its exact form's walk (typed marks required)
    // sits beside the fuzzy typo variants; the fuzzy word scores it (d = 0)
    let vocalized_exact = |w: &str| {
        alternatives.iter().any(|b| matches!(b, GroupSpec::Fuzzy { word, .. } if word == w))
    };
    // a distance-0 word's quote-free form (see search/options.rs `group`)
    let quote_free_twin = |w: &str| {
        alternatives.iter().any(|b| {
            matches!(b, GroupSpec::Fuzzy { word, distance: 0, .. } if crate::search::options::quote_free_word(word).as_deref() == Some(w))
        })
    };
    for a in alternatives {
        match a {
            GroupSpec::Lexical { group } => forms.push(form(group)?),
            GroupSpec::Word { word, .. } if vocalized_exact(word) || quote_free_twin(word) => {}
            _ if found.is_none() => found = Some(fuzzy(a)?),
            _ => return None,
        }
    }
    let (word, distance, ignore_quotes, exact_quotes) = found?;
    Some(FuzzySlot { word, distance, ignore_quotes, exact_quotes, forms })
}

/// True when every slot is a fuzzy word (Otzaria's fuzzy mode).
fn all_fuzzy(slots: &[&GroupSpec]) -> bool {
    slots.iter().all(|g| fuzzy_slot_of(g).is_some())
}

/// The notice a search carries when relevance order was asked for a shape
/// whose score needs positions the index lacks: the hits come back in catalog
/// order instead (see [`lacks_positions`]).
pub const NOTICE_RELEVANCE_NEEDS_POSITIONS: &str = "relevance_needs_positions";

/// True when a part of the relevance score needs positions the index lacks:
/// a phrase or span (main query or phrase alternative), or fuzzy mode's
/// adjacency boost. Checked before the search runs; the search then keeps
/// the catalog order and reports [`NOTICE_RELEVANCE_NEEDS_POSITIONS`]
/// rather than failing.
pub(crate) fn lacks_positions(
    positions: bool,
    ranked: bool,
    main: Option<(Shape, &[&GroupSpec])>,
    phrases: &[&[GroupSpec]],
    fuzzy_phrase_from_texts: bool,
) -> bool {
    if positions {
        return false;
    }
    let phrases_as_count = main.is_some_and(|(shape, slots)| phrases_as_count(shape, slots.len()));
    let main = main.is_some_and(|(shape, slots)| match shape {
        Shape::Phrase { .. } | Shape::AnyOrder => true,
        Shape::Count { partial: false } => ranked && slots.len() > 1 && all_fuzzy(slots) && !fuzzy_phrase_from_texts,
        _ => false,
    });
    let phrase = !phrases_as_count && phrases.iter().any(|groups| groups.len() > 1);
    main || phrase
}

/// The typed words of a slot (its roots for the tiers).
fn roots(g: &GroupSpec, out: &mut Vec<String>) {
    match g {
        GroupSpec::Word { word, .. }
        | GroupSpec::Grammar { word, .. }
        | GroupSpec::Fuzzy { word, .. }
        | GroupSpec::Unindexed { word } => out.push(word.clone()),
        // a user regex's pattern is no typed form: its terms all fall in the last tier
        GroupSpec::Wildcard { pattern, .. } | GroupSpec::Regex { pattern, .. } => out.push(pattern.clone()),
        GroupSpec::Substring { fragment } => out.push(fragment.clone()),
        GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| roots(a, out)),
        GroupSpec::Unmarked { group } | GroupSpec::Capped { group, .. } => roots(group, out),
        // a dictionary form is no typed word
        GroupSpec::Lexical { .. } => {}
    }
}

/// True when a slot searches more than its typed word's own spellings: a
/// walk option that adds forms (prefixes, suffixes, ktiv male / haser, part of
/// word, typos), an alternative (the host's, a ktiv variant, an unmarked or
/// dictionary form), or any kind other than a plain word (wildcard, grammar,
/// fuzzy, regex, substring). Otzaria 7.6.2 scores such a word in its advanced
/// tiers and only an exact word by BM25 alone. The divine name's other
/// spellings (`divine_name_spellings`) are the word's own spellings, as
/// Otzaria's exact word's are, not an alternative.
fn slot_expands(g: &GroupSpec) -> bool {
    fn word_expands(o: &crate::search::options::WalkOptionsSpec) -> bool {
        o.grammar_prefixes
            || o.grammar_suffixes
            || o.aramaic_prefixes
            || o.aramaic_suffixes
            || o.ktiv_male_haser
            || o.part_of_word
            || o.advanced_prefixes
            || o.advanced_suffixes
            || o.spelling_errors
    }
    match g {
        GroupSpec::Word { options, .. } => word_expands(options),
        GroupSpec::Capped { group, .. } => slot_expands(group),
        GroupSpec::Any { alternatives } => {
            let Some((GroupSpec::Word { word, options }, rest)) = alternatives.split_first() else {
                return true;
            };
            let names = crate::search::term_expansion::divine_name_placeholders::divine_name_alternatives(word);
            word_expands(options)
                || rest.iter().any(|a| !matches!(a, GroupSpec::Word { word: w, options: o } if names.contains(w) && !word_expands(o)))
        }
        _ => true,
    }
}

/// The first typed word of a slot: its term for the phrase's IDF.
fn first_root(g: &GroupSpec) -> String {
    let mut r = Vec::new();
    roots(g, &mut r);
    r.into_iter().next().unwrap_or_default()
}

/// Otzaria's final letters in their base form (`base_form_of_final`).
fn base_form_of_final(c: char) -> Option<char> {
    match c {
        '\u{05DA}' => Some('\u{05DB}'),
        '\u{05DD}' => Some('\u{05DE}'),
        '\u{05DF}' => Some('\u{05E0}'),
        '\u{05E3}' => Some('\u{05E4}'),
        '\u{05E5}' => Some('\u{05E6}'),
        _ => None,
    }
}

/// Otzaria's `match_tier` (`hebrew_query.rs`), verbatim: how closely a
/// matched term reproduces what was typed. 0 the typed form (or an
/// alternative) itself, 1 that form inside a longer word (prefixes /
/// suffixes, a final letter in its base form, final he to tav / vav-tav),
/// 2 a ktiv male/haser variant (vav / yod and quotes aside), 3 the rest.
pub fn match_tier(term: &str, roots: &[String]) -> u8 {
    TierRoots::new(roots).tier(term)
}

/// A query's roots prepared once for [`match_tier`] (unquoted, their
/// in-word stems and ktiv skeletons), so each matched term costs only its
/// own normalization.
pub struct TierRoots {
    /// (unquoted root, its stems for "inside a longer word", its skeleton)
    roots: Vec<(String, Vec<String>, String)>,
}

// quotes and marks dropped: on an index that keeps marks a vocalized
// term tiers as its letters (the mark-stripped index's term)
fn tier_unquoted(s: &str) -> String {
    s.chars()
        .filter(|&c| !matches!(c, '\'' | '"') && !crate::tokenizer::character_classifier::is_term_mark(c))
        .collect()
}

fn tier_skeleton(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\u{05D5}' | '\u{05D9}'))
        .map(|c| base_form_of_final(c).unwrap_or(c))
        .collect()
}

impl TierRoots {
    pub fn new(roots: &[String]) -> TierRoots {
        let roots = roots
            .iter()
            .map(|r| tier_unquoted(r))
            .filter(|r| !r.is_empty())
            .map(|root| {
                let last = root.chars().last().expect("not empty");
                let head = &root[..root.len() - last.len_utf8()];
                let stems: Vec<String> = match (base_form_of_final(last), last) {
                    (Some(base), _) => vec![format!("{head}{base}")],
                    (None, '\u{05D4}') => vec![format!("{head}\u{05EA}"), format!("{head}\u{05D5}\u{05EA}")],
                    _ => Vec::new(),
                };
                let skeleton = tier_skeleton(&root);
                (root, stems, skeleton)
            })
            .collect();
        TierRoots { roots }
    }

    /// [`match_tier`] of `term`.
    pub fn tier(&self, term: &str) -> u8 {
        let term = tier_unquoted(term);
        if self.roots.iter().any(|(root, _, _)| *root == term) {
            return 0;
        }
        if self.roots.iter().any(|(root, stems, _)| term.contains(root.as_str()) || stems.iter().any(|stem| term.contains(stem.as_str()))) {
            return 1;
        }
        let term_skeleton = tier_skeleton(&term);
        if self.roots.iter().any(|(_, _, root)| !root.is_empty() && term_skeleton.contains(root.as_str())) {
            return 2;
        }
        3
    }
}

/// Otzaria's `quoteless_variant`: the word without its quotes, when it has some.
fn quoteless(word: &str) -> Option<String> {
    if !word.contains(['"', '\'']) {
        return None;
    }
    let clean: String = word.chars().filter(|c| !matches!(c, '"' | '\'')).collect();
    (!clean.is_empty()).then_some(clean)
}

/// Otzaria's `quote_expansion::spellings`: `word` first (indexed or not),
/// then every term of the index that is `word` with quotes inserted (none
/// when `word` has a quote itself). On an index that keeps marks, also every
/// vocalized spelling of those (the marks read as zero width), so the word
/// counts as on the mark-stripped index.
fn spellings(searcher: &Searcher, field: Field, word: &str, marked_terms: bool) -> Result<Vec<String>> {
    let mut out = vec![word.to_string()];
    let quoted = word.contains(['"', '\'']);
    if quoted && !marked_terms {
        return Ok(out);
    }
    let automaton = crate::search::term_expansion::ignore_quotes::QuoteFree::new(crate::SetAutomaton::from_strings([word]), !quoted);
    let mut add = |key: &[u8]| {
        if let Ok(term) = std::str::from_utf8(key) {
            if !out.iter().any(|known| known == term) {
                out.push(term.to_string());
            }
        }
    };
    for reader in searcher.segment_readers() {
        let inverted = reader.inverted_index(field)?;
        if marked_terms {
            let marks_free = crate::MarkFree::new(&automaton);
            let mut stream = inverted.terms().search(marks_free).into_stream()?;
            while stream.advance() {
                add(stream.key());
            }
        } else {
            let mut stream = inverted.terms().search(&automaton).into_stream()?;
            while stream.advance() {
                add(stream.key());
            }
        }
    }
    Ok(out)
}

/// Otzaria's `SharedStatistics`: the spellings of one word count as one
/// term, their doc frequencies summed (at most every doc).
struct SharedStatistics<'a> {
    inner: &'a Searcher,
    group: &'a [Term],
}

impl Bm25StatisticsProvider for SharedStatistics<'_> {
    fn total_num_tokens(&self, field: Field) -> tantivy::Result<u64> {
        self.inner.total_num_tokens(field)
    }

    fn total_num_docs(&self) -> tantivy::Result<u64> {
        self.inner.total_num_docs()
    }

    fn doc_freq(&self, term: &Term) -> tantivy::Result<u64> {
        if self.group.contains(term) {
            let mut sum = 0u64;
            for t in self.group {
                sum += self.inner.doc_freq(t)?;
            }
            Ok(sum.min(self.inner.total_num_docs()?))
        } else {
            self.inner.doc_freq(term)
        }
    }
}

/// The union of several terms' postings in one segment: tantivy's own
/// [`SimpleUnion`] (frequencies summed, positions merged and deduplicated).
type TermUnion = SimpleUnion<SegmentPostings>;

/// The union of `terms` in this segment; None when no term is in it.
fn open_union<S: AsRef<str>>(
    inverted: &InvertedIndexReader,
    field: Field,
    terms: &[S],
    option: IndexRecordOption,
) -> Result<Option<TermUnion>> {
    let mut postings = Vec::new();
    for t in terms {
        if let Some(p) = inverted.read_postings(&Term::from_field_text(field, t.as_ref()), option)? {
            postings.push(p);
        }
    }
    Ok((!postings.is_empty()).then(|| SimpleUnion::build(postings)))
}

/// True when the union holds `doc` (docs asked in ascending order).
fn holds(union: &mut TermUnion, doc: DocId) -> bool {
    union.seek(doc) == doc
}

/// One part of a score, opened on one segment, asked docs in ascending order.
enum Part {
    /// `boost` when the union holds the doc.
    Const { union: DocUnion, boost: Score },
    /// Fuzzy mode's exact word: floor + BM25 over the spellings' summed frequencies.
    Exact { union: TermUnion, bm25: Bm25Weight, fieldnorms: tantivy::fieldnorm::FieldNormReader, floor: Score, factor: Score },
    /// Plain BM25 of a term union (term frequency 1, as a `Basic` term query).
    Bm25 { union: DocUnion, bm25: Bm25Weight, fieldnorms: tantivy::fieldnorm::FieldNormReader },
    /// Phrase BM25 (`similarity` Some) or a constant when it exists.
    Phrase { scorer: Box<PhraseScorer<TermUnion>>, constant: Option<Score> },
    /// The union count when every union holds the doc (Otzaria's all-required
    /// const-1 words), else 0.
    AllOf { unions: Vec<DocUnion> },
    /// Any order: slot count + 1 / (1 + tightest span).
    Span { unions: Vec<TermUnion>, positions: Vec<Vec<u32>> },
}

impl Part {
    /// `(tier, rest)`: the constant boosts (Otzaria's tiers, floors and
    /// counts) and the BM25 / span-bonus part.
    fn score(&mut self, doc: DocId) -> (Score, Score) {
        match self {
            Part::Const { union, boost } => {
                if union.holds(doc) {
                    (*boost, 0.0)
                } else {
                    (0.0, 0.0)
                }
            }
            Part::Exact { union, bm25, fieldnorms, floor, factor } => {
                if !holds(union, doc) {
                    return (0.0, 0.0);
                }
                (
                    *floor,
                    *factor * bm25.score(fieldnorms.fieldnorm_id(doc), union.term_freq().max(1)),
                )
            }
            Part::Bm25 { union, bm25, fieldnorms } => {
                if !union.holds(doc) {
                    return (0.0, 0.0);
                }
                (0.0, bm25.score(fieldnorms.fieldnorm_id(doc), 1))
            }
            Part::Phrase { scorer, constant } => {
                if scorer.doc() < doc {
                    scorer.seek(doc);
                }
                if scorer.doc() != doc {
                    return (0.0, 0.0);
                }
                match constant {
                    Some(c) => (*c, 0.0),
                    None => (0.0, tantivy::query::Scorer::score(scorer.as_mut())),
                }
            }
            Part::AllOf { unions } => {
                let mut all = true;
                for u in unions.iter_mut() {
                    // every union is asked, so each stays positioned for the next doc
                    all &= u.holds(doc);
                }
                if all {
                    (unions.len() as Score, 0.0)
                } else {
                    (0.0, 0.0)
                }
            }
            Part::Span { unions, positions } => {
                for (u, p) in unions.iter_mut().zip(positions.iter_mut()) {
                    if !holds(u, doc) {
                        return (0.0, 0.0);
                    }
                    u.positions(p);
                }
                let Some(span) = tightest_span(positions) else {
                    return (0.0, 0.0);
                };
                // Otzaria: the driver's k const-1 clauses + the span bonus.
                (unions.len() as Score, 1.0 / (1.0 + span as Score))
            }
        }
    }
}

/// The smallest `last - first` over windows where every slot takes its own
/// position (each slot's positions sorted). None when the slots cannot all
/// take distinct positions.
fn tightest_span(slots: &[Vec<u32>]) -> Option<u32> {
    if let Some(span) = tightest_span_disjoint(slots) {
        return span;
    }
    let k = slots.len();
    // distinct positions in order, with the slots each can fill
    let mut entries: Vec<(u32, usize)> = Vec::new();
    for (s, ps) in slots.iter().enumerate() {
        entries.extend(ps.iter().map(|&p| (p, s)));
    }
    entries.sort_unstable();
    let mut positions: Vec<u32> = Vec::new();
    let mut fill: Vec<Vec<usize>> = Vec::new();
    for (p, s) in entries {
        if positions.last() != Some(&p) {
            positions.push(p);
            fill.push(Vec::new());
        }
        let f = fill.last_mut().unwrap();
        if !f.contains(&s) {
            f.push(s);
        }
    }
    let feasible = |l: usize, r: usize| -> bool {
        if r + 1 - l < k {
            return false;
        }
        // Kuhn's matching of slots to distinct positions in l..=r
        let mut owner: Vec<Option<usize>> = vec![None; r + 1 - l];
        fn augment(
            slot: usize,
            l: usize,
            r: usize,
            fill: &[Vec<usize>],
            owner: &mut [Option<usize>],
            seen: &mut [bool],
        ) -> bool {
            for e in l..=r {
                if !fill[e].contains(&slot) || seen[e - l] {
                    continue;
                }
                seen[e - l] = true;
                let prev = owner[e - l];
                if prev.is_none() || augment(prev.unwrap(), l, r, fill, owner, seen) {
                    owner[e - l] = Some(slot);
                    return true;
                }
            }
            false
        }
        (0..k).all(|slot| {
            let mut seen = vec![false; r + 1 - l];
            augment(slot, l, r, &fill, &mut owner, &mut seen)
        })
    };
    let mut best: Option<u32> = None;
    let mut l = 0;
    for r in 0..positions.len() {
        if !feasible(l, r) {
            continue;
        }
        while l < r && feasible(l + 1, r) {
            l += 1;
        }
        let span = positions[r] - positions[l];
        best = Some(best.map_or(span, |b| b.min(span)));
    }
    best
}

/// [`tightest_span`] when no position is in two slots (the usual case: each
/// slot its own word), with no allocation: then any window holding a
/// position of every slot gives each slot its own position, and the
/// tightest one is the smallest range over one position per slot (a pointer
/// per slot, the lowest one moved on). None (outer): slots share a position,
/// or more slots than this path keeps pointers for; the matching decides.
fn tightest_span_disjoint(slots: &[Vec<u32>]) -> Option<Option<u32>> {
    const MAX_SLOTS: usize = 16;
    let k = slots.len();
    if k > MAX_SLOTS {
        return None;
    }
    if k == 0 || slots.iter().any(|s| s.is_empty()) {
        return Some(None);
    }
    for i in 0..k {
        for j in i + 1..k {
            let (a, b) = (&slots[i], &slots[j]);
            let (mut x, mut y) = (0, 0);
            while x < a.len() && y < b.len() {
                match a[x].cmp(&b[y]) {
                    std::cmp::Ordering::Less => x += 1,
                    std::cmp::Ordering::Greater => y += 1,
                    std::cmp::Ordering::Equal => return None,
                }
            }
        }
    }
    let mut at = [0usize; MAX_SLOTS];
    let mut best = u32::MAX;
    loop {
        let (mut low, mut low_slot, mut high) = (u32::MAX, 0, 0);
        for (s, ps) in slots.iter().enumerate() {
            let p = ps[at[s]];
            if p < low {
                low = p;
                low_slot = s;
            }
            high = high.max(p);
        }
        best = best.min(high - low);
        at[low_slot] += 1;
        if at[low_slot] == slots[low_slot].len() {
            return Some(Some(best));
        }
    }
}

/// One hit's relevance score in its two parts (see [`sort_by_score`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct RankScore {
    /// The constant boosts: Otzaria's tiers (1000 / 100 / 10 / 1), fuzzy
    /// floors and adjacency boost, word counts.
    pub tier: Score,
    /// The rest: BM25 (phrase, fuzzy exact word) or the span bonus.
    pub rest: Score,
    /// A cross-line hit: after every in-line hit, base book or not.
    pub cross_line: bool,
}

impl RankScore {
    /// The total, Otzaria's score.
    pub(crate) fn total(self) -> Score {
        self.tier + self.rest
    }
}

/// The scores of `keys` (`(segment ordinal, doc)`, segments ascending and
/// docs ascending within one): Otzaria's relevance (see the module docs).
/// [`Error::Cancelled`] once `cancel` is cancelled (checked every 4096 hits).
pub(crate) fn scores(
    searcher: &Searcher,
    plan: &ScorePlan<'_>,
    keys: &[(u32, DocId)],
    cancel: Option<&CancelToken>,
) -> Result<(Vec<RankScore>, Option<Vec<Vec<String>>>)> {
    // Per-search, segment-independent pieces: the tiers and the weights.
    let mut main = match &plan.main {
        Some(m) => Some(MainWeights::new(searcher, plan, m)?),
        None => None,
    };
    // the adjacency boost left to the caller's texts
    let text_phrase = if plan.phrase_from_texts { main.as_mut().and_then(|w| w.fuzzy_phrase.take()) } else { None };
    Ok((scores_with(searcher, plan, main.as_ref(), keys, cancel)?, text_phrase))
}

/// [`scores`] with the main query's weights built.
fn scores_with(
    searcher: &Searcher,
    plan: &ScorePlan<'_>,
    main: Option<&MainWeights>,
    keys: &[(u32, DocId)],
    cancel: Option<&CancelToken>,
) -> Result<Vec<RankScore>> {
    let field = plan.field;
    let phrase_weights: Vec<Option<Bm25Weight>> = plan
        .phrases
        .iter()
        .map(|(groups, _)| -> Result<Option<Bm25Weight>> {
            if groups.len() < 2 || plan.phrases_as_count {
                return Ok(None);
            }
            let terms: Vec<Term> = groups.iter().map(|g| Term::from_field_text(field, &first_root(g))).collect();
            Ok(Some(Bm25Weight::for_terms(searcher, &terms)?))
        })
        .collect::<Result<_>>()?;

    // the unions and the phrase scorers only seek forward
    debug_assert!(keys.windows(2).all(|w| w[0] < w[1]), "keys must ascend");
    // Many hits: the keys in contiguous ranges across the search pool, each
    // range with its own unions and scorers (the score of a doc depends on
    // that doc alone), then joined in key order.
    let pool = crate::search::searcher::pool::search_pool();
    let threads = pool.current_num_threads();
    let out = if keys.len() >= PARALLEL_SCORE_MIN && threads > 1 {
        use rayon::prelude::*;
        let size = keys.len().div_ceil(threads * 2);
        let parts: Vec<Result<Vec<RankScore>>> = pool.install(|| {
            keys.par_chunks(size)
                .map(|range| score_range(searcher, plan, main, &phrase_weights, range, cancel, None))
                .collect()
        });
        let mut out = Vec::with_capacity(keys.len());
        for part in parts {
            out.extend(part?);
        }
        out
    } else {
        score_range(searcher, plan, main, &phrase_weights, keys, cancel, None)?
    };
    Ok(out)
}

/// The best score a hit of `plan` can take, when every hit's score is
/// bounded by one that common hits reach (then the first places are the
/// first hits in catalog order that reach it). `n` plain words (no fuzzy,
/// no quoted phrase, no phrase alternative): anywhere in the line (the
/// count shape) `n`, one per word; in any order (the any-order shape) `n`
/// + 1 / (1 + the tightest span, at least `n` - 1).
pub(crate) fn score_bound(plan: &ScorePlan<'_>, main: &MainWeights) -> Option<RankScore> {
    let m = plan.main.as_ref()?;
    let n = m.terms.len();
    if !plan.phrases.is_empty()
        || !plan.required.is_empty()
        || plan.main_membership.is_some()
        || plan.phrase_from_texts
        || n < 2
        || main.fuzzy.iter().any(Option::is_some)
        || main.quoted_slot.iter().any(|&q| q)
        || !main.required.is_empty()
        || main.fuzzy_phrase.is_some()
        || main.lexical_phrase.is_some()
        || main.typed_phrase.is_some()
    {
        return None;
    }
    match m.shape {
        Shape::Count { .. } => Some(RankScore { tier: n as Score, rest: 0.0, cross_line: false }),
        Shape::AnyOrder => Some(RankScore { tier: n as Score, rest: 1.0 / (1.0 + (n - 1) as Score), cross_line: false }),
        _ => None,
    }
}

/// The one score every hit of `plan` takes, when they all score alike: one word (not fuzzy
/// mode's, not Otzaria's BM25 word) whose matched terms all fall in one tier, or any one word
/// on the vocalized field (no tiers: a constant). Its order is then the base books' hits, then
/// the others', each in catalog order: no hit needs scoring.
pub(crate) fn uniform_score(plan: &ScorePlan<'_>) -> Option<Score> {
    let m = plan.main.as_ref()?;
    if m.shape != Shape::Single
        || !plan.phrases.is_empty()
        || !plan.required.is_empty()
        || plan.main_membership.is_some()
        || plan.phrase_from_texts
        || plan.boosts.otzaria
    {
        return None;
    }
    let (slot, terms) = (m.slots.first()?, m.terms.first()?);
    if terms.is_empty() {
        return None;
    }
    // the vocalized field: no tiers, no fuzzy ranking, one constant (`MainWeights::open`)
    if plan.vocalized {
        return Some(1.0);
    }
    if fuzzy_slot_of(slot).is_some() {
        return None;
    }
    let mut r = Vec::new();
    roots(slot, &mut r);
    let r = TierRoots::new(&r);
    let tier = r.tier(&terms[0]);
    terms.iter().all(|t| r.tier(t) == tier).then(|| plan.boosts.tiers[usize::from(tier)])
}

/// The first `first` places of a relevance order without scoring every
/// hit. `group(budget)` gives the next group's first hits (at most `budget`),
/// as docs in catalog order (positions and docs ascending), and whether they
/// are the whole group: the base books' hits, then the others' (None: no
/// group left); every score is at most `bound` ([`score_bound`]),
/// whose tier every hit holding all the words reaches. A group is scored in
/// order until the places left are filled by hits at the bound (equal
/// scores go by position); a group that does not fill them is scored whole
/// and its hits at the bound's tier come next, ordered by score (they rank
/// before any later group's, the base books first; lower tiers after every
/// hit at the tier). None when the places are not filled so within `limit`
/// scored hits. Returns the places (each its group and its index there) and
/// their scores, in order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bounded_first_places(
    searcher: &Searcher,
    plan: &ScorePlan<'_>,
    main: &MainWeights,
    mut group: impl FnMut(usize) -> Result<Option<(Vec<(u32, DocId)>, bool)>>,
    bound: RankScore,
    first: usize,
    limit: usize,
    cancel: Option<&CancelToken>,
) -> Result<Option<(Vec<(usize, usize)>, Vec<Score>)>> {
    if first == 0 {
        return Ok(None);
    }
    let (mut places, mut totals) = (Vec::with_capacity(first), Vec::with_capacity(first));
    let mut budget = limit;
    let mut g = 0;
    while let Some((scan, whole)) = group(budget)? {
        let need = first - places.len();
        let got = score_range(searcher, plan, Some(main), &[], &scan, cancel, Some((bound, need)))?;
        budget -= got.len();
        debug_assert!(got.iter().all(|s| s.tier < bound.tier || (s.tier == bound.tier && s.rest <= bound.rest)));
        let at_bound = got.iter().filter(|s| **s == bound).count();
        if at_bound >= need {
            for (i, s) in got.iter().enumerate().filter(|(_, s)| **s == bound).take(need) {
                places.push((g, i));
                totals.push(s.total());
            }
            return Ok(Some((places, totals)));
        }
        if !whole || got.len() < scan.len() {
            return Ok(None);
        }
        // the whole group scored: its hits at the bound's tier, best first
        // (stable: equal scores keep catalog order)
        let mut tier: Vec<usize> = (0..got.len()).filter(|&i| got[i].tier == bound.tier).collect();
        tier.sort_by(|&a, &b| got[b].rest.total_cmp(&got[a].rest));
        for i in tier.into_iter().take(need) {
            places.push((g, i));
            totals.push(got[i].total());
        }
        if places.len() == first {
            return Ok(Some((places, totals)));
        }
        g += 1;
    }
    Ok(None)
}

/// Builds the main query's weights for [`bounded_first_places`] and
/// [`PendingScores`].
pub(crate) fn main_weights(searcher: &Searcher, plan: &ScorePlan<'_>) -> Result<Option<MainWeights>> {
    match &plan.main {
        Some(m) => Ok(Some(MainWeights::new(searcher, plan, m)?)),
        None => Ok(None),
    }
}

/// Every hit's relevance key and score, for a [`LazyOrder`] whose first
/// places came from [`bounded_first_places`]: run when a reader goes past
/// them. Owns its plan (a [`score_bound`] plan: no phrase, no membership,
/// so no borrowed group).
pub(crate) struct PendingScores {
    pub searcher: Searcher,
    pub plan: ScorePlan<'static>,
    pub main: MainWeights,
    /// The in-line hits' docs (the cross-line hits follow them: score 0).
    pub keys: Vec<(u32, DocId)>,
    pub cross: usize,
    pub base_books: Vec<u64>,
    pub cancel: Option<CancelToken>,
}

impl PendingScores {
    pub(crate) fn run(self, hits: &[PlacedHit]) -> Result<(Vec<OrderKey>, Vec<Score>)> {
        let mut scores = scores_with(&self.searcher, &self.plan, Some(&self.main), &self.keys, self.cancel.as_ref())?;
        scores.extend((0..self.cross).map(|_| RankScore { cross_line: true, ..Default::default() }));
        let keys = rank_keys(hits, |h| h, &scores, &self.base_books);
        Ok((keys, scores.iter().map(|s| s.total()).collect()))
    }
}

/// Relevance hits at or above this count are scored in parallel ranges.
const PARALLEL_SCORE_MIN: usize = 32 * 1024;

/// The scores of `keys` (ascending), one range of [`scores`].
/// `until`: stop once this many scores equal this one are in (the scores
/// so far returned).
fn score_range(
    searcher: &Searcher,
    plan: &ScorePlan<'_>,
    main: Option<&MainWeights>,
    phrase_weights: &[Option<Bm25Weight>],
    keys: &[(u32, DocId)],
    cancel: Option<&CancelToken>,
    until: Option<(RankScore, usize)>,
) -> Result<Vec<RankScore>> {
    let mut reached = 0usize;
    let field = plan.field;
    let mut out = Vec::with_capacity(keys.len());
    let mut start = 0;
    while start < keys.len() {
        let ord = keys[start].0;
        let end = start + keys[start..].iter().take_while(|k| k.0 == ord).count();
        let segment = searcher.segment_reader(ord);
        let inverted = segment.inverted_index(field)?;
        let mut main_parts = match (&plan.main, &main) {
            (Some(m), Some(w)) => w.open(segment, &inverted, field, m, &plan.boosts)?,
            _ => Vec::new(),
        };
        let mut membership = match &plan.main_membership {
            Some(w) => Some(w.scorer(segment, 1.0)?),
            None => None,
        };
        let mut phrase_parts: Vec<Vec<Part>> = Vec::with_capacity(plan.phrases.len());
        for ((_, terms), weight) in plan.phrases.iter().zip(phrase_weights) {
            phrase_parts.push(match weight {
                None => {
                    // one word: 1; several words anywhere: 1 per word, all required
                    let mut unions = Vec::with_capacity(terms.len());
                    for t in terms {
                        match DocUnion::open(&inverted, field, t, IndexRecordOption::Basic)? {
                            Some(u) => unions.push(u),
                            None => {
                                unions.clear();
                                break;
                            }
                        }
                    }
                    if unions.is_empty() {
                        Vec::new()
                    } else {
                        vec![Part::AllOf { unions }]
                    }
                }
                Some(bm25) => phrase_part(segment, &inverted, field, terms, Some(bm25.clone()), 0, None)?
                    .into_iter()
                    .collect(),
            });
        }
        for (n, &(_, doc)) in keys[start..end].iter().enumerate() {
            if n % 4096 == 4095 && cancel.is_some_and(|t| t.is_cancelled()) {
                return Err(Error::Cancelled);
            }
            let in_main = match membership.as_mut() {
                Some(s) => {
                    if s.doc() < doc {
                        s.seek(doc);
                    }
                    s.doc() == doc
                }
                None => true,
            };
            let mut score = RankScore::default();
            let mut add = |(tier, rest): (Score, Score)| {
                score.tier += tier;
                score.rest += rest;
            };
            if in_main {
                for p in &mut main_parts {
                    add(p.score(doc));
                }
            }
            for parts in &mut phrase_parts {
                for p in parts {
                    add(p.score(doc));
                }
            }
            out.push(score);
            if let Some((best, count)) = until {
                if score == best {
                    reached += 1;
                    if reached == count {
                        return Ok(out);
                    }
                }
            }
        }
        start = end;
    }
    Ok(out)
}

/// Whether `text` holds `words` (one term list per typed word) as tantivy's
/// phrase query within `slop` would find them on an index with positions:
/// the same [`PhraseScorer`] run on the line's own word positions (the
/// scanner's, as the index has them). For fuzzy mode's adjacency boost on
/// an index without positions.
pub fn text_holds_phrase(text: &str, words: &[Vec<String>], slop: u32, marked_terms: bool) -> bool {
    if words.is_empty() {
        return false;
    }
    let mut at: Vec<Vec<u32>> = vec![Vec::new(); words.len()];
    crate::tokenizer::html_tokenizer::scan_with(text, marked_terms, |w, span| {
        if span.term_bytes < crate::tokenizer::character_classifier::MAX_TERM_BYTES {
            let position = span.position as u32;
            for (slot, allowed) in words.iter().enumerate() {
                if allowed.iter().any(|t| t == w) && at[slot].last() != Some(&position) {
                    at[slot].push(position);
                }
            }
        }
    });
    if at.iter().any(|p| p.is_empty()) {
        return false;
    }
    let slots: Vec<(usize, TextPostings)> =
        at.into_iter().enumerate().map(|(i, positions)| (i, TextPostings { doc: 0, positions })).collect();
    let scorer = PhraseScorer::new(slots, None, tantivy::fieldnorm::FieldNormReader::constant(1, 1), slop);
    tantivy::DocSet::doc(&scorer) == 0
}

/// One line's positions of a term list, as a one-document posting list.
struct TextPostings {
    doc: DocId,
    positions: Vec<u32>,
}

impl tantivy::DocSet for TextPostings {
    fn advance(&mut self) -> DocId {
        self.doc = tantivy::TERMINATED;
        self.doc
    }
    fn doc(&self) -> DocId {
        self.doc
    }
    fn size_hint(&self) -> u32 {
        1
    }
}

impl tantivy::postings::Postings for TextPostings {
    fn term_freq(&self) -> u32 {
        self.positions.len() as u32
    }
    fn append_positions_with_offset(&mut self, offset: u32, output: &mut Vec<u32>) {
        output.extend(self.positions.iter().map(|p| p + offset));
    }
}

/// A phrase of `terms` (one term list per slot, offsets 0..k) on one
/// segment; None when a slot has no term there.
fn phrase_part(
    segment: &SegmentReader,
    inverted: &InvertedIndexReader,
    field: Field,
    terms: &[Vec<String>],
    bm25: Option<Bm25Weight>,
    slop: u32,
    constant: Option<Score>,
) -> Result<Option<Part>> {
    let mut slots = Vec::with_capacity(terms.len());
    for (i, t) in terms.iter().enumerate() {
        match open_union(inverted, field, t, IndexRecordOption::WithFreqsAndPositions)? {
            Some(u) => slots.push((i, u)),
            None => return Ok(None),
        }
    }
    let fieldnorms = segment.get_fieldnorms_reader(field)?;
    Ok(Some(Part::Phrase { scorer: Box::new(PhraseScorer::new(slots, bm25, fieldnorms, slop)), constant }))
}

/// The main query's segment-independent pieces.
pub(crate) struct MainWeights {
    /// Single advanced slot: the matched terms by tier (None: flat 1).
    tiers: Option<[Vec<String>; 4]>,
    /// Per fuzzy slot (aligned with the slots; None for other slots).
    fuzzy: Vec<Option<FuzzyWeights>>,
    /// Phrase shape's BM25.
    phrase: Option<Bm25Weight>,
    /// Fuzzy mode's adjacency boost: the typed words' spellings.
    fuzzy_phrase: Option<Vec<Vec<String>>>,
    /// Otzaria's lexical fuzzy phrase (the whole query quoted): the typed
    /// words' spellings and their phrase BM25.
    lexical_phrase: Option<(Vec<Vec<String>>, Bm25Weight)>,
    /// Lexical fuzzy mode's quoted phrases (`ScorePlan::required`): per
    /// phrase, its slots' matched terms, the typed words' spellings and
    /// their phrase BM25.
    required: Vec<(Vec<Vec<String>>, Vec<Vec<String>>, Bm25Weight)>,
    /// Per slot: a word typed inside one of `required`'s phrases (no clause
    /// of its own).
    quoted_slot: Vec<bool>,
    /// `RelevanceParams::typed_phrase`: the typed words' spellings (their
    /// adjacency, as typed, gets the bonus).
    typed_phrase: Option<Vec<Vec<String>>>,
    /// `Boosts::otzaria`, one plain word: its spellings and their BM25 as
    /// one term (Otzaria's exact word query).
    otzaria_word: Option<(Vec<String>, Bm25Weight)>,
}

/// One fuzzy slot's score pieces (Otzaria's fuzzy-mode token clauses).
#[derive(Clone)]
struct FuzzyWeights {
    /// The exact word and its quote-free spelling: spellings + BM25.
    exact: Vec<(Vec<String>, Bm25Weight)>,
    /// The terms the edit-distance automaton matches (`FUZZY_BOOST_FUZZY`).
    fuzzy_terms: Vec<String>,
    /// The dictionary forms' spelling terms (`FUZZY_BOOST_LEXICAL`).
    forms: Vec<String>,
    /// Distance 0 outside the lexical fuzzy query: the quote-free form's
    /// plain BM25 (Otzaria's unranked token clause: the distance-0
    /// automaton's constant 1 plus the quote-free term query).
    quoteless: Option<(Vec<String>, Bm25Weight)>,
}

impl MainWeights {
    fn new(searcher: &Searcher, plan: &ScorePlan<'_>, m: &MainPlan<'_>) -> Result<MainWeights> {
        let field = plan.field;
        let ranked = !plan.vocalized;
        let mut w = MainWeights {
            tiers: None,
            fuzzy: vec![None; m.slots.len()],
            phrase: None,
            fuzzy_phrase: None,
            lexical_phrase: None,
            required: Vec::new(),
            quoted_slot: vec![false; m.slots.len()],
            typed_phrase: None,
            otzaria_word: None,
        };
        // a word typed inside a quoted phrase: its phrase scores it (Otzaria
        // skips the clause of every token a phrase contains)
        let quoted: Vec<String> = plan.required.iter().flat_map(|(g, _)| g.iter().map(|g| first_root(g))).collect();
        let in_phrase = |i: usize| !quoted.is_empty() && quoted.contains(&first_root(m.slots[i]));
        let fuzzy_slot = |i: usize| -> Result<Option<FuzzyWeights>> {
            let Some(f) = fuzzy_slot_of(m.slots[i]) else {
                return Ok(None);
            };
            // never on Otzaria's vocalized field
            if !ranked {
                return Ok(None);
            }
            // Otzaria ranks fuzzy words only above distance 0 (its lexical
            // query at any distance): at distance 0 its token clause is the
            // automaton (constant 1) or the quote-free term (BM25)
            if f.distance == 0 && !plan.lexical_fuzzy {
                if !f.forms.is_empty() {
                    return Ok(None);
                }
                let quoteless = match quoteless(f.word) {
                    Some(clean) => {
                        let s = spellings(searcher, field, &clean, plan.marked_terms)?;
                        let group: Vec<Term> = s.iter().map(|t| Term::from_field_text(field, t)).collect();
                        let stats = SharedStatistics { inner: searcher, group: &group };
                        let bm25 = Bm25Weight::for_terms(&stats, &group[..1])?;
                        Some((s, bm25))
                    }
                    None => None,
                };
                // the automaton's constant only on the terms it matches,
                // not the quote-free form's spellings
                let mut q = crate::HebrewFuzzyQuery::new(field, f.word, 0);
                q.set_ignore_quotes(f.ignore_quotes);
                q.set_quote_free_terms(!f.exact_quotes);
                q.set_marked_terms(plan.marked_terms);
                let dfa = q.automaton();
                let fuzzy_terms = m.terms[i]
                    .iter()
                    .filter(|t| matches!(dfa.distance(t.as_bytes()), crate::search::_fuzzy::Distance::Exact(0)))
                    .cloned()
                    .collect();
                return Ok(Some(FuzzyWeights {
                    exact: Vec::new(),
                    fuzzy_terms,
                    forms: Vec::new(),
                    quoteless,
                }));
            }
            let mut exact = Vec::new();
            for x in std::iter::once(f.word.to_string()).chain(quoteless(f.word)) {
                let s = spellings(searcher, field, &x, plan.marked_terms)?;
                let group: Vec<Term> = s.iter().map(|t| Term::from_field_text(field, t)).collect();
                let stats = SharedStatistics { inner: searcher, group: &group };
                let bm25 = Bm25Weight::for_terms(&stats, &group[..1])?;
                exact.push((s, bm25));
            }
            // the slot's terms the automaton matches (a form's terms only
            // when within the distance too, as Otzaria's two clauses)
            let fuzzy_terms = if f.distance == 0 {
                Vec::new()
            } else if f.forms.is_empty() {
                m.terms[i].clone()
            } else {
                let mut q = crate::HebrewFuzzyQuery::new(field, f.word, f.distance);
                q.set_ignore_quotes(f.ignore_quotes);
                q.set_quote_free_terms(!f.exact_quotes);
                q.set_marked_terms(plan.marked_terms);
                let dfa = q.automaton();
                m.terms[i]
                    .iter()
                    .filter(|t| matches!(dfa.distance(t.as_bytes()), crate::search::_fuzzy::Distance::Exact(_)))
                    .cloned()
                    .collect()
            };
            let mut forms: Vec<String> = Vec::new();
            for form in &f.forms {
                for t in spellings(searcher, field, form, plan.marked_terms)? {
                    if !forms.contains(&t) {
                        forms.push(t);
                    }
                }
            }
            Ok(Some(FuzzyWeights { exact, fuzzy_terms, forms, quoteless: None }))
        };
        match m.shape {
            Shape::Single => {
                if fuzzy_slot_of(m.slots[0]).is_some() {
                    w.fuzzy[0] = fuzzy_slot(0)?;
                } else if ranked && plan.boosts.otzaria && !slot_expands(m.slots[0]) {
                    // Otzaria's exact word (`quote_expansion::term_query`):
                    // BM25 on its spellings as one term (summed document
                    // frequency), frequencies not recorded (a line holds it
                    // once), no tiers. An expanded word (prefixes, ktiv,
                    // alternatives, ...) takes the tiers below, as Otzaria
                    // 7.6.2's advanced search (`ranked_term_query`)
                    let s = spellings(searcher, field, &first_root(m.slots[0]), plan.marked_terms)?;
                    let group: Vec<Term> = s.iter().map(|t| Term::from_field_text(field, t)).collect();
                    let stats = SharedStatistics { inner: searcher, group: &group };
                    let bm25 = Bm25Weight::for_terms(&stats, &group[..1])?;
                    w.otzaria_word = Some((s, bm25));
                } else if ranked {
                    let mut r = Vec::new();
                    roots(m.slots[0], &mut r);
                    let r = TierRoots::new(&r);
                    let mut tiers: [Vec<String>; 4] = Default::default();
                    for t in &m.terms[0] {
                        tiers[usize::from(r.tier(t))].push(t.clone());
                    }
                    w.tiers = Some(tiers);
                }
            }
            Shape::Count { partial } => {
                for i in 0..m.slots.len() {
                    if !partial && ranked && plan.lexical_fuzzy && in_phrase(i) {
                        w.quoted_slot[i] = true;
                    } else {
                        w.fuzzy[i] = fuzzy_slot(i)?;
                    }
                }
                if ranked && !partial && m.slots.len() > 1 && all_fuzzy(&m.slots) {
                    let mut words = Vec::with_capacity(m.slots.len());
                    for (i, g) in m.slots.iter().enumerate() {
                        let root = first_root(g);
                        // the fuzzy slot read its typed word's spellings already
                        // (one dictionary walk per word, issue #55 item 57)
                        let known = w.fuzzy[i]
                            .as_ref()
                            .and_then(|f| f.exact.first())
                            .filter(|_| fuzzy_slot_of(g).is_some_and(|f| f.word == root))
                            .map(|(s, _)| s.clone());
                        words.push(match known {
                            Some(s) => s,
                            None => spellings(searcher, field, &root, plan.marked_terms)?,
                        });
                    }
                    w.fuzzy_phrase = Some(words);
                }
            }
            Shape::Phrase { .. } if plan.lexical_fuzzy && all_fuzzy(&m.slots) => {
                // Otzaria's lexical fuzzy phrase: its verified phrase over
                // every word's terms (one const 1 per word), the typed words'
                // exact phrase BM25 and its adjacency boost (both slop 1)
                let terms: Vec<Term> = m.slots.iter().map(|g| Term::from_field_text(field, &first_root(g))).collect();
                let bm25 = Bm25Weight::for_terms(searcher, &terms)?;
                if ranked {
                    let mut words = Vec::with_capacity(m.slots.len());
                    for g in &m.slots {
                        words.push(spellings(searcher, field, &first_root(g), plan.marked_terms)?);
                    }
                    w.lexical_phrase = Some((words, bm25));
                }
            }
            Shape::Phrase { .. } => {
                let terms: Vec<Term> = m.slots.iter().map(|g| Term::from_field_text(field, &first_root(g))).collect();
                w.phrase = Some(Bm25Weight::for_terms(searcher, &terms)?);
            }
            Shape::AnyOrder => {}
        }
        // the plain words' adjacency bonus (opt-in): several words, not fuzzy
        // mode (it has its own), on an index with positions; any shape but an
        // adjacent phrase of unexpanded words (every hit has it: with an
        // expanded word, e.g. prefixes, a hit may hold another form)
        let with_positions = searcher
            .schema()
            .get_field_entry(field)
            .field_type()
            .get_index_record_option()
            .is_some_and(|o| o.has_positions());
        let adjacent_shape = matches!(m.shape, Shape::Phrase { slop: 0 }) && !m.slots.iter().any(|g| slot_expands(g));
        if plan.boosts.typed_phrase.is_some() && ranked && with_positions && m.slots.len() > 1 && !adjacent_shape && w.fuzzy_phrase.is_none() && w.lexical_phrase.is_none() && !all_fuzzy(&m.slots) {
            let mut words = Vec::with_capacity(m.slots.len());
            for g in &m.slots {
                words.push(spellings(searcher, field, &first_root(g), plan.marked_terms)?);
            }
            w.typed_phrase = Some(words);
        }
        if plan.lexical_fuzzy && ranked && matches!(m.shape, Shape::Count { partial: false }) {
            for (groups, terms) in &plan.required {
                let typed: Vec<Term> = groups.iter().map(|g| Term::from_field_text(field, &first_root(g))).collect();
                let bm25 = Bm25Weight::for_terms(searcher, &typed)?;
                let mut words = Vec::with_capacity(groups.len());
                for g in groups.iter() {
                    words.push(spellings(searcher, field, &first_root(g), plan.marked_terms)?);
                }
                w.required.push((terms.clone(), words, bm25));
            }
        }
        Ok(w)
    }

    fn open(
        &self,
        segment: &SegmentReader,
        inverted: &InvertedIndexReader,
        field: Field,
        m: &MainPlan<'_>,
        boosts: &Boosts,
    ) -> Result<Vec<Part>> {
        let mut parts = Vec::new();
        let basic = IndexRecordOption::Basic;
        let slot_const = |terms: &[String], boost: Score, parts: &mut Vec<Part>| -> Result<()> {
            if let Some(union) = DocUnion::open(inverted, field, terms, basic)? {
                parts.push(Part::Const { union, boost });
            }
            Ok(())
        };
        let fuzzy_parts = |f: &FuzzyWeights, parts: &mut Vec<Part>| -> Result<()> {
            let fieldnorms = segment.get_fieldnorms_reader(field)?;
            for (spellings, bm25) in &f.exact {
                if let Some(union) = open_union(inverted, field, spellings, IndexRecordOption::WithFreqs)? {
                    parts.push(Part::Exact {
                        union,
                        bm25: bm25.clone(),
                        fieldnorms: fieldnorms.clone(),
                        floor: boosts.fuzzy_exact,
                        factor: boosts.fuzzy_exact_bm25,
                    });
                }
            }
            if !f.fuzzy_terms.is_empty() {
                slot_const(&f.fuzzy_terms, boosts.fuzzy_edit, parts)?;
            }
            if !f.forms.is_empty() {
                slot_const(&f.forms, boosts.fuzzy_lexical, parts)?;
            }
            if let Some((spellings, bm25)) = &f.quoteless {
                if let Some(union) = DocUnion::open(inverted, field, spellings, IndexRecordOption::Basic)? {
                    parts.push(Part::Bm25 { union, bm25: bm25.clone(), fieldnorms: fieldnorms.clone() });
                }
            }
            Ok(())
        };
        match m.shape {
            Shape::Single if self.otzaria_word.is_some() => {
                let (spellings, bm25) = self.otzaria_word.as_ref().unwrap();
                if let Some(union) = DocUnion::open(inverted, field, spellings, IndexRecordOption::Basic)? {
                    parts.push(Part::Bm25 { union, bm25: bm25.clone(), fieldnorms: segment.get_fieldnorms_reader(field)? });
                }
            }
            Shape::Single => match (&self.tiers, &self.fuzzy[0]) {
                (Some(tiers), _) => {
                    for (terms, boost) in tiers.iter().zip(boosts.tiers) {
                        if !terms.is_empty() {
                            slot_const(terms, boost, &mut parts)?;
                        }
                    }
                }
                (None, Some(f)) => fuzzy_parts(f, &mut parts)?,
                (None, None) => slot_const(&m.terms[0], 1.0, &mut parts)?,
            },
            Shape::Count { .. } => {
                for (i, terms) in m.terms.iter().enumerate() {
                    match &self.fuzzy[i] {
                        Some(f) => fuzzy_parts(f, &mut parts)?,
                        // a quoted word: scored by its phrase below
                        None if self.quoted_slot[i] => {}
                        None => slot_const(terms, 1.0, &mut parts)?,
                    }
                }
                for (terms, words, bm25) in &self.required {
                    let mut unions = Vec::with_capacity(terms.len());
                    for t in terms {
                        match DocUnion::open(inverted, field, t, IndexRecordOption::Basic)? {
                            Some(u) => unions.push(u),
                            None => {
                                unions.clear();
                                break;
                            }
                        }
                    }
                    if !unions.is_empty() {
                        parts.push(Part::AllOf { unions });
                    }
                    if let Some(p) = phrase_part(segment, inverted, field, words, Some(bm25.clone()), FUZZY_PHRASE_SLOP, None)? {
                        parts.push(p);
                    }
                }
                if let Some(words) = &self.fuzzy_phrase {
                    if let Some(p) = phrase_part(segment, inverted, field, words, None, FUZZY_PHRASE_SLOP, Some(boosts.fuzzy_phrase))? {
                        parts.push(p);
                    }
                }
            }
            Shape::Phrase { .. } if self.lexical_phrase.is_some() => {
                let (words, bm25) = self.lexical_phrase.as_ref().unwrap();
                let mut unions = Vec::with_capacity(m.terms.len());
                for t in &m.terms {
                    match DocUnion::open(inverted, field, t, IndexRecordOption::Basic)? {
                        Some(u) => unions.push(u),
                        None => return Ok(parts),
                    }
                }
                parts.push(Part::AllOf { unions });
                if let Some(p) = phrase_part(segment, inverted, field, words, Some(bm25.clone()), FUZZY_PHRASE_SLOP, None)? {
                    parts.push(p);
                }
                if let Some(p) = phrase_part(segment, inverted, field, words, None, FUZZY_PHRASE_SLOP, Some(boosts.fuzzy_phrase))? {
                    parts.push(p);
                }
            }
            Shape::Phrase { slop } => {
                if let Some(p) = phrase_part(segment, inverted, field, &m.terms, self.phrase.clone(), slop, None)? {
                    parts.push(p);
                }
            }
            Shape::AnyOrder => {
                let mut unions = Vec::with_capacity(m.terms.len());
                for t in &m.terms {
                    match open_union(inverted, field, t, IndexRecordOption::WithFreqsAndPositions)? {
                        Some(u) => unions.push(u),
                        None => return Ok(parts),
                    }
                }
                let positions = vec![Vec::new(); unions.len()];
                parts.push(Part::Span { unions, positions });
            }
        }
        if let (Some(words), Some(boost)) = (&self.typed_phrase, boosts.typed_phrase) {
            if let Some(p) = phrase_part(segment, inverted, field, words, None, 0, Some(boost))? {
                parts.push(p);
            }
        }
        Ok(parts)
    }
}

/// The BM25 score of each of `keys` (`(segment ordinal, doc)`, segments
/// ascending, docs ascending within one), the opt-in per-hit score of
/// `SearchRequest::with_scores`. `slot_terms` holds, per query word, the
/// terms its walk matched. The score is the sum over the words of tantivy's
/// BM25 (idf from `searcher`'s statistics, so over the union of every index
/// searched: identical to one combined index; field norm of the line; term
/// frequency from the postings). A word that expands (wildcard, fuzzy,
/// grammar forms) scores as ONE synonym term, as Otzaria's spellings do
/// (`SharedStatistics`): its terms' doc frequencies are summed (at most every
/// doc) and their frequencies in the line added; tantivy gives expansions
/// no BM25 of their own (a constant), and per-term scores would let a word
/// with many expansions outweigh one with few. A word with no matched term
/// adds 0. An index without positions has no frequencies: 1.
pub(crate) fn bm25_scores(
    searcher: &Searcher,
    field: Field,
    slot_terms: &[Vec<String>],
    keys: &[(u32, DocId)],
    otzaria: OtzariaScores,
    cancel: Option<&CancelToken>,
) -> Result<Vec<Score>> {
    if otzaria == OtzariaScores::Phrase && slot_terms.len() > 1 && slot_terms.iter().all(|t| !t.is_empty()) {
        return phrase_scores(searcher, field, slot_terms, keys, cancel);
    }
    let term_freq_one = otzaria != OtzariaScores::Off;
    let slots: Vec<(&[String], Bm25Weight)> = slot_terms
        .iter()
        .filter(|t| !t.is_empty())
        .map(|t| -> Result<_> {
            let terms: Vec<Term> = t.iter().map(|s| Term::from_field_text(field, s)).collect();
            let stats = SharedStatistics { inner: searcher, group: &terms };
            let bm25 = Bm25Weight::for_terms(&stats, &terms[..1])?;
            Ok((t.as_slice(), bm25))
        })
        .collect::<Result<_>>()?;
    if slots.is_empty() {
        return Ok(vec![0.0; keys.len()]);
    }
    // the scores of a run of ascending keys (each range its own unions)
    let range = |keys: &[(u32, DocId)]| -> Result<Vec<Score>> {
        let mut out = vec![0.0; keys.len()];
        let mut i = 0;
        while i < keys.len() {
            let ord = keys[i].0;
            let end = i + keys[i..].iter().take_while(|k| k.0 == ord).count();
            CancelToken::check(cancel)?;
            let segment = searcher.segment_reader(ord);
            let inverted = segment.inverted_index(field)?;
            let fieldnorms = segment.get_fieldnorms_reader(field)?;
            let mut parts: Vec<(Option<TermUnion>, &Bm25Weight)> = Vec::with_capacity(slots.len());
            for (names, bm25) in &slots {
                parts.push((open_union(&inverted, field, names, IndexRecordOption::WithFreqs)?, bm25));
            }
            for (k, &(_, doc)) in keys[i..end].iter().enumerate() {
                let mut sum: Score = 0.0;
                for (union, bm25) in parts.iter_mut() {
                    if let Some(u) = union {
                        if holds(u, doc) {
                            let tf = if term_freq_one { 1 } else { u.term_freq().max(1) };
                            sum += bm25.score(fieldnorms.fieldnorm_id(doc), tf);
                        }
                    }
                }
                out[i + k] = sum;
            }
            i = end;
        }
        Ok(out)
    };
    scored_in_ranges(keys, range)
}

/// The scores of ascending `keys`, `range` scoring one run of them: many keys in contiguous
/// ranges across the search pool (a doc's score depends on that doc alone), joined in key order.
fn scored_in_ranges(
    keys: &[(u32, DocId)],
    range: impl Fn(&[(u32, DocId)]) -> Result<Vec<Score>> + Sync,
) -> Result<Vec<Score>> {
    let pool = crate::search::searcher::pool::search_pool();
    let threads = pool.current_num_threads();
    if keys.len() < PARALLEL_SCORE_MIN || threads < 2 {
        return range(keys);
    }
    use rayon::prelude::*;
    let size = keys.len().div_ceil(threads * 2);
    let parts: Vec<Result<Vec<Score>>> = pool.install(|| keys.par_chunks(size).map(&range).collect());
    let mut out = Vec::with_capacity(keys.len());
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// How [`bm25_scores`] scores as Otzaria's exact-mode lexical candidates do (the combined
/// search's `plain_fusion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OtzariaScores {
    /// BM25 with each word's frequency in the line.
    Off,
    /// Each word counted once per line (its term queries carry no frequencies).
    Words,
    /// The words adjacent in order: one exact phrase, scored as its phrase query (the
    /// occurrences of the phrase in the line, the words' IDFs summed; [`phrase_weights`]).
    Phrase,
}

/// [`bm25_scores`] for an exact phrase: each line's phrase BM25, summed over the spelling
/// combinations it holds, as Otzaria's `phrase_query_from_spellings` scores (bm25_window's
/// scoring).
fn phrase_scores(
    searcher: &Searcher,
    field: Field,
    slot_terms: &[Vec<String>],
    keys: &[(u32, DocId)],
    cancel: Option<&CancelToken>,
) -> Result<Vec<Score>> {
    let phrases = phrase_weights(searcher, field, slot_terms)?;
    // the scores of a run of ascending keys (each range its own phrase scorers)
    let range = |keys: &[(u32, DocId)]| -> Result<Vec<Score>> {
        let mut out = vec![0.0; keys.len()];
        let mut i = 0;
        while i < keys.len() {
            let ord = keys[i].0;
            let end = i + keys[i..].iter().take_while(|k| k.0 == ord).count();
            CancelToken::check(cancel)?;
            let segment = searcher.segment_reader(ord);
            let inverted = segment.inverted_index(field)?;
            for (slots, bm25) in &phrases {
                let Some(Part::Phrase { mut scorer, .. }) =
                    phrase_part(segment, &inverted, field, slots, Some(bm25.clone()), 0, None)?
                else {
                    continue;
                };
                for (k, &(_, doc)) in keys[i..end].iter().enumerate() {
                    if scorer.doc() < doc {
                        scorer.seek(doc);
                    }
                    if scorer.doc() == doc {
                        out[i + k] += tantivy::query::Scorer::score(scorer.as_mut());
                    }
                }
            }
            i = end;
        }
        Ok(out)
    };
    scored_in_ranges(keys, range)
}

/// Orders `hits` (aligned with `scores`) by relevance: the tier (higher
/// first), then a base book (`base_books`, the host's `isBaseBook`) before
/// any other within that tier, then the rest (BM25 / span bonus, higher
/// first), then catalog position. A base book never crosses a tier.
/// Returns the hits with their total scores.
pub(crate) fn sort_by_score<T>(
    hits: Vec<T>,
    scores: Vec<RankScore>,
    hit: impl Fn(&T) -> &PlacedHit,
    base_books: &[u64],
) -> (Vec<T>, Vec<Score>) {
    let base: std::collections::HashSet<u64> = base_books.iter().copied().collect();
    let mut keyed: Vec<(T, RankScore, bool)> = hits
        .into_iter()
        .zip(scores)
        .map(|(h, s)| {
            let b = base.contains(&hit(&h).book_id);
            (h, s, b)
        })
        .collect();
    keyed.sort_unstable_by(|a, b| {
        a.1.cross_line
            .cmp(&b.1.cross_line)
            .then(b.1.tier.total_cmp(&a.1.tier))
            .then(b.2.cmp(&a.2))
            .then(b.1.rest.total_cmp(&a.1.rest))
            .then(hit(&a.0).position.cmp(&hit(&b.0).position))
    });
    keyed.into_iter().map(|(h, s, _)| (h, s.total())).unzip()
}

/// Otzaria's `quote_expansion::SharedStatistics` over several words: each
/// word's spellings share one doc frequency, their sum (at most every doc).
struct GroupStatistics<'a> {
    inner: &'a Searcher,
    groups: &'a [Vec<Term>],
}

impl Bm25StatisticsProvider for GroupStatistics<'_> {
    fn total_num_tokens(&self, field: Field) -> tantivy::Result<u64> {
        self.inner.total_num_tokens(field)
    }

    fn total_num_docs(&self) -> tantivy::Result<u64> {
        self.inner.total_num_docs()
    }

    fn doc_freq(&self, term: &Term) -> tantivy::Result<u64> {
        match self.groups.iter().find(|g| g.contains(term)) {
            Some(group) => {
                let mut sum = 0u64;
                for t in group {
                    sum += self.inner.doc_freq(t)?;
                }
                Ok(sum.min(self.inner.total_num_docs()?))
            }
            None => self.inner.doc_freq(term),
        }
    }
}

/// A BM25 top window over per-word spelling sets ([`Bm25Source::window`]):
/// each word is a list of forms (the typed word first, then any alternative
/// spellings the caller adds); every form expands to the terms of its
/// spellings (`quote_expansion` spellings, or under `match_nikud` /
/// `match_teamim` its vocalized walk's terms on an index that keeps marks,
/// only the lines carrying a mark matching).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpellingPhrase {
    pub words: Vec<Vec<String>>,
    pub match_nikud: bool,
    pub match_teamim: bool,
}

/// What the BM25 window reads the index through: the index's shared reader,
/// not a snapshot, so a holder pins no segment (issue #40, `release_memory`);
/// each call takes the current snapshot. Opaque: the scoring internals stay
/// private. The peer indexes attached at [`crate::LineIndex::bm25_source`]
/// are scored over the union, as the search reads them (issue #44).
#[derive(Clone)]
pub struct Bm25Source {
    reader: crate::index::lines::SharedReader,
    user: Vec<crate::index::lines::SharedReader>,
    field: Field,
    fields: crate::index::lines::LineFields,
    marked_terms: bool,
    positions: bool,
    /// The `marked` line flag (vocalized windows), when the index serves them.
    marked: Option<Field>,
}

impl Bm25Source {
    /// The snapshot read: the index's, or the union with every attached peer.
    fn searcher(&self) -> Result<tantivy::Searcher> {
        if self.user.is_empty() {
            return Ok(self.reader.searcher());
        }
        let all: Vec<_> = std::iter::once(&self.reader).chain(&self.user).map(|r| r.searcher()).collect();
        Ok(tantivy::Searcher::union(&all)?)
    }

    /// The index keeps marks in its terms (`keep_marks`).
    pub fn marked_terms(&self) -> bool {
        self.marked_terms
    }

    /// The index keeps positions.
    pub fn positions(&self) -> bool {
        self.positions
    }

    /// The best `window` lines for `phrase` by BM25 (ties in doc order) and
    /// the count of every matching line; `groups`: only lines whose group key
    /// (the book id role) is one of these. See [`bm25_window`].
    pub fn window(
        &self,
        phrase: &SpellingPhrase,
        groups: Option<&[u64]>,
        window: usize,
        texts: &HashMap<u64, String>,
    ) -> Result<std::result::Result<(Vec<Candidate>, u64), NeedTexts>> {
        let vocalized = if phrase.match_nikud || phrase.match_teamim {
            let marked = self.marked.ok_or_else(|| {
                crate::Error::Unsupported("nikud / te'amim matching (match_nikud, match_teamim) needs an index built with keep_marks".into())
            })?;
            Some(Vocalized { match_nikud: phrase.match_nikud, match_teamim: phrase.match_teamim, marked })
        } else {
            None
        };
        bm25_window(self, &phrase.words, groups, window, texts, vocalized)
    }

    /// The scope key (`section_id` role) of each of `lines`, found by line
    /// id; a line not in the index is left out.
    pub fn sections_of(&self, lines: &[u64]) -> Result<HashMap<u64, u64>> {
        let searcher = self.searcher()?;
        let Some(field) = self.fields.section_id else {
            if searcher.segment_readers().is_empty() {
                return Ok(HashMap::new());
            }
            return Err(tantivy::TantivyError::SchemaError("the index has no such fast field".into()).into());
        };
        let values = crate::index::lines::column_values_in(&searcher, self.fields.line_id, field, lines)?;
        Ok(lines.iter().zip(values).filter_map(|(&id, v)| Some((id, v?.first().copied().unwrap_or(0)))).collect())
    }

    /// Each line's first value of the u64 fast field `name` (a line the index
    /// lacks is left out; one without a value: 0). None: the index has no
    /// such field.
    pub fn first_u64_of(&self, name: &str, lines: &[u64]) -> Result<Option<HashMap<u64, u64>>> {
        let searcher = self.searcher()?;
        let Ok(field) = searcher.schema().get_field(name) else {
            return Ok(None);
        };
        let values = crate::index::lines::column_values_in(&searcher, self.fields.line_id, field, lines)?;
        Ok(Some(lines.iter().zip(values).filter_map(|(&id, v)| Some((id, v?.first().copied().unwrap_or(0)))).collect()))
    }
}

impl crate::LineIndex {
    /// The handle a BM25 window reads through ([`Bm25Source`]), over this
    /// index and the peers attached now. `vocalized`: the caller will
    /// ask for `match_nikud` / `match_teamim` windows (errors here when the
    /// index cannot serve them).
    pub fn bm25_source(&self, vocalized: bool) -> Result<Bm25Source> {
        let marked = if vocalized { Some(self.marked_field()?) } else { self.marked_field().ok() };
        Ok(Bm25Source {
            reader: self.reader.clone(),
            user: self.peers().iter().map(|u| u.reader.clone()).collect(),
            field: self.fields.text,
            fields: self.fields,
            marked_terms: self.options.keep_marks,
            positions: self.options.positions,
            marked,
        })
    }

    /// One BM25 top window ([`Bm25Source::window`]) over the current snapshot.
    pub fn bm25_window(
        &self,
        phrase: &SpellingPhrase,
        groups: Option<&[u64]>,
        window: usize,
        texts: &HashMap<u64, String>,
    ) -> Result<std::result::Result<(Vec<Candidate>, u64), NeedTexts>> {
        self.bm25_source(phrase.match_nikud || phrase.match_teamim)?.window(phrase, groups, window, texts)
    }
}

/// Otzaria's `MAX_SPELLING_PHRASES`: up to this many spelling combinations a
/// phrase is a union of plain phrases.
const MAX_SPELLING_PHRASES: usize = 16;

// ---------------------------------------------------------------------------
// The BM25 top window (issue #18: Otzaria's smart exact query)

/// Otzaria's `VocalizedFlags` for the BM25 window (match_nikud /
/// match_taamim on an index that keeps marks): each word's spellings are
/// the terms its vocalized walk matches (typed marks required on their
/// letters, every other mark free: Otzaria's `vocalized_token_pattern`),
/// and only the lines carrying a mark can match (its `textVocalized` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Vocalized {
    match_nikud: bool,
    match_teamim: bool,
    /// The `marked` line flag field.
    marked: Field,
}

/// The terms of a word under vocalized matching ([`Vocalized`]), the
/// required form first.
fn vocalized_spellings(searcher: &Searcher, field: Field, word: &str, v: Vocalized) -> Result<Vec<String>> {
    use crate::search::term_expansion::options_automaton::{required_marks_form, HebrewWalkAutomaton, WalkOptions};
    let typed = required_marks_form(word, v.match_nikud, v.match_teamim);
    let options = WalkOptions { match_nikud: v.match_nikud, match_teamim: v.match_teamim, marked_terms: true, ..Default::default() };
    let automaton = HebrewWalkAutomaton::new(&typed, &options);
    let required = typed.chars().any(crate::tokenizer::character_classifier::is_term_mark);
    let mut out = vec![typed];
    let mut add = |key: &[u8]| {
        if let Ok(term) = std::str::from_utf8(key) {
            if !out.iter().any(|known| known == term) {
                out.push(term.to_string());
            }
        }
    };
    for reader in searcher.segment_readers() {
        let inverted = reader.inverted_index(field)?;
        if required {
            let mut stream = inverted.terms().search(&automaton).into_stream()?;
            while stream.advance() {
                add(stream.key());
            }
        } else {
            // no typed mark: the walk reads every mark zero-width
            let mut stream = inverted.terms().search(crate::MarkFree::new(&automaton)).into_stream()?;
            while stream.advance() {
                add(stream.key());
            }
        }
    }
    Ok(out)
}

/// One line of a BM25 window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub line_id: u64,
    pub book_id: u64,
    pub position: u64,
    pub section_id: u64,
    pub bm25: Score,
}

/// What a BM25 window needs from the host on an index without
/// positions: the texts of these lines (a phrase of several words is scored
/// from the line text there, the user's decision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedTexts(pub Vec<u64>);

/// A BM25 top window over per-word spelling sets (ported from Otzaria's hybrid
/// lexical side, `semantic_exact_lexical_candidates`,
/// api/search_engine.rs, otzaria_search_engine 5babbce): its smart exact query
/// (`build_smart_exact_query`, `cross_line = false`) collected with
/// `TopDocs::with_limit(window).order_by_score()` over the whole index (the
/// book filter for its facets), so the best `window` lines by BM25 (ties in
/// doc order) and the count of every line the query matches.
///
/// The query: each word as the union of its forms' spellings
/// (`quote_expansion::spelling_terms` of each form the caller gives, e.g.
/// a host adds a divine-name placeholder's full spelling):
/// - one word: one term over its spellings (`SpellingsTermQuery`, doc
///   frequencies summed, `IndexRecordOption::Basic`: term frequency 1);
/// - several words: the exact phrase (slop 0) over each word's spellings, up
///   to 16 spelling combinations a union of phrases (their BM25s summed) with
///   the spellings sharing their doc frequency, more: one phrase over every
///   word's spellings (Otzaria's `RegexPhraseQuery`, scored with the first
///   spellings' weight).
///
/// On an index without positions a phrase is counted from the line texts
/// (the scanner's word positions, as the index has them): the lines holding
/// every word are returned in [`NeedTexts`] first, then scored from `texts`.
/// The phrases (several words) of Otzaria's exact query, as its `phrase_query_from_spellings`
/// builds them: each combination of the words' spellings (up to [`MAX_SPELLING_PHRASES`]; past
/// that one phrase over each word's spellings) with its BM25 weight, the words' IDFs summed over
/// each word's spellings' doc frequencies ([`GroupStatistics`]).
fn phrase_weights(
    searcher: &Searcher,
    field: Field,
    spellings_of: &[Vec<String>],
) -> Result<Vec<(Vec<Vec<String>>, Bm25Weight)>> {
    let groups: Vec<Vec<Term>> =
        spellings_of.iter().map(|s| s.iter().map(|t| Term::from_field_text(field, t)).collect()).collect();
    let stats = GroupStatistics { inner: searcher, groups: &groups };
    let mut phrases = Vec::new();
    let combinations = spellings_of
        .iter()
        .try_fold(1usize, |n, s| n.checked_mul(s.len()))
        .filter(|&n| n <= MAX_SPELLING_PHRASES);
    match combinations {
        Some(n) => {
            for pick in 0..n {
                let mut rest = pick;
                let mut slots = Vec::with_capacity(spellings_of.len());
                let mut terms = Vec::with_capacity(spellings_of.len());
                for s in spellings_of {
                    let t = &s[rest % s.len()];
                    rest /= s.len();
                    slots.push(vec![t.clone()]);
                    terms.push(Term::from_field_text(field, t));
                }
                phrases.push((slots, Bm25Weight::for_terms(&stats, &terms)?));
            }
        }
        None => {
            let terms: Vec<Term> = groups.iter().map(|g| g[0].clone()).collect();
            phrases.push((spellings_of.to_vec(), Bm25Weight::for_terms(&stats, &terms)?));
        }
    }
    Ok(phrases)
}

fn bm25_window(
    source: &Bm25Source,
    forms: &[Vec<String>],
    books: Option<&[u64]>,
    window: usize,
    texts: &HashMap<u64, String>,
    vocalized: Option<Vocalized>,
) -> Result<std::result::Result<(Vec<Candidate>, u64), NeedTexts>> {
    let searcher = &source.searcher()?;
    let (field, marked_terms, positions) = (source.field, source.marked_terms, source.positions);
    let forms: Vec<&Vec<String>> = forms.iter().filter(|f| f.first().is_some_and(|w| !w.is_empty())).collect();
    if forms.is_empty() || window == 0 {
        return Ok(Ok((Vec::new(), 0)));
    }
    let words = &forms;
    // each word's spellings: the typed word's, then its alternative's (spelling_terms)
    let mut spellings_of: Vec<Vec<String>> = Vec::with_capacity(words.len());
    let spell = |w: &str| match vocalized {
        Some(v) => vocalized_spellings(searcher, field, w, v),
        None => spellings(searcher, field, w, marked_terms),
    };
    for word in words {
        let mut s: Vec<String> = Vec::new();
        for form in word.iter() {
            for t in spell(form)? {
                if !s.contains(&t) {
                    s.push(t);
                }
            }
        }
        spellings_of.push(s);
    }
    let (single, phrases) = if words.len() == 1 {
        let groups: Vec<Vec<Term>> =
            spellings_of.iter().map(|s| s.iter().map(|t| Term::from_field_text(field, t)).collect()).collect();
        let stats = GroupStatistics { inner: searcher, groups: &groups };
        (Some(Bm25Weight::for_terms(&stats, &groups[0][..1])?), Vec::new())
    } else {
        (None, phrase_weights(searcher, field, &spellings_of)?)
    };
    let book_set: Option<std::collections::HashSet<u64>> = books.map(|b| b.iter().copied().collect());
    // (score, segment ord, doc, line, book, position, section): every match, then the top window
    let mut all: Vec<(Score, usize, DocId, u64, u64, u64, u64)> = Vec::new();
    let mut missing: Vec<u64> = Vec::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let alive = segment.alive_bitset();
        let fast = segment.fast_fields();
        let line_ids = crate::index::lines::fast_u64(segment, source.fields.line_id)?;
        let book_ids = fast.u64(searcher.schema().get_field_name(source.fields.book_id))?;
        let places = fast.u64(searcher.schema().get_field_name(source.fields.position))?;
        let sections = crate::index::lines::fast_u64_opt(segment, source.fields.section_id)?;
        let inverted = segment.inverted_index(field)?;
        let fieldnorms = segment.get_fieldnorms_reader(field)?;
        // vocalized: only the lines carrying a mark (Otzaria's textVocalized field holds those)
        let marked: Option<std::collections::HashSet<DocId>> = match vocalized {
            Some(v) => {
                let mut set = std::collections::HashSet::new();
                if let Some(mut p) = crate::search::snippets::from_positions::marked_postings(segment, v.marked)? {
                    let mut doc = p.doc();
                    while doc != tantivy::TERMINATED {
                        set.insert(doc);
                        doc = p.advance();
                    }
                }
                Some(set)
            }
            None => None,
        };
        let keep = |doc: DocId| -> Option<(u64, u64, u64, u64)> {
            if alive.is_some_and(|a| !a.is_alive(doc)) {
                return None;
            }
            if marked.as_ref().is_some_and(|m| !m.contains(&doc)) {
                return None;
            }
            let book = book_ids.first(doc).unwrap_or(0);
            if book_set.as_ref().is_some_and(|s| !s.contains(&book)) {
                return None;
            }
            Some((line_ids.first(doc).unwrap_or(0), book, places.first(doc).unwrap_or(0), sections.first(doc).unwrap_or(0)))
        };
        if let Some(bm25) = &single {
            let Some(mut union) = open_union(&inverted, field, &spellings_of[0], IndexRecordOption::Basic)? else {
                continue;
            };
            let mut doc = union.doc();
            while doc != tantivy::TERMINATED {
                if let Some((line, book, pos, sec)) = keep(doc) {
                    all.push((bm25.score(fieldnorms.fieldnorm_id(doc), 1), ord, doc, line, book, pos, sec));
                }
                doc = union.advance();
            }
            continue;
        }
        if positions {
            let mut sums: HashMap<DocId, Score> = HashMap::new();
            for (slots, bm25) in &phrases {
                let Some(Part::Phrase { mut scorer, .. }) = phrase_part(segment, &inverted, field, slots, Some(bm25.clone()), 0, None)? else {
                    continue;
                };
                let mut doc = scorer.doc();
                while doc != tantivy::TERMINATED {
                    *sums.entry(doc).or_insert(0.0) += tantivy::query::Scorer::score(scorer.as_mut());
                    doc = scorer.advance();
                }
            }
            for (doc, score) in sums {
                if let Some((line, book, pos, sec)) = keep(doc) {
                    all.push((score, ord, doc, line, book, pos, sec));
                }
            }
            continue;
        }
        // no positions: the lines holding every word, the phrase counted from their texts
        let mut unions = Vec::with_capacity(spellings_of.len());
        for s in &spellings_of {
            match open_union(&inverted, field, s, IndexRecordOption::Basic)? {
                Some(u) => unions.push(u),
                None => {
                    unions.clear();
                    break;
                }
            }
        }
        if unions.is_empty() {
            continue;
        }
        let mut doc = unions[0].doc();
        while doc != tantivy::TERMINATED {
            let mut target = doc;
            let mut agreed = true;
            for u in unions.iter_mut().skip(1) {
                let d = u.seek(target);
                if d != target {
                    target = d;
                    agreed = false;
                    break;
                }
            }
            if !agreed {
                if target == tantivy::TERMINATED {
                    break;
                }
                doc = unions[0].seek(target);
                continue;
            }
            if let Some((line, book, pos, sec)) = keep(doc) {
                match texts.get(&line) {
                    None => missing.push(line),
                    Some(text) => {
                        let counts = phrase_counts(text, &phrases, marked_terms, source.fields.text_parts);
                        let score: Score = phrases
                            .iter()
                            .zip(&counts)
                            .filter(|(_, &n)| n > 0)
                            .map(|((_, bm25), &n)| bm25.score(fieldnorms.fieldnorm_id(doc), n))
                            .sum();
                        if counts.iter().any(|&n| n > 0) {
                            all.push((score, ord, doc, line, book, pos, sec));
                        }
                    }
                }
            }
            doc = unions[0].advance();
        }
    }
    if !missing.is_empty() {
        missing.sort_unstable();
        missing.dedup();
        return Ok(Err(NeedTexts(missing)));
    }
    let total = all.len() as u64;
    // TopDocs order_by_score: the higher score first, ties in doc order (a
    // total order); only the window is sorted, the rest is cut unsorted
    let by_score = |a: &(Score, usize, DocId, u64, u64, u64, u64), b: &(Score, usize, DocId, u64, u64, u64, u64)| {
        b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2)))
    };
    if window < all.len() {
        if window > 0 {
            all.select_nth_unstable_by(window - 1, by_score);
        }
        all.truncate(window);
    }
    all.sort_unstable_by(by_score);
    Ok(Ok((
        all.into_iter()
            .map(|(bm25, _, _, line_id, book_id, position, section_id)| Candidate { line_id, book_id, position, section_id, bm25 })
            .collect(),
        total,
    )))
}

/// Per phrase (its slots: the allowed terms of each word), how many times it
/// occurs adjacent in `text` (the scanner's word positions, the terms as the
/// index has them): tantivy's phrase frequency, read from the text.
fn phrase_counts(text: &str, phrases: &[(Vec<Vec<String>>, Bm25Weight)], marked_terms: bool, parts: bool) -> Vec<u32> {
    // position -> the terms there (a paired reading puts two at one position)
    let mut at: Vec<Vec<String>> = Vec::new();
    crate::tokenizer::html_tokenizer::scan_parts(text, marked_terms, parts, |w, span| {
        if at.len() <= span.position {
            at.resize(span.position + 1, Vec::new());
        }
        if span.term_bytes < crate::tokenizer::character_classifier::MAX_TERM_BYTES {
            at[span.position].push(w.to_string());
        }
    });
    phrases
        .iter()
        .map(|(slots, _)| {
            let k = slots.len();
            if at.len() < k {
                return 0;
            }
            (0..=at.len() - k)
                .filter(|&p| slots.iter().enumerate().all(|(i, allowed)| at[p + i].iter().any(|t| allowed.contains(t))))
                .count() as u32
        })
        .collect()
}

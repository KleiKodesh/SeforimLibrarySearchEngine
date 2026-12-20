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

use crate::search::{CancelToken, GroupSpec, PlacedHit};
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
const TIER_BOOSTS: [Score; 4] = [1000.0, 100.0, 10.0, 1.0];
/// Otzaria's `FUZZY_BOOST_EXACT`: the constant floor of an exact fuzzy-mode hit.
const FUZZY_BOOST_EXACT: Score = 1000.0;
/// Otzaria's `FUZZY_BOOST_EXACT_REL`: the BM25 add-on of the exact word.
const FUZZY_BOOST_EXACT_REL: Score = 1.0;
/// Otzaria's `FUZZY_BOOST_LEXICAL`: a dictionary form (its lexical fuzzy query).
const FUZZY_BOOST_LEXICAL: Score = 30.0;
/// Otzaria's `FUZZY_BOOST_FUZZY`: an edit-distance match.
const FUZZY_BOOST_FUZZY: Score = 1.0;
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
        }
    }
}

/// Sorts `hits` (any order) by catalog position, or by `generations`
/// (`(book_id, generation_order)`; a later pair for the same book wins)
/// then catalog position.
pub(crate) fn sort_hits<T>(
    hits: &mut [T],
    hit: impl Fn(&T) -> &PlacedHit,
    order: ResultsOrder,
    generations: &[(u64, u32)],
) {
    match order {
        ResultsOrder::Generation => sort_by_generation(hits, hit, generations),
        _ => hits.sort_unstable_by_key(|h| hit(h).position),
    }
}

/// Generation order without a per-hit sort: the hits are put in catalog
/// order (usually already), cut into runs of one book (a book is one
/// contiguous position range in a catalog-sorted index), and the runs are
/// stably ordered by their book's rank. Equal to sorting by
/// `(rank, position)`: runs of one rank keep catalog order.
fn sort_by_generation<T>(
    hits: &mut [T],
    hit: impl Fn(&T) -> &PlacedHit,
    generations: &[(u64, u32)],
) {
    if !hits.windows(2).all(|w| hit(&w[0]).position <= hit(&w[1]).position) {
        hits.sort_unstable_by_key(|h| hit(h).position);
    }
    let rank: HashMap<u64, u32> = generations.iter().copied().collect();
    // (rank, start, end) per run of one book, in catalog order
    let mut runs: Vec<(u64, usize, usize)> = Vec::new();
    let mut start = 0;
    for i in 1..=hits.len() {
        if i == hits.len() || hit(&hits[i]).book_id != hit(&hits[start]).book_id {
            let b = hit(&hits[start]).book_id;
            runs.push((rank.get(&b).map_or(u64::MAX, |&g| u64::from(g)), start, i));
            start = i;
        }
    }
    if runs.windows(2).all(|w| w[0].0 <= w[1].0) {
        return;
    }
    runs.sort_by_key(|r| r.0); // stable: equal ranks keep catalog order
    // dest[old index] = new index, then apply the permutation in place
    let mut dest = vec![0usize; hits.len()];
    let mut next = 0;
    for &(_, s, e) in &runs {
        for (k, d) in dest[s..e].iter_mut().enumerate() {
            *d = next + k;
        }
        next += e - s;
    }
    for i in 0..hits.len() {
        while dest[i] != i {
            let j = dest[i];
            hits.swap(i, j);
            dest.swap(i, j);
        }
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
        proximity: Option<&hebrew_fts::Proximity>,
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
            (Some(hebrew_fts::Proximity::Ordered { gaps }), _) => Shape::Phrase { slop: sum(gaps) },
            (Some(hebrew_fts::Proximity::AnyOrder { .. }), _) => Shape::AnyOrder,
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
    // a distance-0 word's quote-free form (see options.rs `group`)
    let quote_free_twin = |w: &str| {
        alternatives.iter().any(|b| {
            matches!(b, GroupSpec::Fuzzy { word, distance: 0, .. } if crate::options::quote_free_word(word).as_deref() == Some(w))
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
        GroupSpec::Wildcard { pattern, .. } | GroupSpec::Regex { pattern } => out.push(pattern.clone()),
        GroupSpec::Substring { fragment } => out.push(fragment.clone()),
        GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| roots(a, out)),
        GroupSpec::Unmarked { group } | GroupSpec::Capped { group, .. } => roots(group, out),
        // a dictionary form is no typed word
        GroupSpec::Lexical { .. } => {}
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
pub(crate) fn match_tier(term: &str, roots: &[String]) -> u8 {
    // quotes and marks dropped: on an index that keeps marks a vocalized
    // term tiers as its letters (the mark-stripped index's term)
    fn unquoted(s: &str) -> String {
        s.chars()
            .filter(|&c| !matches!(c, '\'' | '"') && !hebrew_fts::chars::is_term_mark(c))
            .collect()
    }
    fn skeleton(s: &str) -> String {
        s.chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\u{05D5}' | '\u{05D9}'))
            .map(|c| base_form_of_final(c).unwrap_or(c))
            .collect()
    }
    let roots: Vec<String> = roots.iter().map(|r| unquoted(r)).filter(|r| !r.is_empty()).collect();
    let term = unquoted(term);
    if roots.contains(&term) {
        return 0;
    }
    let inside = |root: &str| {
        let Some(last) = root.chars().last() else {
            return false;
        };
        let head = &root[..root.len() - last.len_utf8()];
        let stems: Vec<String> = match (base_form_of_final(last), last) {
            (Some(base), _) => vec![format!("{head}{base}")],
            (None, '\u{05D4}') => vec![format!("{head}\u{05EA}"), format!("{head}\u{05D5}\u{05EA}")],
            _ => Vec::new(),
        };
        term.contains(root) || stems.iter().any(|stem| term.contains(stem.as_str()))
    };
    if roots.iter().any(|r| inside(r)) {
        return 1;
    }
    let term_skeleton = skeleton(&term);
    if roots.iter().any(|r| {
        let root = skeleton(r);
        !root.is_empty() && term_skeleton.contains(&root)
    }) {
        return 2;
    }
    3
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
    let automaton = hebrew_fts::quote_free::QuoteFree::new(hebrew_fts::SetAutomaton::from_strings([word]), !quoted);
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
            let marks_free = hebrew_fts::MarkFree::new(&automaton);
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
    Const { union: TermUnion, boost: Score },
    /// Fuzzy mode's exact word: floor + BM25 over the spellings' summed frequencies.
    Exact { union: TermUnion, bm25: Bm25Weight, fieldnorms: tantivy::fieldnorm::FieldNormReader, floor: Score, factor: Score },
    /// Plain BM25 of a term union (term frequency 1, as a `Basic` term query).
    Bm25 { union: TermUnion, bm25: Bm25Weight, fieldnorms: tantivy::fieldnorm::FieldNormReader },
    /// Phrase BM25 (`similarity` Some) or a constant when it exists.
    Phrase { scorer: Box<PhraseScorer<TermUnion>>, constant: Option<Score> },
    /// The union count when every union holds the doc (Otzaria's all-required
    /// const-1 words), else 0.
    AllOf { unions: Vec<TermUnion> },
    /// Any order: slot count + 1 / (1 + tightest span).
    Span { unions: Vec<TermUnion>, positions: Vec<Vec<u32>> },
}

impl Part {
    /// `(tier, rest)`: the constant boosts (Otzaria's tiers, floors and
    /// counts) and the BM25 / span-bonus part.
    fn score(&mut self, doc: DocId) -> (Score, Score) {
        match self {
            Part::Const { union, boost } => {
                if holds(union, doc) {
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
                if !holds(union, doc) {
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
                    all &= holds(u, doc);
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
    let field = plan.field;
    // Per-search, segment-independent pieces: the tiers and the weights.
    let mut main = match &plan.main {
        Some(m) => Some(MainWeights::new(searcher, plan, m)?),
        None => None,
    };
    // the adjacency boost left to the caller's texts
    let text_phrase = if plan.phrase_from_texts { main.as_mut().and_then(|w| w.fuzzy_phrase.take()) } else { None };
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
        // the walks ran while building the scorers above
        if cancel.is_some_and(|t| t.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        let mut phrase_parts: Vec<Vec<Part>> = Vec::with_capacity(plan.phrases.len());
        for ((_, terms), weight) in plan.phrases.iter().zip(&phrase_weights) {
            phrase_parts.push(match weight {
                None => {
                    // one word: 1; several words anywhere: 1 per word, all required
                    let mut unions = Vec::with_capacity(terms.len());
                    for t in terms {
                        match open_union(&inverted, field, t, IndexRecordOption::Basic)? {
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
        }
        start = end;
    }
    Ok((out, text_phrase))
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
    hebrew_fts::scanner::scan_with(text, marked_terms, |w, span| {
        if span.term_bytes < hebrew_fts::chars::MAX_TERM_BYTES {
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
struct MainWeights {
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
                let mut q = hebrew_fts::HebrewFuzzyQuery::new(field, f.word, 0);
                q.set_ignore_quotes(f.ignore_quotes);
                q.set_quote_free_terms(!f.exact_quotes);
                q.set_marked_terms(plan.marked_terms);
                let dfa = q.automaton();
                let fuzzy_terms = m.terms[i]
                    .iter()
                    .filter(|t| matches!(dfa.distance(t.as_bytes()), hebrew_fts::fuzzy::Distance::Exact(0)))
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
                let mut q = hebrew_fts::HebrewFuzzyQuery::new(field, f.word, f.distance);
                q.set_ignore_quotes(f.ignore_quotes);
                q.set_quote_free_terms(!f.exact_quotes);
                q.set_marked_terms(plan.marked_terms);
                let dfa = q.automaton();
                m.terms[i]
                    .iter()
                    .filter(|t| matches!(dfa.distance(t.as_bytes()), hebrew_fts::fuzzy::Distance::Exact(_)))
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
                } else if ranked {
                    let mut r = Vec::new();
                    roots(m.slots[0], &mut r);
                    let mut tiers: [Vec<String>; 4] = Default::default();
                    for t in &m.terms[0] {
                        tiers[usize::from(match_tier(t, &r))].push(t.clone());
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
                    for g in &m.slots {
                        words.push(spellings(searcher, field, &first_root(g), plan.marked_terms)?);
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
            if let Some(union) = open_union(inverted, field, terms, basic)? {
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
                if let Some(union) = open_union(inverted, field, spellings, IndexRecordOption::Basic)? {
                    parts.push(Part::Bm25 { union, bm25: bm25.clone(), fieldnorms: fieldnorms.clone() });
                }
            }
            Ok(())
        };
        match m.shape {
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
                        match open_union(inverted, field, t, IndexRecordOption::Basic)? {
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
                    match open_union(inverted, field, t, IndexRecordOption::Basic)? {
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
    cancel: Option<&CancelToken>,
) -> Result<Vec<Score>> {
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
    let mut out = vec![0.0; keys.len()];
    if slots.is_empty() {
        return Ok(out);
    }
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
                        sum += bm25.score(fieldnorms.fieldnorm_id(doc), u.term_freq().max(1));
                    }
                }
            }
            out[i + k] = sum;
        }
        i = end;
    }
    Ok(out)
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
    reader: crate::index::SharedReader,
    user: Vec<crate::index::SharedReader>,
    field: Field,
    fields: crate::index::LineFields,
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
        let values = crate::index::column_values_in(&searcher, self.fields.line_id, field, lines)?;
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
        let values = crate::index::column_values_in(&searcher, self.fields.line_id, field, lines)?;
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
    use hebrew_fts::walk::{required_marks_form, HebrewWalkAutomaton, WalkOptions};
    let typed = required_marks_form(word, v.match_nikud, v.match_teamim);
    let options = WalkOptions { match_nikud: v.match_nikud, match_teamim: v.match_teamim, marked_terms: true, ..Default::default() };
    let automaton = HebrewWalkAutomaton::new(&typed, &options);
    let required = typed.chars().any(hebrew_fts::chars::is_term_mark);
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
            let mut stream = inverted.terms().search(hebrew_fts::MarkFree::new(&automaton)).into_stream()?;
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
    let groups: Vec<Vec<Term>> =
        spellings_of.iter().map(|s| s.iter().map(|t| Term::from_field_text(field, t)).collect()).collect();
    let stats = GroupStatistics { inner: searcher, groups: &groups };
    // the phrases (several words): the spelling combinations and their weights
    let mut phrases: Vec<(Vec<Vec<String>>, Bm25Weight)> = Vec::new();
    let single = if words.len() == 1 {
        Some(Bm25Weight::for_terms(&stats, &groups[0][..1])?)
    } else {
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
                    for s in &spellings_of {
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
                phrases.push((spellings_of.clone(), Bm25Weight::for_terms(&stats, &terms)?));
            }
        }
        None
    };
    let book_set: Option<std::collections::HashSet<u64>> = books.map(|b| b.iter().copied().collect());
    // (score, segment ord, doc, line, book, position, section): every match, then the top window
    let mut all: Vec<(Score, usize, DocId, u64, u64, u64, u64)> = Vec::new();
    let mut missing: Vec<u64> = Vec::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let alive = segment.alive_bitset();
        let fast = segment.fast_fields();
        let line_ids = crate::index::fast_u64(segment, source.fields.line_id)?;
        let book_ids = fast.u64(searcher.schema().get_field_name(source.fields.book_id))?;
        let places = fast.u64(searcher.schema().get_field_name(source.fields.position))?;
        let sections = crate::index::fast_u64_opt(segment, source.fields.section_id)?;
        let inverted = segment.inverted_index(field)?;
        let fieldnorms = segment.get_fieldnorms_reader(field)?;
        // vocalized: only the lines carrying a mark (Otzaria's textVocalized field holds those)
        let marked: Option<std::collections::HashSet<DocId>> = match vocalized {
            Some(v) => {
                let mut set = std::collections::HashSet::new();
                if let Some(mut p) = crate::positioned::marked_postings(segment, v.marked)? {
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
                        let counts = phrase_counts(text, &phrases, marked_terms);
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
    // TopDocs order_by_score: the higher score first, ties in doc order
    all.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    all.truncate(window);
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
fn phrase_counts(text: &str, phrases: &[(Vec<Vec<String>>, Bm25Weight)], marked_terms: bool) -> Vec<u32> {
    // position -> the terms there (a paired reading puts two at one position)
    let mut at: Vec<Vec<String>> = Vec::new();
    hebrew_fts::scanner::scan_with(text, marked_terms, |w, span| {
        if at.len() <= span.position {
            at.resize(span.position + 1, Vec::new());
        }
        if span.term_bytes < hebrew_fts::chars::MAX_TERM_BYTES {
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

#[cfg(test)]
mod tests {

    #[test]
    fn generation_order_equals_the_old_sort() {
        // books 1..=6 in runs (book 3 split in two runs), ranks with ties and
        // books without a rank; hits given out of catalog order
        let mut hits = Vec::new();
        let books = [1u64, 1, 2, 3, 3, 5, 4, 4, 3, 6, 6, 2, 1];
        for (p, &b) in books.iter().enumerate() {
            hits.push(PlacedHit { position: p as u64 * 3, line_id: p as u64, book_id: b, next_line_id: None });
        }
        hits.reverse();
        hits.swap(2, 7);
        let gens = [(1u64, 5u32), (2, 1), (3, 5), (4, 0), (4, 2)];
        let rank: HashMap<u64, u32> = gens.iter().copied().collect();
        let mut old = hits.clone();
        old.sort_unstable_by_key(|h| (rank.get(&h.book_id).map_or(u64::MAX, |&g| u64::from(g)), h.position));
        let mut new = hits.clone();
        sort_hits(&mut new, |h| h, ResultsOrder::Generation, &gens);
        let key = |v: &[PlacedHit]| v.iter().map(|h| h.position).collect::<Vec<_>>();
        assert_eq!(key(&new), key(&old));
        let mut empty: Vec<PlacedHit> = Vec::new();
        sort_hits(&mut empty, |h| h, ResultsOrder::Generation, &gens);
    }
    use super::*;

    #[test]
    fn match_tiers_as_otzaria() {
        // Otzaria's own test (`match_tiers_order_exact_affix_spelling_typo`), its words escaped.
        let roots = vec!["\u{05EA}\u{05D5}\u{05E8}\u{05D4}".to_string(), "\u{05E1}\u{05E4}\u{05E8}".to_string()];
        for (term, tier) in [
            ("\u{05EA}\u{05D5}\u{05E8}\u{05D4}", 0),
            ("\u{05E1}\u{05E4}\u{05E8}", 0),
            ("\u{05D5}\u{05D1}\u{05EA}\u{05D5}\u{05E8}\u{05D4}", 1),
            ("\u{05EA}\u{05D5}\u{05E8}\u{05EA}\u{05D5}", 1),
            ("\u{05EA}\u{05D5}\u{05E8}\u{05D5}\u{05EA}", 1),
            ("\u{05E1}\u{05E4}\u{05E8}\u{05D9}\u{05DD}", 1),
            ("\u{05EA}\u{05D5}\u{05E8}\u{05D9}\u{05D4}", 2),
            ("\u{05D5}\u{05D1}\u{05EA}\u{05D5}\u{05E8}\u{05D9}\u{05D4}", 2),
            ("\u{05E1}\u{05D5}\u{05E4}\u{05E8}", 2),
            ("\u{05EA}\u{05D5}\u{05D3}\u{05D4}", 3),
            ("\u{05E1}\u{05E4}\u{05D8}", 3),
        ] {
            assert_eq!(match_tier(term, &roots), tier, "{}", term.escape_unicode());
        }
        let roots = vec!["\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}".to_string(), "\u{05DE}\u{05DC}\u{05DA}".to_string()];
        assert_eq!(match_tier("\u{05E8}\u{05DE}\u{05D1}\u{05DD}", &roots), 0);
        assert_eq!(match_tier("\u{05DC}\u{05D4}\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}", &roots), 1);
        assert_eq!(match_tier("\u{05DE}\u{05DC}\u{05DB}\u{05D9}\u{05DD}", &roots), 1);
    }

    use crate::search::{ProximitySpec, SearchRequest, WalkOptionsSpec};
    use crate::{IndexOptions, LineDoc, LineIndex, SearchOptions};

    // words (escaped: no Hebrew in the sources' test output)
    const A: &str = "\u{05D1}\u{05D9}\u{05EA}";
    const B: &str = "\u{05D4}\u{05DE}\u{05E7}\u{05D3}\u{05E9}";
    const C: &str = "\u{05D0}\u{05D1}\u{05D2}";
    const D: &str = "\u{05D3}\u{05D4}\u{05D5}";
    const E: &str = "\u{05D6}\u{05D7}\u{05D8}";
    const X: &str = "\u{05DB}\u{05DC}\u{05DD}";
    const Y: &str = "\u{05E0}\u{05E1}\u{05E2}";

    fn build(options: IndexOptions, texts: &[(u64, &str)]) -> (tempfile::TempDir, LineIndex) {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), options).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for (i, (book, text)) in texts.iter().enumerate() {
            w.add(&LineDoc { line_id: 100 + i as u64, position: i as u64, book_id: *book, text: (*text).into(), scope_key: None, no_cross: false, extra: Vec::new() })
                .unwrap();
        }
        w.commit(None).unwrap();
        (dir, index)
    }

    fn word(w: &str) -> GroupSpec {
        GroupSpec::Word { word: w.into(), options: WalkOptionsSpec::default() }
    }

    fn ids(r: &crate::SearchResult) -> Vec<u64> {
        r.hits.iter().map(|h| h.line_id - 100).collect()
    }

    fn relevance(groups: Vec<GroupSpec>) -> SearchRequest {
        SearchRequest { groups, order: ResultsOrder::Relevance, ..Default::default() }
    }

    /// tantivy's own phrase scores (BM25 over the phrase count) for these
    /// exact words: the parity reference for the phrase shape.
    fn tantivy_phrase_scores(index: &LineIndex, words: &[&str], slop: u32) -> Vec<Score> {
        let field = index.fields.text;
        let terms: Vec<Term> = words.iter().map(|w| Term::from_field_text(field, w)).collect();
        let mut q = tantivy::query::PhraseQuery::new(terms);
        q.set_slop(slop);
        let searcher = index.index.reader().unwrap().searcher();
        let top = searcher.search(&q, &tantivy::collector::TopDocs::with_limit(100).order_by_score()).unwrap();
        top.into_iter().map(|(s, _)| s).collect()
    }

    #[test]
    fn catalog_is_the_default_and_scores_nothing() {
        let (_d, index) = build(IndexOptions::default(), &[(1, A), (1, A)]);
        let r = index.search(&SearchRequest { groups: vec![word(A)], ..Default::default() }).unwrap();
        assert_eq!(ids(&r), vec![0, 1]);
        assert!(r.scores().is_none());
    }

    #[test]
    fn generation_order_by_book_then_catalog() {
        let (_d, index) = build(IndexOptions::default(), &[(1, A), (2, A), (3, A), (1, A), (3, A)]);
        let r = index
            .search(&SearchRequest {
                groups: vec![word(A)],
                order: ResultsOrder::Generation,
                // book 3 first, then book 1; book 2 has no generation: last
                book_generations: vec![(1, 7), (3, 2)],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ids(&r), vec![2, 4, 0, 3, 1]);
        assert!(r.scores().is_none());
    }

    #[test]
    fn base_books_first_within_a_tier_never_across() {
        let rs = |tier: Score, rest: Score| RankScore { tier, rest, cross_line: false };
        let hit = |position: u64, book_id: u64| PlacedHit { position, line_id: position, book_id, next_line_id: None };
        // (position, book, tier, rest); book 9 is the base book
        let rows = [
            (0, 1, 100.0, 0.0),
            (1, 1, 1000.0, 5.0), // higher BM25, not base
            (2, 9, 1000.0, 1.0), // base, lower BM25
            (3, 9, 100.0, 0.0),
            (4, 1, 1000.0, 5.0),
            (5, 9, 1000.0, 3.0),
            (6, 2, 1000.0, 9.0),
            (7, 9, 10.0, 50.0), // base never crosses up a tier
        ];
        let hits: Vec<PlacedHit> = rows.iter().map(|r| hit(r.0, r.1)).collect();
        let scores = rows.iter().map(|r| rs(r.2, r.3)).collect();
        let (sorted, totals) = sort_by_score(hits.clone(), scores, |h| h, &[9]);
        let order: Vec<u64> = sorted.iter().map(|h| h.position).collect();
        assert_eq!(order, vec![5, 2, 6, 1, 4, 3, 0, 7]);
        assert_eq!(totals[0], 1003.0);
        // no base set: tier, then BM25, then catalog
        let scores = rows.iter().map(|r| rs(r.2, r.3)).collect();
        let (sorted, _) = sort_by_score(hits, scores, |h| h, &[]);
        let order: Vec<u64> = sorted.iter().map(|h| h.position).collect();
        assert_eq!(order, vec![6, 1, 4, 5, 2, 0, 3, 7]);
    }

    #[test]
    fn base_books_through_the_search() {
        // book 1 holds the typed form twice (tier 1000), book 2 (base) once
        let (_d, index) = build(IndexOptions::default(), &[(1, A), (2, A), (1, A)]);
        let r = index.search(&SearchRequest { base_books: vec![2], ..relevance(vec![word(A)]) }).unwrap();
        assert_eq!(ids(&r), vec![1, 0, 2]);
    }

    #[test]
    fn single_word_tiers() {
        // mitzvot: the typed form, with a vav prefix, its ktiv male form
        let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
        let prefixed = "\u{05D5}\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
        let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
        let (_d, index) = build(
            IndexOptions::default(),
            &[(1, male), (1, prefixed), (1, typed), (1, &format!("{typed} {prefixed}")), (1, C)],
        );
        let g = GroupSpec::Word {
            word: typed.into(),
            options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
        };
        let r = index.search(&relevance(vec![g])).unwrap();
        assert_eq!(ids(&r), vec![3, 2, 1, 0]);
        assert_eq!(r.scores().unwrap(), &[1100.0, 1000.0, 100.0, 10.0]);

        // the cancellable collection keeps the doc ids too: same order, same scores
        let g = GroupSpec::Word {
            word: typed.into(),
            options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
        };
        let token = crate::search::CancelToken::new();
        let r = index.search_cancellable(&relevance(vec![g]), Some(token)).unwrap();
        assert_eq!(ids(&r), vec![3, 2, 1, 0]);
        assert_eq!(r.scores().unwrap(), &[1100.0, 1000.0, 100.0, 10.0]);

        // on an index without positions the tiers are the same
        let (_d2, flat) = build(
            IndexOptions { positions: false, keep_marks: false },
            &[(1, male), (1, prefixed), (1, typed)],
        );
        let g = GroupSpec::Word {
            word: typed.into(),
            options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
        };
        let r = flat.search(&relevance(vec![g])).unwrap();
        assert_eq!(ids(&r), vec![2, 1, 0]);
    }

    #[test]
    fn relevance_params_default_and_changed() {
        assert_eq!(RelevanceParams::default().resolve().tiers, TIER_BOOSTS);
        let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
        let prefixed = "\u{05D5}\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
        let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
        let (_d, index) = build(
            IndexOptions::default(),
            &[(1, male), (1, prefixed), (1, typed), (1, &format!("{typed} {prefixed}")), (1, C)],
        );
        let g = || GroupSpec::Word {
            word: typed.into(),
            options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
        };
        // explicit defaults: identical to unset
        let unset = index.search(&relevance(vec![g()])).unwrap();
        let params = RelevanceParams {
            tier_boosts: Some(TIER_BOOSTS),
            fuzzy_exact: Some(FUZZY_BOOST_EXACT),
            fuzzy_exact_bm25: Some(FUZZY_BOOST_EXACT_REL),
            fuzzy_lexical: Some(FUZZY_BOOST_LEXICAL),
            fuzzy_edit: Some(FUZZY_BOOST_FUZZY),
            fuzzy_phrase: Some(FUZZY_BOOST_PHRASE),
        };
        let same = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![g()]) }).unwrap();
        assert_eq!(ids(&same), ids(&unset));
        assert_eq!(same.scores(), unset.scores());
        // the spelling variant above the typed form
        let params = RelevanceParams { tier_boosts: Some([10.0, 100.0, 1000.0, 1.0]), ..Default::default() };
        let r = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![g()]) }).unwrap();
        assert_eq!(ids(&r), vec![0, 3, 1, 2]);
        assert_eq!(r.scores().unwrap(), &[1000.0, 110.0, 100.0, 10.0]);
        // through the JSON options
        let o: SearchOptions = serde_json::from_str(
            r#"{"terms":[{"text":"x"}],"order":"relevance","relevance_params":{"tier_boosts":[1,2,3,4],"fuzzy_lexical":5}}"#,
        )
        .unwrap();
        let b = o.to_request(false).unwrap().relevance_params.resolve();
        assert_eq!((b.tiers, b.fuzzy_lexical, b.fuzzy_exact), ([1.0, 2.0, 3.0, 4.0], 5.0, FUZZY_BOOST_EXACT));
    }

    #[test]
    fn fuzzy_params_change_the_floors() {
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let near = "\u{05E9}\u{05DC}\u{05DD}";
        let (_d, index) = build(IndexOptions::default(), &[(1, near), (1, &format!("{shalom} {C}")), (1, C)]);
        let fuzzy = || GroupSpec::Fuzzy { word: shalom.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
        let r = index.search(&relevance(vec![fuzzy()])).unwrap();
        assert_eq!(ids(&r), vec![1, 0]);
        // the edit match above the exact word's floor + BM25
        let params = RelevanceParams { fuzzy_exact: Some(0.0), fuzzy_exact_bm25: Some(0.0), fuzzy_edit: Some(50.0), ..Default::default() };
        let r = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![fuzzy()]) }).unwrap();
        assert_eq!(ids(&r), vec![0, 1]);
    }

    #[test]
    fn ordered_phrase_is_tantivys_bm25() {
        let texts = [
            (1, format!("{A} {B} {C} {D} {E} {C}")), // once, long line
            (1, format!("{A} {B}")),                 // once, short line
            (1, format!("{A} {B} {C} {A} {B}")),     // twice
            (1, format!("{A} {C} {B}")),             // one word between
        ];
        let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let (_d, index) = build(IndexOptions::default(), &texts);
        for gap in [0u32, 1] {
            let mut req = relevance(vec![word(A), word(B)]);
            req.proximity = Some(ProximitySpec::Ordered { gaps: vec![gap] });
            let r = index.search(&req).unwrap();
            let expected = tantivy_phrase_scores(&index, &[A, B], gap);
            assert_eq!(r.scores().unwrap(), expected.as_slice(), "gap {gap}");
            if gap == 0 {
                assert_eq!(ids(&r), vec![2, 1, 0]);
            } else {
                assert_eq!(ids(&r).len(), 4);
            }
        }
        // per-pair `gaps` (span query) scores the same way
        let mut req = relevance(vec![word(A), word(B)]);
        req.gaps = Some(vec![0]);
        req.require_ordered = true;
        let r = index.search(&req).unwrap();
        assert_eq!(r.scores().unwrap(), tantivy_phrase_scores(&index, &[A, B], 0).as_slice());
    }

    #[test]
    fn any_order_counts_words_plus_span_bonus() {
        let texts = [format!("{B} {C} {A}"), format!("{A} {B}"), format!("{B} {A}"), format!("{A} {C} {D} {E} {B}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d, index) = build(IndexOptions::default(), &texts);
        let mut req = relevance(vec![word(A), word(B)]);
        req.proximity = Some(ProximitySpec::AnyOrder { distance: 2 });
        let r = index.search(&req).unwrap();
        // span 1 (ties in catalog order), then span 2; span 4 is outside the window
        assert_eq!(ids(&r), vec![1, 2, 0]);
        assert_eq!(r.scores().unwrap(), &[2.0 + 1.0 / 2.0, 2.0 + 1.0 / 2.0, 2.0 + 1.0 / 3.0]);
    }

    #[test]
    fn words_anywhere_and_partial_count_the_words() {
        let texts = [format!("{A} {C}"), format!("{A} {B} {C}"), format!("{B} {D}"), format!("{C} {A} {B}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d, index) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
        // all words, anywhere: every hit scores 2, catalog order
        let r = index.search(&relevance(vec![word(A), word(B)])).unwrap();
        assert_eq!(ids(&r), vec![1, 3]);
        assert_eq!(r.scores().unwrap(), &[2.0, 2.0]);
        // any word of three: the lines holding more words first
        let mut req = relevance(vec![word(A), word(B), word(D)]);
        req.min_groups = Some(1);
        let r = index.search(&req).unwrap();
        assert_eq!(ids(&r), vec![1, 2, 3, 0]);
        assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0, 1.0]);
    }

    #[test]
    fn fuzzy_exact_floor_plus_bm25() {
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let near = "\u{05E9}\u{05DC}\u{05DD}"; // one deletion
        let (_d, index) = build(IndexOptions::default(), &[(1, near), (1, &format!("{shalom} {C}")), (1, C)]);
        let fuzzy = GroupSpec::Fuzzy { word: shalom.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
        let r = index.search(&relevance(vec![fuzzy])).unwrap();
        assert_eq!(ids(&r), vec![1, 0]);
        // tantivy's TermQuery BM25 for the exact word, as Otzaria's exact clause
        let searcher = index.index.reader().unwrap().searcher();
        let tq = tantivy::query::TermQuery::new(
            Term::from_field_text(index.fields.text, shalom),
            IndexRecordOption::WithFreqs,
        );
        let top = searcher.search(&tq, &tantivy::collector::TopDocs::with_limit(1).order_by_score()).unwrap();
        let s = r.scores().unwrap();
        assert_eq!(s[0], 1000.0 + top[0].0 + 1.0);
        assert_eq!(s[1], 1.0);

        // two fuzzy words, adjacent within one word: + 2000
        let texts = [format!("{shalom} {C} {D} {A}"), format!("{shalom} {C} {A}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d2, index) = build(IndexOptions::default(), &texts);
        let f = |w: &str| GroupSpec::Fuzzy { word: w.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
        let r = index.search(&relevance(vec![f(shalom), f(A)])).unwrap();
        assert_eq!(ids(&r), vec![1, 0]);
        let s = r.scores().unwrap();
        assert!(s[0] > 4000.0 && s[0] - s[1] > 1999.0, "{s:?}");
    }

    #[test]
    fn phrase_alternative_adds_only_to_its_own_hits() {
        let texts = [format!("{X} {Y}"), format!("{X} {A} {B}"), format!("{C} {A} {B}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d, index) = build(IndexOptions::default(), &texts);
        // main query a phrase: each alternative is a phrase BM25 too
        let mut req = relevance(vec![word(X), word(Y)]);
        req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
        req.phrase_alternatives = vec![vec![word(A), word(B)]];
        let r = index.search(&req).unwrap();
        let s = r.scores().unwrap().to_vec();
        let main = tantivy_phrase_scores(&index, &[X, Y], 0);
        let phrase = tantivy_phrase_scores(&index, &[A, B], 0);
        let by_id: std::collections::HashMap<u64, Score> = ids(&r).into_iter().zip(s).collect();
        assert_eq!(by_id[&0], main[0]);
        assert_eq!(by_id[&1], phrase[0]);
        assert_eq!(by_id[&2], phrase[1]);

        // main query words anywhere (paragraph scope): the alternative is a
        // word count; line 1 holds X but not the main query, so only the
        // alternative's 2 (the main query's part would have added 1)
        let mut req = relevance(vec![word(X), word(Y)]);
        req.phrase_alternatives = vec![vec![word(A), word(B)]];
        let r = index.search(&req).unwrap();
        assert_eq!(ids(&r), vec![0, 1, 2]);
        assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0]);
        // ... which needs no positions
        let (_d2, flat) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
        let r = flat.search(&req).unwrap();
        assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0]);
    }

    #[test]
    fn unordered_gaps_score_as_any_order() {
        let texts = [format!("{A} {B}"), format!("{B} {A}"), format!("{B} {C} {A}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d, index) = build(IndexOptions::default(), &texts);
        let mut req = relevance(vec![word(A), word(B)]);
        req.gaps = Some(vec![1]);
        req.require_ordered = false;
        let r = index.search(&req).unwrap();
        assert_eq!(ids(&r), vec![0, 1, 2]);
        assert_eq!(r.scores().unwrap(), &[2.5, 2.5, 2.0 + 1.0 / 3.0]);
    }

    #[test]
    fn positions_needed_for_phrases_on_a_flat_index() {
        let texts = [format!("{B} {C}"), format!("{A} {B}"), format!("{A} {C} {B}")];
        let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
        let (_d, flat) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
        let mut req = relevance(vec![word(A), word(B)]);
        req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
        // no error: catalog order, no scores, and the notice
        let r = flat.search(&req).unwrap();
        assert_eq!(r.hits.iter().map(|h| h.position).collect::<Vec<_>>(), vec![1, 2]);
        assert!(r.scores().is_none());
        assert_eq!(r.notices(), &[NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string()]);
        // the same query in catalog order: no notice
        req.order = ResultsOrder::Catalog;
        let r = flat.search(&req).unwrap();
        assert_eq!(r.hits.len(), 2);
        assert!(r.notices().is_empty());
        // a shape that needs no positions keeps its relevance order, no notice
        let req = relevance(vec![word(A), word(B)]);
        let r = flat.search(&req).unwrap();
        assert!(r.scores().is_some());
        assert!(r.notices().is_empty());
        // with positions the phrase is scored, no notice
        let (_d2, index) = build(IndexOptions::default(), &texts);
        let mut req = relevance(vec![word(A), word(B)]);
        req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
        let r = index.search(&req).unwrap();
        assert!(r.scores().is_some());
        assert!(r.notices().is_empty());
    }

    #[test]
    fn options_json() {
        let o: SearchOptions =
            serde_json::from_str(r#"{"terms":[{"text":"x"}],"order":"relevance","book_generations":[[5,1],[6,0]]}"#).unwrap();
        assert_eq!(o.order, ResultsOrder::Relevance);
        assert_eq!(o.book_generations, vec![(5, 1), (6, 0)]);
        let r = o.to_request(false).unwrap();
        assert_eq!((r.order, r.book_generations.len()), (ResultsOrder::Relevance, 2));
        let o: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"x"}],"order":"catalogue"}"#).unwrap();
        assert_eq!(o.order, ResultsOrder::Catalog);
        let o: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"x"}]}"#).unwrap();
        assert_eq!(o.order, ResultsOrder::Catalog);
    }

    #[test]
    fn tightest_span_takes_distinct_positions() {
        assert_eq!(tightest_span(&[vec![1, 9], vec![4, 10]]), Some(1));
        assert_eq!(tightest_span(&[vec![5], vec![5]]), None);
        // a repeated word needs its own occurrence: 2 and 3 for the pair, 7 for c
        assert_eq!(tightest_span(&[vec![2, 3], vec![2, 3], vec![7]]), Some(5));
        assert_eq!(tightest_span(&[vec![0, 20], vec![21], vec![3, 19]]), Some(2));
    }
}

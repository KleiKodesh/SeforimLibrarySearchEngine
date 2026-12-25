//! Hybrid search: one call that runs a full-text search and a semantic search
//! (SeforimSemanticSearch, `engine/SeforimSemanticSearch`) over the same library and ranks
//! their lines as one list, the way Otzaria's hybrid search does.
//!
//! 1. The full-text side is the host's [`SearchOptions`], run as usual; each hit is scored
//!    by BM25 over the union searched (`with_scores`), or by Otzaria's relevance when the
//!    options ask for `order: relevance`. Its best `lexical_pool` hits, best first (ties in
//!    the search's order), are the lexical candidates.
//! 2. The semantic side names lines by `(book.id, lineIndex)`. A line's index in its book
//!    is its catalog position less its book's first position: both apps number a book's
//!    lines densely in lineIndex order, from a build, a per-book update (the book's new
//!    start in the current numbering, whatever other books' old positions it overlaps until
//!    the repack) or a repack (which keeps each book's spacing). The book's first position
//!    is read from the index that holds the line (its least live position; never compared
//!    across peer indexes).
//!    A host whose positions are not so may name a u64 column holding the line index
//!    instead (`columns.line_index`; a hit without a value there is left out), and
//!    optionally its section, text hash and a stored text field.
//! 3. SeforimSemanticSearch's own hybrid coordinator does the rest: the semantic search,
//!    the fusion and ranking (its profiles), the grouping and the page
//!    (`seforim_semantic::Engine::hybrid_search`). Without a vector set the lexical
//!    candidates are ranked by the same coordinator alone, with the reason.
//!
//! The full-text side runs on the calling thread while the semantic side embeds and scans on
//! another (`seforim_semantic::Engine::hybrid_search_pooled`, which keeps the semantic side's
//! half for the search's next windows). One cancel token stops both sides.
//!
//! A full-text-only search (`mode: lexical`) in books order with no grouping has nothing to
//! fuse: it is the regular search streamed in that order ([`HybridSearchRequest::plain_route`]),
//! with no candidate pool and no 10,000-line cap.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::index::lines::LineIndex;
use crate::semantic_lines::LibraryLines;
use crate::search::options::{SearchOptions, SearchRequest};
use crate::search::order::ResultsOrder;
use crate::search::searcher::{CancelToken, SearchInfo};
use crate::{Error, Result};
use otzaria_semantic_search::semantic::types::FOUNDATIONAL_FACET;

pub use seforim_semantic::{
    HitSource, HybridGrouping, HybridMode, HybridRequest as SemanticOptions, LexicalHit,
    RankingProfile, SearchProfile, Vote,
};

/// The most lexical candidates one search hands to fusion.
pub const MAX_LEXICAL_POOL: usize = 10_000;

/// The host's columns a line is read from: a full-text line's, and the section and text hash of
/// the semantic side's lines too (each looked up in the library index by its book and line).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridColumns {
    /// A u64 fast field: the line's index in its book (the semantic side's `lineIndex`).
    /// None (the default): its position less its book's first position.
    #[serde(default)]
    pub line_index: Option<String>,
    /// A u64 fast field: the line's section, for the section bonus and grouping (0: unknown,
    /// never grouped). None (the default): the index's scope role (`LineDoc::scope_key`).
    #[serde(default)]
    pub section: Option<String>,
    /// A u64 fast field: a hash of the line's text, for the duplicate penalty and
    /// identical-text grouping (0: none, never grouped). None (the default): the vector set's
    /// key of the line's first window, on both sides; that window of a line of 5 to 19 letters
    /// holds its neighbours' text too, so such lines group only through a column.
    #[serde(default)]
    pub line_hash: Option<String>,
    /// A stored text field: the line's text, for the phrase and rare-word bonuses.
    #[serde(default)]
    pub text: Option<String>,
}

/// The order of the ranked list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridOrder {
    /// By the fused score (the default).
    #[default]
    Relevance,
    /// By book, in the host's `book_order` (its catalogue or generation order), then by line;
    /// books it does not list come after, by book id. The whole candidate list is fused first
    /// (each side's best [`MAX_LEXICAL_POOL`] / `seforim_semantic::MAX_K`), then ordered and
    /// paged, as Otzaria collects an ordered list before showing its first page. A
    /// full-text-only search with no grouping fuses nothing: every line the full-text search
    /// matches, in this order, streamed as read ([`HybridSearchRequest::plain_route`]).
    Books,
}

/// One hybrid search.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridSearchRequest {
    /// The full-text search as [`SearchOptions`] (the words with their flags), as for a plain
    /// search. `order` catalog (default) or generation is scored by BM25; `relevance` keeps
    /// its own scores. Give this or `full_text_request` (none: semantic mode only).
    #[serde(default)]
    pub full_text: Option<SearchOptions>,
    /// The full-text search as the low-level [`SearchRequest`] (slots built by the host),
    /// in place of `full_text`.
    #[serde(default)]
    pub full_text_request: Option<SearchRequest>,
    /// The semantic side and the ranking: the query text, the page (`k`, `offset`), `books`
    /// (None = the full-text options' books), `mode`, `grouping`, `profile`, `ranking`.
    pub semantic: SemanticOptions,
    /// Where each lexical hit's section, text hash and text (and line index, if not from
    /// its position) are read; all optional.
    #[serde(default)]
    pub columns: HybridColumns,
    /// Lexical candidates handed to fusion; None = `offset + 2 * k`. At most
    /// [`MAX_LEXICAL_POOL`].
    #[serde(default)]
    pub lexical_pool: Option<usize>,
    /// The order of the list; `books` reads `book_order`.
    #[serde(default)]
    pub order: HybridOrder,
    /// Book ids in the order `order: books` shows them.
    #[serde(default)]
    pub book_order: Vec<u64>,
    /// Tests only: the full-text side reads its whole list first and takes its best lines from
    /// it (the reference the open, score-ordered search must equal). Not part of the JSON.
    #[doc(hidden)]
    #[serde(skip)]
    pub whole_full_text: bool,
    /// The host gives the full-text lines' texts (an index that stores none: the library index).
    /// A session's page that needs texts it does not hold returns only `need_texts`, the line ids
    /// of the window's full-text pool (at most its pool, never the whole list); the host gives
    /// them ([`HybridSession::add_texts`], `se_hybrid_session_add_texts`) and asks for the page
    /// again, which goes on from the open search (nothing runs twice). The texts feed the phrase
    /// and rare-word bonuses and, without a vector set, the identical-text key (letters only, as
    /// Otzaria's line hash). Sessions only (a one-shot search with it is refused). Ignored when
    /// `columns.text` names a stored field.
    #[serde(default)]
    pub host_texts: bool,
    /// Plain rank fusion (Otzaria 7.6.2's ranking with no ranking options; old wire name
    /// `otzaria_ranking`): rank fusion, `1 / (60 + rank)` from each side, no text bonuses
    /// ([`plain_fusion_profile`]), and the
    /// full-text side's lines in Otzaria's lexical order (exact words: BM25 counting each word
    /// once per line, adjacent words as its exact phrase; fuzzy words: the relevance order, its
    /// ranked fuzzy query). `semantic.ranking`, when given, still wins.
    #[serde(default, alias = "otzaria_ranking")]
    pub plain_fusion: bool,
    /// The host's foundational books (`book.id`s; Otzaria's `/base` facet): each full-text line
    /// of one of them carries the facet, so the ranking's `foundational_bonus` (Otzaria 7.6.2's
    /// 0.002 in [`plain_fusion_profile`]) is added to it, as the coordinator adds it to a line
    /// whose book's facets hold `/base`. Empty: no line gets the bonus. The semantic side's
    /// lines take their facets from the vector set's resolver (SeforimSemanticSearch).
    #[serde(default)]
    pub foundational_books: Vec<u64>,
    /// An option (off by default; Otzaria asked for it): the vector set's lines are moved to
    /// where they are in the host's library now, before fusion, for a library at another version
    /// than its set. Rarely needed: a library update always comes together with its set's update
    /// (one atomic update), and a library updated without its set is a wrong update. The engine
    /// never turns semantic search off when the versions differ (each set reports its library
    /// version); the host decides, and sets this while they differ. A page then returns only
    /// `need_books` for books whose rows the session does not hold yet; the host gives each
    /// book's rows ([`HybridSession::add_book_rows`], `se_hybrid_session_add_book_rows`) and asks
    /// for the page again (its semantic side runs again; the full-text search stays open). A set
    /// line lands on the line whose first window has its key (`semantic_lines`), its own index
    /// first, else the nearest; a line whose text changed is left out, never shown at a wrong
    /// line. Sessions only (a one-shot search with it is refused). Each book's whole rows are read
    /// by the host, once a session.
    #[serde(default)]
    pub relocate_lines: bool,
}

impl HybridSearchRequest {
    /// The ranking given to the coordinator: `semantic.ranking`, else the plain fusion with
    /// `plain_fusion` (None: the coordinator takes the preset `semantic.profile`).
    fn ranking(&self) -> Option<RankingProfile> {
        match &self.semantic.ranking {
            Some(r) => Some(r.clone()),
            None => self.plain_fusion.then(plain_fusion_profile),
        }
    }

    /// The ranking the coordinator ranks by: [`Self::ranking`], else the preset (`Balanced`
    /// when none is named), as the coordinator resolves it with no feature flags.
    fn resolved_ranking(&self) -> RankingProfile {
        self.ranking().unwrap_or_else(|| {
            RankingProfile::from_profile(self.semantic.profile.unwrap_or(SearchProfile::Balanced))
        })
    }

    /// Whether ranking a window reads the full-text lines' texts: the resolved ranking has a
    /// phrase or rare-word bonus, or identical-text grouping keys lines by their text (no vector
    /// set and no `columns.line_hash`). Otherwise a `host_texts` session asks for none.
    fn reads_texts(&self, vectors: bool) -> bool {
        let ranking = self.resolved_ranking();
        ranking.phrase_match_bonus > 0.0
            || ranking.rare_term_bonus > 0.0
            || (self.semantic.grouping == Some(HybridGrouping::IdenticalText)
                && !vectors
                && self.columns.line_hash.is_none())
    }

    /// Whether ranking a window reads its lines' sections: a section bonus, or grouping by them.
    fn reads_sections(&self) -> bool {
        self.semantic.grouping == Some(HybridGrouping::SameSection)
            || self.resolved_ranking().section_coverage_bonus > 0.0
    }

    /// Whether ranking a window reads its lines' identical-text keys: a duplicate penalty, or
    /// grouping by them.
    fn reads_line_hashes(&self) -> bool {
        self.semantic.grouping == Some(HybridGrouping::IdenticalText)
            || self.resolved_ranking().duplicate_penalty > 0.0
    }

    /// A full-text-only search (`mode: lexical`) in books order with no grouping: nothing to fuse
    /// or group, so it runs as the regular search in the books order (the host's `book_order`,
    /// the books it does not list after, by id; each book's lines in order), streamed as read
    /// (no candidate pool, no 10,000-line cap: `has_more` and the offsets go past it, `total` and
    /// `fulltext_total` count the lines read until the list is complete). Its hits carry no score
    /// (`score` 0, no `lexical_score`); `host_texts` asks for no texts.
    pub fn plain_route(&self) -> bool {
        self.semantic.mode == HybridMode::Lexical
            && self.order == HybridOrder::Books
            && self.semantic.grouping.is_none()
            && (self.full_text.is_some() || self.full_text_request.is_some())
    }
}

/// The ranking Otzaria 7.6.2 searches with when passed no ranking options
/// (`SemanticRankingOptions::defaults()` in otzaria_search_engine): the `Balanced` preset's
/// labels and caches with rank fusion (`k` 60), semantic threshold 0.55, agreement bonus 0.1,
/// no phrase / rare-word / section bonus or duplicate penalty, no metadata ranking, candidate
/// window x2, foundational bonus 0.002, window and alias penalties 0.04, BM25 saturation 10,
/// the query-type alphas 1 / 0.85 / 0.7 / 0.5 / 0.3 / 0.5, and 7.6.2's half-share
/// foundational-books query (share 0.5), which runs only when the request names
/// `foundational_books` (SeforimSemanticSearch turns them into the books the query searches;
/// without them it does not run).
pub fn plain_fusion_profile() -> RankingProfile {
    use seforim_semantic::FusionStrategy;
    let preset = RankingProfile::from_profile(SearchProfile::Balanced);
    RankingProfile {
        fusion_strategy: FusionStrategy::RRF { k: 60 },
        alpha_override: None,
        alpha_by_query_type: Default::default(),
        bm25_saturation_k: 10.0,
        semantic_threshold: 0.55,
        agreement_bonus: 0.1,
        phrase_match_bonus: 0.0,
        rare_term_bonus: 0.0,
        section_coverage_bonus: 0.0,
        duplicate_penalty: 0.0,
        metadata_ranking_enabled: false,
        candidate_window_multiplier: 2.0,
        foundational_bonus: 0.002,
        foundational_candidate_share: 0.5,
        window_penalty: 0.04,
        alias_penalty: 0.04,
        ..preset
    }
}

/// One line of the ranked list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HybridHit {
    /// The line's `book.id`.
    pub book_id: u64,
    /// The line's index in its book.
    pub line_index: u64,
    /// The full-text side's line id (the key role), when the full-text side found the line.
    pub line_id: Option<u64>,
    /// Which side found it.
    pub source: HitSource,
    /// The fused score the list is ranked by; higher is better.
    pub score: f32,
    /// The full-text score (BM25 or relevance), when the full-text side found it.
    pub lexical_score: Option<f32>,
    /// The semantic similarity, when the semantic side found it.
    pub semantic_score: Option<f32>,
    /// The window of the line whose vector matched, when the semantic side found it.
    pub window: Option<u8>,
    /// Lines the hit stands for under grouping, itself included; 1 without grouping.
    pub merged_count: u32,
    /// The other lines grouped under it, as `{book_id, line_index}`.
    pub merged: Vec<seforim_semantic::GroupedLine>,
}

/// What a hybrid search found.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HybridSearchResult {
    /// The page of the ranked list.
    pub hits: Vec<HybridHit>,
    /// Lines in the whole ranked list (the candidates both sides handed to fusion; under
    /// grouping, the grouped lines). A session's grows with its windows.
    pub total: u32,
    /// Groups in the whole list, under grouping.
    pub group_count: Option<u32>,
    /// The mode that ran: `lexical` when a hybrid search had no usable semantic side.
    pub mode: HybridMode,
    /// False when the semantic side did not serve the search: it could not (`fallback_reason`
    /// says why), or was not asked (`semantic_skipped`).
    pub semantic_available: bool,
    /// The semantic side was not asked, so nothing is wrong with it: a full-text-only search, or
    /// one whose query (a quoted phrase, by default) gives that side no weight.
    #[serde(default)]
    pub semantic_skipped: bool,
    /// Why the semantic side could not serve it, when it could not.
    pub fallback_reason: Option<String>,
    /// The vector set generation searched; 0 without one.
    pub generation: u64,
    /// The lines the full-text search matched: every one when
    /// `fulltext_total_exact` (always for plain words: counted when scored), else the lines read
    /// so far (a phrase or a distance whose list was cut at the 10,001 lines a session holds).
    pub fulltext_total: u64,
    /// `fulltext_total` is the whole count.
    pub fulltext_total_exact: bool,
    /// The full-text lines handed to fusion.
    pub fulltext_candidates: u32,
    /// The ranked list stops at `seforim_semantic::MAX_K` lines (10,000) and was longer: the
    /// lines past it cannot be paged to (`has_more` is false at the cap).
    pub truncated: bool,
    /// How the full-text search was served (notices, truncated, declined).
    pub fulltext: SearchInfo,
    /// Lines after this page: in the list ranked, or (in a session) in a wider window.
    pub has_more: bool,
    /// How long the whole search took, in milliseconds.
    pub latency_ms: u64,
    /// `host_texts`: the full-text lines whose texts the session needs before it can rank this
    /// page (line ids); when not empty nothing else in the result counts: give the texts and ask
    /// for the page again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub need_texts: Vec<u64>,
    /// `relocate_lines`: the books (`book.id`s) whose rows the session needs before it can rank
    /// this page; when not empty nothing else in the result counts: give their rows and ask for
    /// the page again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub need_books: Vec<u64>,
}

/// The lexical candidates: the best `pool` hits by score, best first (stable: ties keep the
/// search's order), with their line ids.
pub fn best_by_score(scores: &[f32], pool: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order.truncate(pool);
    order
}

/// `text` with its markup tags as spaces.
fn without_tags(text: String) -> String {
    if !text.contains('<') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if in_tag => {}
            _ => out.push(c),
        }
    }
    out
}

/// A line text's identical-text key without a vector set: FNV-1a over its letters only (Hebrew
/// letters; other letters and digits lower-cased; markup tags, points, spaces and punctuation
/// left out), as Otzaria's line hash keys a line; 0 (never grouped) under 12 letters.
pub fn letters_hash(text: &str) -> u64 {
    const MIN_LETTERS: usize = 12;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let (mut letters, mut in_tag) = (0usize, false);
    let mut buf = [0u8; 4];
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            // points and cantillation (and the maqaf, sof pasuq)
            '\u{0591}'..='\u{05C7}' => {}
            'א'..='ת' => {
                letters += 1;
                eat(c.encode_utf8(&mut buf).as_bytes());
            }
            _ if c.is_ascii_alphanumeric() => eat(&[c.to_ascii_lowercase() as u8]),
            _ if !c.is_ascii() && c.is_alphanumeric() => {
                for lower in c.to_lowercase() {
                    eat(lower.encode_utf8(&mut buf).as_bytes());
                }
            }
            _ => {}
        }
    }
    if letters < MIN_LETTERS {
        0
    } else {
        h
    }
}

/// The index's u64 column `name`.
fn fast_field(index: &LineIndex, name: &str) -> Result<tantivy::schema::Field> {
    let field = index.field(name).ok_or_else(|| {
        Error::Unsupported(format!("hybrid search: the index has no field `{name}`"))
    })?;
    if !index.searcher().schema().get_field_entry(field).is_fast() {
        return Err(Error::Unsupported(format!(
            "hybrid search: `{name}` is not a fast u64 field"
        )));
    }
    Ok(field)
}

/// The values of the column `name` of the lines `keys`, in `searcher` (the search's own view of `index`).
fn column(index: &LineIndex, searcher: &tantivy::Searcher, name: &str, keys: &[u64]) -> Result<Vec<Option<u64>>> {
    let field = fast_field(index, name)?;
    let values = crate::index::lines::column_values_in(searcher, index.fields().line_id, field, keys)?;
    Ok(values.into_iter().map(|v| v.and_then(|v| v.first().copied())).collect())
}


/// The full-text side's filters the semantic side's lines must pass too: the semantic side names
/// library lines by `(book, lineIndex)`, so a line's position here is its book's first position
/// in this index plus its line index.
struct LineFilter {
    ranges: Option<Vec<(u64, u64)>>,
    skip: Option<crate::search::searcher::PositionSet>,
}

impl LineFilter {
    fn of(request: Option<&SearchRequest>) -> Option<Self> {
        let r = request?;
        (r.position_ranges.is_some() || r.skip_positions.is_some())
            .then(|| LineFilter { ranges: r.position_ranges.clone(), skip: r.skip_positions.clone() })
    }

    fn passes(&self, position: u64) -> bool {
        self.ranges
            .as_ref()
            .is_none_or(|rs| rs.iter().any(|&(a, b)| a <= position && position <= b))
            && self.skip.as_ref().is_none_or(|s| !s.contains(position))
    }
}

thread_local! {
    static FULL_TEXT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// Tests only: `hook` runs on this thread in each hybrid search's full-text side, after its view
/// is pinned and before the search reads it (a reload or a peer attached there lands mid-search).
/// None removes it.
#[doc(hidden)]
pub fn set_full_text_hook(hook: Option<Box<dyn FnMut()>>) {
    FULL_TEXT_HOOK.with(|h| *h.borrow_mut() = hook);
}

/// How many windows deep a search's second scan of the vector set reaches (and each one after).
const SCAN_AHEAD: usize = 8;

/// The semantic side's half of a search, kept across its windows: each fuses it again with more
/// full-text lines, and only a window past its depth embeds, scans and resolves again. The first
/// scan reaches the first window alone, so a first page has the time, the order and the `total`
/// (which counts every candidate scanned) of a search that ends there; the next reaches
/// [`SCAN_AHEAD`] windows, so a whole session (10,000 lines) scans three times at most.
#[derive(Debug, Default)]
struct SemanticHalf {
    pool: seforim_semantic::SemanticPool,
    /// The rank its scans reach; 0 before the first.
    depth: usize,
    /// A window was fused: a first one that failed or was cancelled is a first one again.
    fused: bool,
}

impl SemanticHalf {
    /// Makes the scans reach `window`, and past the first one `ahead` windows.
    fn reach(&mut self, window: usize, ahead: usize) {
        if window == self.depth || (self.fused && window < self.depth) {
            return;
        }
        let depth = if self.fused { window.saturating_mul(ahead) } else { window };
        self.depth = depth.min(seforim_semantic::MAX_K);
        self.forget();
    }

    /// Drops what is held: the next window scans.
    fn forget(&mut self) {
        self.pool = seforim_semantic::SemanticPool::new(self.depth);
    }
}

/// The full-text side's lines handed to fusion, by `(book, line)`: the line id and its score.
type LexicalLines = HashMap<(u64, u64), (u64, f32)>;

/// `hit`'s group led by `lead` (one of its grouped lines) with `rest` grouped under it: the
/// line's own line id and full-text score (when the full-text side found it), its own best vector
/// score and window (when the semantic side found it), and its source (`both` when both did). The
/// group's fused score, its rank, is kept.
fn led_by(hit: &HybridHit, lead: seforim_semantic::GroupedLine, rest: Vec<seforim_semantic::GroupedLine>, lexical: &LexicalLines) -> HybridHit {
    let found = lexical.get(&(lead.book_id, lead.line_index)).copied();
    let semantic = lead.semantic_score.is_some();
    HybridHit {
        book_id: lead.book_id,
        line_index: lead.line_index,
        line_id: found.map(|(id, _)| id),
        source: match (found.is_some(), semantic) {
            (true, true) => HitSource::Both,
            (true, false) => HitSource::Lexical,
            _ => HitSource::Semantic,
        },
        score: hit.score,
        lexical_score: found.map(|(_, score)| score),
        semantic_score: lead.semantic_score,
        window: lead.window,
        merged_count: rest.len() as u32 + 1,
        merged: rest,
    }
}

/// One fused window: its lines in order (filtered), and the coordinator's state.
struct Window {
    hits: Vec<HybridHit>,
    /// Lines (groups under grouping) the coordinator fused, before the window was cut (and
    /// before any filter).
    fused: usize,
    /// The window asked for.
    asked: usize,
    /// A wider window could find lines this one did not: the full-text side's candidates were
    /// cut to the pool, or the semantic side may have filled its candidate window.
    more: bool,
    /// The full-text side's candidates were cut to the pool (any pool).
    pool_cut: bool,
    /// The full-text side's lines.
    lexical: LexicalLines,
    /// The view the window read: the index set's segments and the vector set's generation.
    stamp: (Vec<String>, u64),
    meta: HybridSearchResult,
}

impl Window {
    /// The list holds lines past this window (or past the cap).
    fn longer(&self) -> bool {
        self.fused > self.asked || self.more
    }

    /// No wider window can add a line: the window is the cap, or it held the whole list.
    fn complete(&self) -> bool {
        self.asked >= seforim_semantic::MAX_K || !self.longer()
    }

    /// The window is the cap and lines were left out of it.
    fn truncated(&self) -> bool {
        self.asked >= seforim_semantic::MAX_K && (self.longer() || self.pool_cut)
    }
}

fn check_offset(offset: usize) -> Result<()> {
    if offset > seforim_semantic::MAX_K {
        return Err(Error::Unsupported(format!(
            "hybrid search: offset must be at most {}",
            seforim_semantic::MAX_K
        )));
    }
    Ok(())
}

impl LineIndex {
    /// Runs `request`: the full-text search here, the semantic search in `vectors` (None = no
    /// vector set: the full-text lines alone, ranked by the same coordinator), one ranked
    /// page of both. Stops with [`Error::Cancelled`] once `cancel` is cancelled. For more than
    /// one page of a list use a [`HybridSession`]: separate calls fuse different windows, so
    /// their pages can repeat or skip lines.
    pub fn hybrid_search(
        &self,
        request: &HybridSearchRequest,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        let started = std::time::Instant::now();
        if request.host_texts && request.columns.text.is_none() {
            return Err(Error::Unsupported(
                "hybrid search: host_texts needs a session (the texts are given between its calls)".into(),
            ));
        }
        if request.relocate_lines {
            return Err(Error::Unsupported(
                "hybrid search: relocate_lines needs a session (the books' rows are given between its calls)".into(),
            ));
        }
        let (offset, k) = (request.semantic.offset, request.semantic.k);
        if request.plain_route() {
            let mut session = HybridSession::new(request.clone());
            let mut result = self.hybrid_page(&mut session, offset, k, vectors, cancel)?;
            result.latency_ms = started.elapsed().as_millis() as u64;
            return Ok(result);
        }
        check_k(k)?;
        check_offset(offset)?;
        let want = offset.saturating_add(k).min(seforim_semantic::MAX_K);
        // Filters and the books order cut the page after the fusion: fuse from the top, wider
        // until the page is full or no wider window can add a line.
        let mut w = want.max(1);
        let mut open = None;
        let mut half = SemanticHalf::default();
        let window = loop {
            let win = self.fused_window(request, w, vectors, cancel.clone(), &mut open, &mut half, None, None)?;
            if win.hits.len() >= want || win.complete() {
                break win;
            }
            w = (w * 2).min(seforim_semantic::MAX_K);
        };
        let list = window.hits.len();
        let complete = window.complete();
        let truncated = window.truncated();
        let mut result = window.meta;
        result.hits = window.hits.into_iter().skip(offset).take(k).collect();
        let end = offset + result.hits.len();
        result.truncated = truncated;
        // The list stops at the cap: past it nothing can be paged to.
        result.has_more = end < seforim_semantic::MAX_K && (end < list || !complete);
        result.latency_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }

    fn full_text_request(&self, request: &HybridSearchRequest) -> Result<Option<SearchRequest>> {
        let mut full_text = match (&request.full_text, &request.full_text_request) {
            (Some(_), Some(_)) => {
                return Err(Error::Unsupported(
                    "hybrid search: give full_text or full_text_request, not both".into(),
                ))
            }
            (Some(options), None) => Some(self.request_of(options)?),
            (None, Some(low)) => Some(low.clone()),
            (None, None) if request.semantic.mode == HybridMode::Semantic => None,
            (None, None) => {
                return Err(Error::Unsupported(
                    "hybrid search: no full_text search given".into(),
                ))
            }
        };
        // a line regex's hits are candidates the host's texts decide: fused or
        // listed they would count as found lines (issue #55 item 116)
        if full_text.as_ref().is_some_and(|r| r.line_regex.is_some()) {
            return Err(Error::Unsupported(
                "hybrid search: a line regex (line_regex) cannot be the full-text side: its candidates are decided on the line texts".into(),
            ));
        }
        if let Some(r) = full_text.as_mut() {
            r.term_freq_one = request.plain_fusion;
            // Otzaria's fuzzy candidates come in its fuzzy relevance order (its ranked fuzzy query,
            // `build_smart_fuzzy_query`): the relevance order, whose scores are Otzaria's.
            // (an excluded word's options never change the order: issue #55 item 118)
            let fuzzy = request.full_text.as_ref().is_some_and(|o| {
                o.terms.iter().any(|t| t.options.exclude != Some(true) && t.options.fuzzy_distance.is_some())
            });
            if request.plain_fusion && fuzzy {
                r.order = ResultsOrder::Relevance;
            }
        }
        Ok(full_text)
    }

    /// The fused list's first `window` lines (`order: books`: the whole list up to the cap,
    /// ordered), filtered as the full-text side is. `open` and `half` keep each side for the
    /// search's next window.
    #[allow(clippy::too_many_arguments)]
    fn fused_window(
        &self,
        request: &HybridSearchRequest,
        window: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
        open: &mut Option<OpenFullText>,
        half: &mut SemanticHalf,
        texts: Option<&HashMap<u64, String>>,
        relocation: Option<&crate::semantic_lines::Relocation>,
    ) -> Result<Window> {
        let cancel = cancel.unwrap_or_default();
        let semantic_error = |e: seforim_semantic::Error| match e {
            seforim_semantic::Error::Cancelled => Error::Cancelled,
            e => Error::Unsupported(format!("hybrid search: {e}")),
        };
        // lowered once per session: a search held open from an earlier window keeps its
        // request (issue #55 item 122)
        let full_text: Option<std::sync::Arc<SearchRequest>> = match open.as_ref() {
            Some(o) => Some(o.request.clone()),
            None => self.full_text_request(request)?.map(std::sync::Arc::new),
        };
        let filter = LineFilter::of(full_text.as_deref());
        let ordered = request.order == HybridOrder::Books;
        let mut semantic = request.semantic.clone();
        semantic.ranking = request.ranking();
        if semantic.books.is_none() {
            semantic.books = full_text.as_ref().and_then(|r| r.books.clone());
        }
        // the semantic side's lines of these books carry the foundational facet too
        if semantic.foundational_books.is_empty() {
            semantic.foundational_books = request.foundational_books.clone();
        }
        // The view the search, the filters and the line indexes read (pinned for the search).
        let started = std::time::Instant::now();
        // (a full-text search held open from an earlier window: its view)
        let snapshot = match open.as_ref() {
            Some(o) => o.snapshot.clone(),
            None => self.set_snapshot(),
        };
        let stamp = (snapshot.stamp(), vectors.map_or(0, |v| v.generation()));
        // The semantic side can serve no line: a semantic-only search ends empty (with why), a
        // hybrid one runs on the full-text side alone.
        let mut no_library: Option<&str> = None;
        // Position ranges: the semantic side scans only the books they cover (its lines are then
        // filtered line by line).
        if let Some(ranges) = full_text.as_ref().and_then(|r| r.position_ranges.as_ref()) {
            let t = std::time::Instant::now();
            let covered = self.books_in_ranges(ranges, &snapshot.searchers[0])?;
            if crate::engine_timing() {
                eprintln!(
                    "  [timing] hybrid books in ranges: {} books, {:.1} ms",
                    covered.len(),
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            let none_covered = covered.is_empty();
            let books: Vec<u64> = match &semantic.books {
                Some(b) => b.iter().copied().filter(|b| covered.contains(b)).collect(),
                None => {
                    let mut b: Vec<u64> = covered.into_iter().collect();
                    b.sort_unstable();
                    b
                }
            };
            if none_covered {
                no_library = Some("the position ranges cover no book of the library");
            } else if books.is_empty() {
                no_library = Some("none of the books asked for is in the position ranges");
            }
            semantic.books = Some(books);
        }
        // The semantic set holds library lines: a search of the peers alone has none.
        if full_text.as_ref().is_some_and(|r| r.sources == crate::index::lines::Sources::Peers) {
            no_library = Some("a search of the attached indexes alone: the vector set holds library lines only");
        }
        if let Some(why) = no_library {
            if semantic.mode == HybridMode::Semantic {
                let generation = stamp.1;
                return Ok(Window {
                    hits: Vec::new(),
                    fused: 0,
                    asked: window,
                    more: false,
                    pool_cut: false,
                    lexical: HashMap::new(),
                    stamp,
                    meta: HybridSearchResult {
                        hits: Vec::new(),
                        total: 0,
                        group_count: None,
                        mode: HybridMode::Semantic,
                        semantic_available: vectors.is_some(),
                        semantic_skipped: false,
                        fallback_reason: Some(format!("no semantic lines: {why}")),
                        generation,
                        fulltext_total: 0,
                        fulltext_total_exact: true,
                        fulltext_candidates: 0,
                        truncated: false,
                        fulltext: SearchInfo::default(),
                        has_more: false,
                        latency_ms: 0,
                        need_texts: Vec::new(),
                need_books: Vec::new(),
                    },
                });
            }
            semantic.mode = HybridMode::Lexical;
        }
        let asked = if ordered { seforim_semantic::MAX_K } else { window.min(seforim_semantic::MAX_K) };
        semantic.offset = 0;
        semantic.k = asked;
        let pool = request
            .lexical_pool
            .unwrap_or(asked.saturating_mul(2))
            .min(MAX_LEXICAL_POOL);

        // 1. The full-text side (unless the search is semantic only), run on this thread while
        //    the semantic side embeds and scans on another (`hybrid_search_pooled`).
        // Its lines, its total (and whether exact) and how it was served.
        type Side = (LexicalLines, u64, bool, SearchInfo);
        let mut side: Option<Side> = None;
        let mut lexical_cut = false;
        let mut pool_cut = false;
        let snapshot_ref = &snapshot;
        let line_columns = LineColumns::of(self, request)?;
        let section_field = line_columns.section;
        let foundational: HashSet<u64> = request.foundational_books.iter().copied().collect();
        let full_text_side = || -> Result<Vec<LexicalHit>> {
            let full_text = match full_text {
                Some(f) if semantic.mode != HybridMode::Semantic => f,
                _ => {
                    side = Some((HashMap::new(), 0, true, SearchInfo::default()));
                    return Ok(Vec::new());
                }
            };
            let timing = crate::engine_timing();
            let t = std::time::Instant::now();
            if open.is_none() {
                *open = Some(self.open_full_text(full_text, request.whole_full_text, false, snapshot_ref, &cancel)?);
            }
            let o = open.as_mut().expect("opened above");
            // The pool and one line more (whether the pool cut the list).
            o.fill(pool + 1, &cancel)?;
            let t_search = t.elapsed();
            pool_cut = o.result.hits.len() > pool;
            // A pool the host fixed does not widen with the window.
            lexical_cut = pool_cut && request.lexical_pool.is_none() && pool < MAX_LEXICAL_POOL;
            let t = std::time::Instant::now();
            let take = o.result.hits.len().min(pool);
            o.line_indexes(self, &request.columns, take)?;
            let t_lines = t.elapsed();
            let t = std::time::Instant::now();
            let best = &o.result.hits[..take];
            let scores = o.result.scores().unwrap_or(&[]);
            let keys: Vec<u64> = best.iter().map(|h| h.line_id).collect();
            let columns = &request.columns;
            let view = &snapshot_ref.searchers[0];
            let section = section_field
                .map(|f| column(self, view, view.schema().get_field_name(f), &keys))
                .transpose()?;
            let line_hash = columns.line_hash.as_deref().map(|n| column(self, view, n, &keys)).transpose()?;
            let text: Option<Vec<Option<String>>> = match (columns.text.as_deref(), texts) {
                (Some(n), _) => Some(self.stored_text(n, &keys)?),
                (None, Some(t)) if request.host_texts => Some(keys.iter().map(|id| t.get(id).cloned()).collect()),
                _ => None,
            };
            // The identical-text key: as the semantic side keys its lines (the key of the line's
            // first embedded window) when a vector set is open, so a line both sides find groups
            // with its copies either way; without one, the host text's letters.
            let line_hash = match (line_hash, vectors) {
                (Some(h), _) => Some(h),
                // the set's keys name the set's lines, not the library's while they differ
                (None, Some(engine)) if !request.relocate_lines => {
                    let places: Vec<(u64, u64)> = best
                        .iter()
                        .zip(&o.lines)
                        .map(|(h, l)| (h.book_id, l.flatten().unwrap_or(u64::MAX)))
                        .collect();
                    Some(engine.line_hashes(&places))
                }
                (None, _) => text.as_ref().map(|t| t.iter().map(|x| x.as_deref().map(letters_hash)).collect()),
            };
            let mut lexical = Vec::with_capacity(best.len());
            let mut lines = HashMap::with_capacity(best.len());
            for (j, h) in best.iter().enumerate() {
                let Some(Some(line)) = o.lines[j] else { continue };
                if line > u64::from(u32::MAX) {
                    continue;
                }
                let score = scores.get(j).copied().unwrap_or(0.0);
                lines.insert((h.book_id, line), (h.line_id, score));
                lexical.push(LexicalHit {
                    book_id: h.book_id,
                    line_index: line,
                    score,
                    text: text.as_ref().and_then(|t| t[j].clone()).unwrap_or_default(),
                    section: section.as_ref().and_then(|s| s[j]).unwrap_or(0),
                    line_hash: line_hash.as_ref().and_then(|h| h[j]).unwrap_or(0),
                    facets: if foundational.contains(&h.book_id) {
                        vec![FOUNDATIONAL_FACET.to_string()]
                    } else {
                        Vec::new()
                    },
                });
            }
            if timing {
                eprintln!(
                    "  [timing] hybrid full-text side: search / read {:.1} ms ({} hits read, {} segments), line indexes {:.1} ms, columns + lines {:.1} ms",
                    t_search.as_secs_f64() * 1000.0,
                    o.result.hits.len(),
                    snapshot_ref.searchers[0].segment_readers().len(),
                    t_lines.as_secs_f64() * 1000.0,
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            let (total, exact) = o.total();
            side = Some((lines, total, exact, o.result.info()));
            Ok(lexical)
        };

        // 2. The semantic side and the fusion: SeforimSemanticSearch's coordinator.
        let token = seforim_semantic::CancellationToken::from_flag(cancel.flag());
        // The set's resolver wrapped: `relocate_lines` moves its lines (books without rows
        // recorded), then each takes its section and text hash from the library index.
        let missing: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<u64>>> = Default::default();
        type Resolver = std::sync::Arc<dyn seforim_semantic::resolver::CandidateResolver>;
        let books = request.relocate_lines.then(|| relocation.cloned().unwrap_or_default());
        let library = match vectors {
            Some(_) if semantic.mode != HybridMode::Lexical => self.library_lines(line_columns, &snapshot, &stamp.0)?,
            _ => None,
        };
        let wrapped = books.is_some() || library.is_some();
        let hook = {
            let missing = missing.clone();
            move |inner: Resolver| -> Resolver {
                let moved: Resolver = match &books {
                    Some(books) => {
                        std::sync::Arc::new(crate::semantic_lines::Relocating::new(inner, books.clone(), missing.clone()))
                    }
                    None => inner,
                };
                match &library {
                    Some(library) => std::sync::Arc::new(crate::semantic_lines::Described::new(moved, library.clone())),
                    None => moved,
                }
            }
        };
        let hook = wrapped.then_some(&hook as &seforim_semantic::ResolverHook);
        // (a deeper scan of moved lines would ask the host for the rows of more books)
        half.reach(asked, if request.relocate_lines { 1 } else { SCAN_AHEAD });
        let (result, lexical_count) = match vectors {
            Some(engine) => {
                let mut count = 0;
                let result = engine.hybrid_search_pooled(
                    &semantic,
                    || {
                        let lexical = full_text_side()?;
                        count = lexical.len();
                        Ok::<_, Error>(lexical)
                    },
                    hook,
                    &mut half.pool,
                    &token,
                )?;
                (result, count)
            }
            None => {
                let lexical = full_text_side()?;
                CancelToken::check(Some(&cancel))?;
                let result =
                    seforim_semantic::Engine::hybrid_search_without_vectors(&semantic, &lexical, &token);
                (result, lexical.len())
            }
        };
        let result = result.map_err(semantic_error)?;
        half.fused = true;
        let need_books: Vec<u64> = std::mem::take(&mut *missing.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect();
        if !need_books.is_empty() {
            // the lines of those books were left out
            half.forget();
        }
        if crate::engine_timing() {
            eprintln!(
                "  [timing] hybrid window {window}: both sides and the fusion {:.1} ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        CancelToken::check(Some(&cancel))?;
        let (lexical, fulltext_total, fulltext_total_exact, info) = side.unwrap_or((HashMap::new(), 0, true, SearchInfo::default()));
        let fused = result.group_count.unwrap_or(result.total) as usize;
        let semantic_skipped = result.semantic_skipped();
        let mut hits: Vec<HybridHit> = result
            .hits
            .into_iter()
            .map(|h| HybridHit {
                line_id: lexical.get(&(h.book_id, h.line_index)).map(|&(id, _)| id),
                book_id: h.book_id,
                line_index: h.line_index,
                source: h.source,
                score: h.score,
                lexical_score: h.lexical_score,
                semantic_score: h.semantic_score,
                window: h.window,
                merged_count: h.merged_count,
                merged: h.merged,
            })
            .collect();
        if let Some(filter) = &filter {
            // The full-text side's lines passed its filters; every other line (a lead or a
            // grouped line the semantic side found) passes them here. A lead that does not
            // gives its place to its first grouped line that does.
            let books = hits
                .iter()
                .flat_map(|h| {
                    std::iter::once((h.book_id, h.line_index))
                        .chain(h.merged.iter().map(|m| (m.book_id, m.line_index)))
                })
                .filter(|key| !lexical.contains_key(key))
                .map(|(book, _)| book)
                .collect();
            let first = self.own_book_first_positions(&books, &snapshot.searchers[0])?;
            let passes = |book: u64, line: u64| {
                lexical.contains_key(&(book, line))
                    || first.get(&book).is_some_and(|&f| filter.passes(f + line))
            };
            hits = hits
                .into_iter()
                .filter_map(|mut h| {
                    let before = h.merged.len();
                    h.merged.retain(|m| passes(m.book_id, m.line_index));
                    h.merged_count -= (before - h.merged.len()) as u32;
                    if passes(h.book_id, h.line_index) {
                        return Some(h);
                    }
                    if h.merged.is_empty() {
                        return None;
                    }
                    let mut rest = std::mem::take(&mut h.merged);
                    let lead = rest.remove(0);
                    Some(led_by(&h, lead, rest, &lexical))
                })
                .collect();
        }
        if ordered {
            let rank: HashMap<u64, usize> =
                request.book_order.iter().enumerate().map(|(i, &b)| (b, i)).collect();
            hits.sort_by_key(|h| {
                (rank.get(&h.book_id).copied().unwrap_or(usize::MAX), h.book_id, h.line_index)
            });
        }
        // The semantic side scanned for at least `half.depth` lines: as many lines as that means
        // it may have more.
        let more = lexical_cut || (result.semantic_available && result.total as usize >= half.depth);
        Ok(Window {
            hits,
            fused,
            asked,
            more,
            pool_cut,
            lexical,
            // the vector set generation the semantic side searched (a swap landing after the
            // snapshot was taken is the view this window read)
            stamp: (stamp.0, if result.generation != 0 { result.generation } else { stamp.1 }),
            meta: HybridSearchResult {
                hits: Vec::new(),
                total: result.total,
                group_count: result.group_count,
                mode: result.mode,
                semantic_available: result.semantic_available,
                semantic_skipped,
                fallback_reason: result.fallback_reason,
                generation: result.generation,
                fulltext_total,
                fulltext_total_exact,
                fulltext_candidates: lexical_count as u32,
                truncated: false,
                fulltext: info,
                has_more: false,
                latency_ms: 0,
                need_texts: Vec::new(),
                need_books,
            },
        })
    }
}

/// The library index's columns a window's lines are read from (None: not read), checked.
#[derive(Clone, Copy)]
struct LineColumns {
    line_index: Option<tantivy::schema::Field>,
    /// The section column, when the ranking or the grouping reads it.
    section: Option<tantivy::schema::Field>,
    /// The host's text hash column, when the ranking or the grouping reads it.
    line_hash: Option<tantivy::schema::Field>,
}

impl LineColumns {
    fn of(index: &LineIndex, request: &HybridSearchRequest) -> Result<Self> {
        let named = |name: &Option<String>| name.as_deref().map(|n| fast_field(index, n)).transpose();
        let columns = &request.columns;
        Ok(Self {
            line_index: named(&columns.line_index)?,
            section: named(&columns.section)?.or(index.fields.section_id).filter(|_| request.reads_sections()),
            line_hash: named(&columns.line_hash)?.filter(|_| request.reads_line_hashes()),
        })
    }
}

impl LineIndex {
    /// Where the semantic side's lines are described in `snapshot`'s library index (the vector set
    /// holds library lines); None when nothing is read of them.
    fn library_lines(
        &self,
        columns: LineColumns,
        snapshot: &crate::search::searcher::SetSnapshot,
        stamp: &[String],
    ) -> Result<Option<std::sync::Arc<LibraryLines>>> {
        use std::hash::{Hash, Hasher};
        if columns.section.is_none() && columns.line_hash.is_none() {
            return Ok(None);
        }
        let searcher = &snapshot.searchers[0];
        let books = searcher
            .segment_readers()
            .iter()
            .map(|segment| self.segment_book_docs(searcher, segment))
            .collect::<Result<_>>()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        stamp.hash(&mut hasher);
        Ok(Some(std::sync::Arc::new(LibraryLines {
            searcher: searcher.clone(),
            books,
            book_id: self.fields.book_id,
            position: self.fields.position,
            line_index: columns.line_index,
            section: columns.section,
            line_hash: columns.line_hash,
            stamp: hasher.finish(),
        })))
    }
}

/// The full-text side of a combined search held open across its windows: the regular search's
/// result (best BM25 score first, sorted as far as read, as a relevance search streams), the view
/// it read, and the line indexes read so far. A wider window reads further lines from it; the
/// search is not run again. It holds at most [`OPEN_LIMIT`] lines (the most any window reads):
/// the search drops the rest when it scores them, or, when the positions still decide the hits
/// (a phrase, a distance), stops deciding once that many passed. Dropped (the session freed or
/// a window failed), its own cancel token ends its producer.
pub(crate) struct OpenFullText {
    result: crate::search::searcher::SearchResult,
    snapshot: crate::search::searcher::SetSnapshot,
    /// The open search's own token: a page's cancel ends only that page's wait.
    cancel: CancelToken,
    /// Each line's line index, aligned with `result.hits` as far as read (None: not read yet;
    /// Some(None): its book has no start in the index).
    lines: Vec<Option<Option<u64>>>,
    /// The full-text request as lowered from the session's options (before the open's own
    /// settings): the later windows read it instead of lowering the options again.
    request: std::sync::Arc<SearchRequest>,
}

/// The most full-text lines an open search holds: the largest pool and one line more (whether
/// the pool cut the list).
const OPEN_LIMIT: usize = MAX_LEXICAL_POOL + 1;

/// How long a page waits on the open search's stream before it looks at its own cancel token.
const CALL_CANCEL_SLICE: std::time::Duration = std::time::Duration::from_millis(5);

impl Drop for OpenFullText {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl std::fmt::Debug for OpenFullText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenFullText").field("lines", &self.result.hits.len()).finish()
    }
}

impl OpenFullText {
    /// Reads lines until `want` are in or the search has no more; `call` is the page's token.
    /// A failed read (a cancel included) is an error, never a short list.
    fn fill(&mut self, want: usize, call: &CancelToken) -> Result<()> {
        while self.result.hits.len() < want && !self.result.is_complete() {
            CancelToken::check(Some(call))?;
            let more = self.result.hits.len() + (want - self.result.hits.len()).max(256);
            self.result.pull(more, Some(CALL_CANCEL_SLICE))?;
        }
        CancelToken::check(Some(call))
    }

    /// The full-text lines' count and whether it is exact: every line the search matched when
    /// known (the lines were scored before the best were kept, or the list is complete and was
    /// not cut), else the lines read so far.
    fn total(&self) -> (u64, bool) {
        match self.result.scored_total {
            Some(t) => (t as u64, true),
            None => {
                let n = self.result.hits.len();
                (n as u64, self.result.is_complete() && n < OPEN_LIMIT && self.result.out_of_key == 0)
            }
        }
    }

    /// Reads the line index of the first `n` lines.
    fn line_indexes(&mut self, index: &LineIndex, columns: &HybridColumns, n: usize) -> Result<()> {
        if self.lines.len() < n {
            self.lines.resize(n, None);
        }
        let from = self.lines[..n].iter().position(Option::is_none).unwrap_or(n);
        if from == n {
            return Ok(());
        }
        let part = &self.result.hits[from..n];
        let found: Vec<Option<u64>> = match &columns.line_index {
            Some(name) => column(index, &self.snapshot.searchers[0], name, &part.iter().map(|h| h.line_id).collect::<Vec<_>>())?,
            None => {
                let triples: Vec<(u64, u64, u64)> = part.iter().map(|h| (h.line_id, h.book_id, h.position)).collect();
                let starts = index.hit_book_starts(&triples, &self.snapshot)?;
                part.iter().zip(starts).map(|(h, start)| start.and_then(|f| h.position.checked_sub(f))).collect()
            }
        };
        for (slot, line) in self.lines[from..n].iter_mut().zip(found) {
            *slot = Some(line);
        }
        Ok(())
    }
}

impl LineIndex {
    /// Opens the full-text side's search on `snapshot` (pinned while it runs): the regular search
    /// with BM25 scores, best first, sorted as far as read; or (`whole`, or a relevance order)
    /// the whole list read and its best lines ordered by score here, ties in the search's order.
    /// Only lines the semantic key can name (book ids within 32 bits) are kept. `plain`: the
    /// search in its own order, no scores, streamed, every line ([`HybridSearchRequest::plain_route`]).
    /// `call` (the opening page's token) cancels the opening; the search runs on its own token after.
    fn open_full_text(
        &self,
        request: std::sync::Arc<SearchRequest>,
        whole: bool,
        plain: bool,
        snapshot: &crate::search::searcher::SetSnapshot,
        call: &CancelToken,
    ) -> Result<OpenFullText> {
        let mut full_text = (*request).clone();
        full_text.with_scores = !plain && full_text.order != ResultsOrder::Relevance;
        let streamed = plain || (full_text.with_scores && !whole);
        full_text.by_score = (streamed && !plain).then_some(OPEN_LIMIT);
        let own = CancelToken::new();
        let _link = call.link(&own);
        let _pinned = snapshot.pin(self);
        // Taken out while it runs (it may search, or set a hook, itself).
        if let Some(mut hook) = FULL_TEXT_HOOK.with(|h| h.borrow_mut().take()) {
            hook();
            FULL_TEXT_HOOK.with(|h| {
                let mut slot = h.borrow_mut();
                if slot.is_none() {
                    *slot = Some(hook);
                }
            });
        }
        let opened = (|| -> Result<crate::search::searcher::SearchResult> {
            let mut result = if streamed {
                self.search_streaming(&full_text, Some(own.clone()))?
            } else {
                self.search_cancellable(&full_text, Some(own.clone()))?
            };
            // Peers attached or detached meanwhile were not in the pinned view.
            if !snapshot.same_peers(self) {
                return Err(Error::Unsupported(
                    "hybrid search: the attached indexes changed during the search; search again".into(),
                ));
            }
            if !streamed {
                result.pull(usize::MAX, None)?;
                // an empty list has no line to rank (and may give no scores)
                let scores = match result.scores() {
                    Some(s) => s,
                    None if result.hits.is_empty() => &[],
                    None => return Err(Error::Unsupported("hybrid search: the full-text search gave no scores".into())),
                };
                let in_key: Vec<usize> =
                    (0..result.hits.len()).filter(|&i| result.hits[i].book_id <= u64::from(u32::MAX)).collect();
                let key_scores: Vec<f32> = in_key.iter().map(|&i| scores[i]).collect();
                let keep: Vec<usize> = best_by_score(&key_scores, OPEN_LIMIT).into_iter().map(|j| in_key[j]).collect();
                result.scored_total = Some(result.hits.len());
                result.keep_only(&keep);
            }
            CancelToken::check(Some(call))?;
            Ok(result)
        })();
        match opened {
            Ok(result) => Ok(OpenFullText { result, snapshot: snapshot.clone(), cancel: own, lines: Vec::new(), request }),
            Err(e) => {
                // its producer ends now
                own.cancel();
                Err(e)
            }
        }
    }
}

impl LineIndex {
    /// The line ids of the window's full-text pool (what `fused_window` hands to fusion) whose
    /// texts are not in `texts`: the open search opened (or read on) as the window will read it.
    fn pool_needing_texts(
        &self,
        request: &HybridSearchRequest,
        window: usize,
        open: &mut Option<OpenFullText>,
        texts: &HashMap<u64, String>,
        cancel: Option<CancelToken>,
    ) -> Result<Vec<u64>> {
        // (lowered only when no search is open yet: issue #55 item 122)
        let full_text = match open.is_none() {
            true => match self.full_text_request(request)? {
                Some(f) => Some(std::sync::Arc::new(f)),
                None => return Ok(Vec::new()),
            },
            false => None,
        };
        if request.semantic.mode == HybridMode::Semantic {
            return Ok(Vec::new());
        }
        let call = cancel.unwrap_or_default();
        let asked = if request.order == HybridOrder::Books { seforim_semantic::MAX_K } else { window.min(seforim_semantic::MAX_K) };
        let pool = request.lexical_pool.unwrap_or(asked.saturating_mul(2)).min(MAX_LEXICAL_POOL);
        if let Some(full_text) = full_text {
            let snapshot = self.set_snapshot();
            *open = Some(self.open_full_text(full_text, request.whole_full_text, false, &snapshot, &call)?);
        }
        let o = open.as_mut().expect("opened above");
        o.fill(pool + 1, &call)?;
        let take = o.result.hits.len().min(pool);
        Ok(o.result.hits[..take].iter().map(|h| h.line_id).filter(|id| !texts.contains_key(id)).collect())
    }

    /// A result with no lines (a page that asks the host for texts first).
    fn empty_result(vectors: Option<&seforim_semantic::Engine>) -> HybridSearchResult {
        HybridSearchResult {
            hits: Vec::new(),
            total: 0,
            group_count: None,
            mode: HybridMode::Hybrid,
            semantic_available: vectors.is_some(),
            semantic_skipped: false,
            fallback_reason: None,
            generation: vectors.map_or(0, |v| v.generation()),
            fulltext_total: 0,
            fulltext_total_exact: false,
            fulltext_candidates: 0,
            truncated: false,
            fulltext: SearchInfo::default(),
            has_more: true,
            latency_ms: 0,
            need_texts: Vec::new(),
                need_books: Vec::new(),
        }
    }
}

fn check_k(k: usize) -> Result<()> {
    if k == 0 || k > seforim_semantic::MAX_K {
        return Err(Error::Unsupported(format!(
            "hybrid search: k must be 1..={}, not {k}",
            seforim_semantic::MAX_K
        )));
    }
    Ok(())
}

/// The first window a session fuses: twice the first page, at least this.
const SESSION_FIRST_WINDOW: usize = 100;

/// One combined result list paged in order, as Otzaria's pagination session: the pages
/// continue the lines already shown, so none repeats or is skipped although a wider window
/// fuses into another order. A page past what the session holds fuses a wider window (at
/// least double, up to `seforim_semantic::MAX_K` = 10,000 lines): the lines held keep their
/// places, the rest come in the new window's order without the lines held. The semantic side
/// is scanned for the first window, then for 8 windows at a time ([`SemanticHalf`]). Under grouping
/// every line of a hit's group is held: a later group leaves out the lines held; its new lines
/// join the hit holding its lead when that hit is not shown yet, else come as a hit led by the
/// first of them. New votes rank the lines not yet shown again. Each page is given the index
/// and the vector set; the session holds the full-text side's search open from its first window
/// (the regular search, its view of the index pinned, at most 10,001 lines: a wider window reads
/// on in it, never runs it again) until the session is dropped: free a session when its list
/// is closed (the C ABI's `se_hybrid_session_free`). A page served from the lines held needs no
/// search; one that needs a wider window after the index or the vector set changed since the
/// session's first window (a reload, an update, another generation) fails with a stale-session
/// error: start a new session. A page's cancel stops only that page.
#[derive(Debug)]
pub struct HybridSession {
    request: HybridSearchRequest,
    /// The full-text side's search, open since the first window (a wider window reads on).
    full_text: Option<OpenFullText>,
    /// The semantic side's candidates, kept for the next windows.
    semantic: SemanticHalf,
    /// `host_texts`: the texts the host gave, by line id (the windows' full-text pools only).
    texts: HashMap<u64, String>,
    /// `relocate_lines`: the books the host gave the rows of (the books the pages' hits named).
    relocation: crate::semantic_lines::Relocation,
    /// The list so far, in order; `shown` of them were on a page.
    hits: Vec<HybridHit>,
    shown: usize,
    /// Every line in `hits`, with the lines grouped under them: the hit index holding it.
    held: HashMap<(u64, u64), usize>,
    /// The window the last expansion fused (0 = none yet).
    window: usize,
    /// No wider window can add a line.
    exhausted: bool,
    /// The fused list was longer than the cap.
    truncated: bool,
    /// The index and vector set the session's lines come from (set at the first window).
    stamp: Option<(Vec<String>, u64)>,
    /// The last expansion's result, for its counts and state.
    last: Option<HybridSearchResult>,
    /// [`HybridSearchRequest::plain_route`]: the open search's lines taken into `hits` so far.
    read: usize,
}

impl HybridSession {
    /// A session of `request` (its `semantic.k` / `offset` are not used: each page names its own).
    pub fn new(request: HybridSearchRequest) -> Self {
        Self {
            request,
            full_text: None,
            semantic: SemanticHalf::default(),
            texts: HashMap::new(),
            relocation: Default::default(),
            hits: Vec::new(),
            shown: 0,
            held: HashMap::new(),
            window: 0,
            exhausted: false,
            truncated: false,
            stamp: None,
            last: None,
            read: 0,
        }
    }

    /// Replaces the votes: the lines not yet shown are ranked again at the next page. Lines of
    /// the hits shown stay held.
    pub fn set_votes(&mut self, votes: Vec<Vote>) {
        self.request.semantic.votes = votes;
        // a full-text-only list ignores votes: nothing to rank again
        if self.request.plain_route() {
            return;
        }
        // (another query vector: its own scans, from a first one)
        self.semantic = SemanticHalf::default();
        self.hits.truncate(self.shown);
        let shown = self.shown;
        self.held.retain(|_, &mut at| at < shown);
        self.window = 0;
        self.exhausted = false;
    }

    /// Adds `hit` after the lines held, leaving out of it the lines already held. When its own
    /// line is held, its new group lines join the hit holding it if that hit is not shown yet,
    /// or else come as a hit of their own, led by the first of them ([`led_by`]: that line's
    /// own line id, score and source). True when a line was added.
    fn hold(&mut self, mut hit: HybridHit, lexical: &LexicalLines) -> bool {
        hit.merged.retain(|m| !self.held.contains_key(&(m.book_id, m.line_index)));
        if let Some(&at) = self.held.get(&(hit.book_id, hit.line_index)) {
            if hit.merged.is_empty() {
                return false;
            }
            if at >= self.shown {
                for m in &hit.merged {
                    self.held.insert((m.book_id, m.line_index), at);
                }
                let holder = &mut self.hits[at];
                holder.merged_count += hit.merged.len() as u32;
                holder.merged.append(&mut hit.merged);
                return true;
            }
            let mut rest = std::mem::take(&mut hit.merged);
            let lead = rest.remove(0);
            hit = led_by(&hit, lead, rest, lexical);
        }
        hit.merged_count = hit.merged.len() as u32 + 1;
        let at = self.hits.len();
        self.held.insert((hit.book_id, hit.line_index), at);
        for m in &hit.merged {
            self.held.insert((m.book_id, m.line_index), at);
        }
        self.hits.push(hit);
        true
    }

    /// The lines held so far (hits, each with its group).
    pub fn held(&self) -> usize {
        self.hits.len()
    }

    /// `host_texts`: the texts of lines a page asked for (`need_texts`), by line id, as the host
    /// stores them: markup tags (`<b>`, `<br>`...) are read as spaces.
    pub fn add_texts(&mut self, texts: impl IntoIterator<Item = (u64, String)>) {
        self.texts.extend(texts.into_iter().map(|(id, t)| (id, without_tags(t))));
    }

    /// `relocate_lines`: a book a page asked for (`need_books`), as the host's library holds it
    /// now: its rows (`line.content`, decoded, in `(lineIndex, id)` order, NULL as empty) and its
    /// `line_note` rows (`(lineIndex, noteIndex)` order). Refused when the rows cannot be read by
    /// the recipe.
    pub fn add_book_rows(&mut self, book_id: u64, rows: &[String], notes: &[crate::semantic_lines::BookNote]) -> Result<()> {
        let places = crate::semantic_lines::book_places(rows, notes)
            .map_err(|e| Error::Unsupported(format!("hybrid search: book {book_id}: {e}")))?;
        std::sync::Arc::make_mut(&mut self.relocation).insert(book_id, std::sync::Arc::new(places));
        Ok(())
    }
}

impl LineIndex {
    /// The page `offset .. offset + k` of `session`'s list (see [`HybridSession`]): from what it
    /// holds, or after fusing a wider window with `vectors` (None = no vector set). The counts
    /// are the last expansion's; `has_more` says whether a page follows (never past the
    /// 10,000-line cap). Fails with a stale session error when a wider window is needed and the
    /// index or the vector set changed since the session's first window.
    pub fn hybrid_page(
        &self,
        session: &mut HybridSession,
        offset: usize,
        k: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        if session.request.plain_route() {
            return self.plain_page(session, offset, k, vectors, cancel);
        }
        check_k(k)?;
        check_offset(offset)?;
        let started = std::time::Instant::now();
        let want = offset.saturating_add(k).min(seforim_semantic::MAX_K);
        let stale = || {
            Error::Unsupported(
                "hybrid search: stale session: the index or the vector set changed since its first window; start a new session".into(),
            )
        };
        while session.hits.len() < want && !session.exhausted {
            let window = if session.window == 0 {
                want.max(2 * k).max(SESSION_FIRST_WINDOW)
            } else {
                want.max(2 * session.window)
            }
            .min(seforim_semantic::MAX_K);
            // A wider window reads on in the open full-text search (its view): the index must
            // still be that view, as the semantic side's lines are read against it.
            match &session.stamp {
                Some(s) => {
                    if self.set_snapshot().stamp() != s.0 {
                        return Err(stale());
                    }
                }
                // no window served yet: a search left open by a failed first window is
                // opened again on the index as it is now
                None => {
                    if session.full_text.as_ref().is_some_and(|o| o.snapshot.stamp() != self.set_snapshot().stamp()) {
                        session.full_text = None;
                    }
                }
            }
            if session.request.host_texts
                && session.request.columns.text.is_none()
                && session.request.reads_texts(vectors.is_some())
            {
                match self.pool_needing_texts(&session.request, window, &mut session.full_text, &session.texts, cancel.clone()) {
                    Ok(need) if !need.is_empty() => {
                        return Ok(HybridSearchResult { need_texts: need, ..Self::empty_result(vectors) });
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if !matches!(e, Error::Cancelled) || session.full_text.as_ref().is_some_and(|o| o.cancel.is_cancelled()) {
                            session.full_text = None;
                        }
                        return Err(e);
                    }
                }
            }
            let win = match self.fused_window(&session.request, window, vectors, cancel.clone(), &mut session.full_text, &mut session.semantic, Some(&session.texts), Some(&session.relocation)) {
                Ok(win) => win,
                Err(e) => {
                    // A page's own cancel leaves the open search as it was (its stream runs on
                    // its own token; the page only stopped waiting); any other failure may have
                    // left it part read: the next window opens it again.
                    let intact = matches!(e, Error::Cancelled)
                        && session.full_text.as_ref().is_some_and(|o| !o.cancel.is_cancelled());
                    if !intact {
                        session.full_text = None;
                    }
                    return Err(e);
                }
            };
            if !win.meta.need_books.is_empty() {
                return Ok(HybridSearchResult { need_books: win.meta.need_books, ..Self::empty_result(vectors) });
            }
            // The view this window read must be the one the session's lines came from (set by
            // the first window that succeeded).
            match &session.stamp {
                Some(s) if *s != win.stamp => return Err(stale()),
                Some(_) => {}
                None => session.stamp = Some(win.stamp.clone()),
            }
            let complete = win.complete();
            let truncated = win.truncated();
            for hit in win.hits {
                session.hold(hit, &win.lexical);
            }
            // Done once no wider window can add a line: the window is the cap, or it held the
            // whole fused list (filters and grouping can leave a window short; a wider one may
            // still add lines).
            session.exhausted = complete;
            session.truncated = truncated;
            session.window = win.asked;
            session.last = Some(win.meta);
        }
        session.shown = session.shown.max(want.min(session.hits.len()));
        let mut result = session.last.clone().ok_or_else(|| {
            Error::Unsupported("hybrid search: the session found nothing".into())
        })?;
        result.hits = session.hits.iter().skip(offset).take(k).cloned().collect();
        let end = offset + result.hits.len();
        result.has_more =
            end < seforim_semantic::MAX_K && (end < session.hits.len() || !session.exhausted);
        result.truncated = session.truncated;
        result.latency_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }

    /// The page `offset .. offset + k` of a [`HybridSearchRequest::plain_route`] session: the
    /// regular search in the books order, held open, read until the page and one line more are
    /// in (so `has_more` is exact) or the search ends. No 10,000-line cap; votes and texts are
    /// not used.
    fn plain_page(
        &self,
        session: &mut HybridSession,
        offset: usize,
        k: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        check_k(k)?;
        let started = std::time::Instant::now();
        let call = cancel.unwrap_or_default();
        let end = offset.saturating_add(k);
        let read = (|| -> Result<()> {
            if session.full_text.is_none() {
                let mut full_text = self
                    .full_text_request(&session.request)?
                    .ok_or_else(|| Error::Unsupported("hybrid search: no full_text search given".into()))?;
                let snapshot = self.set_snapshot();
                let (order, generations) = self.books_order_request(&session.request.book_order, &snapshot)?;
                full_text.order = order;
                full_text.book_generations = generations;
                full_text.term_freq_one = false;
                session.full_text = Some(self.open_full_text(std::sync::Arc::new(full_text), false, true, &snapshot, &call)?);
                session.read = 0;
            }
            let o = session.full_text.as_mut().expect("opened above");
            while session.hits.len() <= end {
                if session.read == o.result.hits.len() {
                    if o.result.is_complete() {
                        break;
                    }
                    let more = o.result.hits.len() + (end + 1 - session.hits.len()).max(256);
                    o.fill(more, &call)?;
                    continue;
                }
                let upto = o.result.hits.len();
                o.line_indexes(self, &session.request.columns, upto)?;
                for j in session.read..upto {
                    let h = &o.result.hits[j];
                    // lines the semantic key cannot name are left out, as in a fused list
                    let Some(Some(line)) = o.lines[j] else { continue };
                    if h.book_id > u64::from(u32::MAX) || line > u64::from(u32::MAX) {
                        continue;
                    }
                    session.hits.push(HybridHit {
                        book_id: h.book_id,
                        line_index: line,
                        line_id: Some(h.line_id),
                        source: HitSource::Lexical,
                        score: 0.0,
                        lexical_score: None,
                        semantic_score: None,
                        window: None,
                        merged_count: 1,
                        merged: Vec::new(),
                    });
                }
                session.read = upto;
            }
            Ok(())
        })();
        if let Err(e) = read {
            // a page's own cancel leaves the open search as it was; any other failure opens it
            // again at the next page
            let intact = matches!(e, Error::Cancelled)
                && session.full_text.as_ref().is_some_and(|o| !o.cancel.is_cancelled());
            if !intact {
                session.full_text = None;
                session.hits.clear();
                session.read = 0;
            }
            return Err(e);
        }
        let o = session.full_text.as_ref().expect("opened above");
        let complete = o.result.is_complete() && session.read == o.result.hits.len();
        session.exhausted = complete;
        session.shown = session.shown.max(end.min(session.hits.len()));
        let lines = session.hits.len();
        Ok(HybridSearchResult {
            hits: session.hits.iter().skip(offset).take(k).cloned().collect(),
            total: lines.min(u32::MAX as usize) as u32,
            group_count: None,
            mode: HybridMode::Lexical,
            semantic_available: false,
            semantic_skipped: true,
            fallback_reason: None,
            generation: vectors.map_or(0, |v| v.generation()),
            fulltext_total: o.result.hits.len() as u64,
            fulltext_total_exact: complete,
            fulltext_candidates: 0,
            truncated: false,
            fulltext: o.result.info(),
            has_more: lines > end,
            latency_ms: started.elapsed().as_millis() as u64,
            need_texts: Vec::new(),
                need_books: Vec::new(),
        })
    }

    /// The regular search's order for the books order ([`HybridOrder::Books`]): every book of the
    /// index set, the ones `book_order` lists in its order (a book listed twice takes its last
    /// place, as the fused list does), then the rest by book id. When that is the catalog order
    /// (one index, one segment sorted by position, each book's lines after the previous book's)
    /// the catalog order; otherwise a generation order of one book per generation. Both stream.
    fn books_order_request(
        &self,
        book_order: &[u64],
        snapshot: &crate::search::searcher::SetSnapshot,
    ) -> Result<(ResultsOrder, Vec<(u64, u32)>)> {
        let indexes: Vec<&LineIndex> = std::iter::once(self).chain(snapshot.peers.iter().map(|p| p.as_ref())).collect();
        let mut spans: HashMap<u64, (u32, u32)> = HashMap::new();
        for (index, searcher) in indexes.iter().zip(&snapshot.searchers) {
            for segment in searcher.segment_readers() {
                for (&book, &span) in index.segment_book_docs(searcher, segment)?.iter() {
                    spans.insert(book, span);
                }
            }
        }
        let rank: HashMap<u64, usize> = book_order.iter().enumerate().map(|(i, &b)| (b, i)).collect();
        let mut books: Vec<u64> = spans.keys().copied().collect();
        books.sort_unstable_by_key(|b| (rank.get(b).copied().unwrap_or(usize::MAX), *b));
        let catalog = indexes.len() == 1
            && self.catalog_ordered(&snapshot.searchers[0])
            && books.windows(2).all(|w| spans[&w[0]].1 < spans[&w[1]].0);
        if catalog {
            return Ok((ResultsOrder::Catalog, Vec::new()));
        }
        let generations = books.iter().enumerate().map(|(i, &b)| (b, i.min(u32::MAX as usize) as u32)).collect();
        Ok((ResultsOrder::Generation, generations))
    }
}

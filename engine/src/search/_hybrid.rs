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
//! another (`seforim_semantic::Engine::hybrid_search_with`). One cancel token stops both sides.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::index::lines::LineIndex;
use crate::search::options::{SearchOptions, SearchRequest};
use crate::search::order::ResultsOrder;
use crate::search::searcher::{CancelToken, SearchInfo};
use crate::{Error, Result};

pub use seforim_semantic::{
    HitSource, HybridGrouping, HybridMode, HybridRequest as SemanticOptions, LexicalHit,
    RankingProfile, SearchProfile, Vote,
};

/// The most lexical candidates one search hands to fusion.
pub const MAX_LEXICAL_POOL: usize = 10_000;

/// The host's columns a lexical hit's line is read from.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridColumns {
    /// A u64 fast field: the line's index in its book (the semantic side's `lineIndex`).
    /// None (the default): its position less its book's first position.
    #[serde(default)]
    pub line_index: Option<String>,
    /// A u64 fast field: the line's section, for the section bonus and grouping.
    #[serde(default)]
    pub section: Option<String>,
    /// A u64 fast field: a hash of the line's text, for the duplicate penalty and
    /// identical-text grouping.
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
    /// paged, as Otzaria collects an ordered list before showing its first page.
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
    /// grouping, the grouped lines).
    pub total: u32,
    /// Groups in the whole list, under grouping.
    pub group_count: Option<u32>,
    /// The mode that ran: `lexical` when a hybrid search had no usable semantic side.
    pub mode: HybridMode,
    /// False when the semantic side could not serve the search; `fallback_reason` says why.
    pub semantic_available: bool,
    /// Why the semantic side could not serve it, when it could not.
    pub fallback_reason: Option<String>,
    /// The vector set generation searched; 0 without one.
    pub generation: u64,
    /// Every line the full-text search matched (the library's count).
    pub fulltext_total: u64,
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
}

/// The lexical candidates: the best `pool` hits by score, best first (stable: ties keep the
/// search's order), with their line ids.
pub fn best_by_score(scores: &[f32], pool: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order.truncate(pool);
    order
}

fn column(index: &LineIndex, name: &str, keys: &[u64]) -> Result<Vec<Option<u64>>> {
    let field = index.field(name).ok_or_else(|| {
        Error::Unsupported(format!("hybrid search: the index has no field `{name}`"))
    })?;
    if !index.searcher().schema().get_field_entry(field).is_fast() {
        return Err(Error::Unsupported(format!(
            "hybrid search: `{name}` is not a fast u64 field"
        )));
    }
    Ok(index
        .column_values(name, keys)?
        .into_iter()
        .map(|v| v.first().copied())
        .collect())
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

/// One fused window: its lines in order (filtered), and the coordinator's state.
struct Window {
    hits: Vec<HybridHit>,
    /// Lines (groups under grouping) the coordinator fused, before the window was cut.
    fused: usize,
    /// The window asked for.
    asked: usize,
    /// A wider window could find lines this one did not: the full-text side's candidates were
    /// cut to the pool, or the semantic side may have filled its candidate window.
    more: bool,
    /// The full-text side's candidates were cut to the pool (any pool).
    pool_cut: bool,
    /// The full-text side's line ids, by `(book, line)`, for the lines it found.
    line_ids: HashMap<(u64, u64), u64>,
    meta: HybridSearchResult,
}

impl Window {
    /// The list holds lines past this window (or past the cap).
    fn longer(&self) -> bool {
        self.fused > self.asked || self.more
    }

    /// The window is the cap and lines were left out of it.
    fn truncated(&self) -> bool {
        self.asked >= seforim_semantic::MAX_K && (self.longer() || self.pool_cut)
    }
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
        let (offset, k) = (request.semantic.offset, request.semantic.k);
        check_k(k)?;
        if offset > seforim_semantic::MAX_K {
            return Err(Error::Unsupported(format!(
                "hybrid search: offset must be at most {}",
                seforim_semantic::MAX_K
            )));
        }
        let want = offset.saturating_add(k).min(seforim_semantic::MAX_K);
        let filtered = request.order == HybridOrder::Books
            || LineFilter::of(self.full_text_request(request)?.as_ref()).is_some();
        let window = if filtered {
            // The page is cut after ordering / filtering: fuse from the top, wider until full.
            let mut w = want.max(1);
            loop {
                let win = self.fused_window(request, w, vectors, cancel.clone())?;
                if win.hits.len() >= want || !win.longer() || w >= seforim_semantic::MAX_K {
                    break win;
                }
                w = (w * 2).min(seforim_semantic::MAX_K);
            }
        } else {
            self.fused_window(request, want.max(1), vectors, cancel.clone())?
        };
        let list = window.hits.len();
        let longer = window.longer();
        let truncated = window.truncated();
        let mut result = window.meta;
        result.hits = window.hits.into_iter().skip(offset).take(k).collect();
        let end = offset + result.hits.len();
        let ordered = request.order == HybridOrder::Books;
        // The list stops at the cap: past it nothing can be paged to.
        result.truncated = truncated;
        result.has_more = end < seforim_semantic::MAX_K && (end < list || (!ordered && longer));
        result.latency_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }

    fn full_text_request(&self, request: &HybridSearchRequest) -> Result<Option<SearchRequest>> {
        Ok(match (&request.full_text, &request.full_text_request) {
            (Some(_), Some(_)) => {
                return Err(Error::Unsupported(
                    "hybrid search: give full_text or full_text_request, not both".into(),
                ))
            }
            (Some(options), None) => Some(options.to_request(self.options.keep_marks)?),
            (None, Some(low)) => Some(low.clone()),
            (None, None) if request.semantic.mode == HybridMode::Semantic => None,
            (None, None) => {
                return Err(Error::Unsupported(
                    "hybrid search: no full_text search given".into(),
                ))
            }
        })
    }

    /// The fused list's first `window` lines (`order: books`: the whole list up to the cap,
    /// ordered), filtered as the full-text side is.
    fn fused_window(
        &self,
        request: &HybridSearchRequest,
        window: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<Window> {
        let cancel = cancel.unwrap_or_default();
        let semantic_error = |e: seforim_semantic::Error| match e {
            seforim_semantic::Error::Cancelled => Error::Cancelled,
            e => Error::Unsupported(format!("hybrid search: {e}")),
        };
        let full_text = self.full_text_request(request)?;
        let filter = LineFilter::of(full_text.as_ref());
        let ordered = request.order == HybridOrder::Books;
        let mut semantic = request.semantic.clone();
        if semantic.books.is_none() {
            semantic.books = full_text.as_ref().and_then(|r| r.books.clone());
        }
        // The semantic set holds library lines: a search of the peers alone has none.
        if full_text.as_ref().is_some_and(|r| r.sources == crate::index::lines::Sources::Peers) {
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
        //    the semantic side embeds and scans on another (`hybrid_search_with`).
        // The full-text side's line ids by `(book, line)`, its total and how it was served.
        type Side = (HashMap<(u64, u64), u64>, u64, SearchInfo);
        let mut side: Option<Side> = None;
        let mut lexical_cut = false;
        let mut pool_cut = false;
        let full_text_side = || -> Result<Vec<LexicalHit>> {
            let (lexical, line_ids, total, info) = match full_text {
                None => (Vec::new(), HashMap::new(), 0, SearchInfo::default()),
                Some(_) if semantic.mode == HybridMode::Semantic => {
                    (Vec::new(), HashMap::new(), 0, SearchInfo::default())
                }
                Some(mut full_text) => {
                    full_text.with_scores = full_text.order != ResultsOrder::Relevance;
                    let found = self.search_cancellable(&full_text, Some(cancel.clone()))?;
                    let total = found.hits.len() as u64;
                    let scores = found.scores().ok_or_else(|| {
                        Error::Unsupported("hybrid search: the full-text search gave no scores".into())
                    })?;
                    // Lines the semantic key cannot name (a footnote's virtual notes book, a
                    // user document: book ids past 32 bits) are left out before the pool is cut.
                    let in_key: Vec<usize> = (0..found.hits.len())
                        .filter(|&i| found.hits[i].book_id <= u64::from(u32::MAX))
                        .collect();
                    pool_cut = in_key.len() > pool;
                    // A pool the host fixed does not widen with the window.
                    lexical_cut = in_key.len() > pool
                        && request.lexical_pool.is_none()
                        && pool < MAX_LEXICAL_POOL;
                    let key_scores: Vec<f32> = in_key.iter().map(|&i| scores[i]).collect();
                    let best: Vec<usize> =
                        best_by_score(&key_scores, pool).into_iter().map(|j| in_key[j]).collect();
                    let keys: Vec<u64> = best.iter().map(|&i| found.hits[i].line_id).collect();
                    let columns = &request.columns;
                    let line_index: Vec<Option<u64>> = match &columns.line_index {
                        Some(name) => column(self, name, &keys)?,
                        None => {
                            let pairs: Vec<(u64, u64, u64)> = best
                                .iter()
                                .map(|&i| {
                                    let h = found.hits[i];
                                    (h.line_id, h.book_id, h.position)
                                })
                                .collect();
                            let starts = self.hit_book_starts(&pairs)?;
                            best.iter()
                                .zip(starts)
                                .map(|(&i, start)| start.and_then(|f| found.hits[i].position.checked_sub(f)))
                                .collect()
                        }
                    };
                    let section = columns.section.as_deref().map(|n| column(self, n, &keys)).transpose()?;
                    let line_hash = columns.line_hash.as_deref().map(|n| column(self, n, &keys)).transpose()?;
                    let text = columns.text.as_deref().map(|n| self.stored_text(n, &keys)).transpose()?;
                    let mut lexical = Vec::with_capacity(best.len());
                    let mut line_ids = HashMap::with_capacity(best.len());
                    for (j, &i) in best.iter().enumerate() {
                        let Some(line) = line_index[j] else { continue };
                        let hit = found.hits[i];
                        if line > u64::from(u32::MAX) {
                            continue;
                        }
                        line_ids.insert((hit.book_id, line), hit.line_id);
                        lexical.push(LexicalHit {
                            book_id: hit.book_id,
                            line_index: line,
                            score: scores[i],
                            text: text.as_ref().and_then(|t| t[j].clone()).unwrap_or_default(),
                            section: section.as_ref().and_then(|s| s[j]).unwrap_or(0),
                            line_hash: line_hash.as_ref().and_then(|h| h[j]).unwrap_or(0),
                            facets: Vec::new(),
                        });
                    }
                    (lexical, line_ids, total, found.info())
                }
            };
            side = Some((line_ids, total, info));
            Ok(lexical)
        };

        // 2. The semantic side and the fusion: SeforimSemanticSearch's coordinator.
        let token = seforim_semantic::CancellationToken::from_flag(cancel.flag());
        let (result, lexical_count) = match vectors {
            Some(engine) => {
                let mut count = 0;
                let result = engine.hybrid_search_with(
                    &semantic,
                    || {
                        let lexical = full_text_side()?;
                        count = lexical.len();
                        Ok::<_, Error>(lexical)
                    },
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
        CancelToken::check(Some(&cancel))?;
        let (line_ids, fulltext_total, info) = side.unwrap_or_default();
        let line_ids_out = line_ids.clone();
        let fused = result.group_count.unwrap_or(result.total) as usize;
        let mut hits: Vec<HybridHit> = result
            .hits
            .into_iter()
            .map(|h| HybridHit {
                line_id: line_ids.get(&(h.book_id, h.line_index)).copied(),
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
            // The full-text side applied its filters; the semantic side's own lines pass them here.
            let books = hits.iter().filter(|h| h.line_id.is_none()).map(|h| h.book_id).collect();
            let first = self.own_book_first_positions(&books)?;
            hits.retain(|h| {
                h.line_id.is_some()
                    || first
                        .get(&h.book_id)
                        .is_some_and(|&f| filter.passes(f + h.line_index))
            });
        }
        if ordered {
            let rank: HashMap<u64, usize> =
                request.book_order.iter().enumerate().map(|(i, &b)| (b, i)).collect();
            hits.sort_by_key(|h| {
                (rank.get(&h.book_id).copied().unwrap_or(usize::MAX), h.book_id, h.line_index)
            });
        }
        // The semantic side scans for at least `asked` lines: as many lines as that means it may
        // have filled its window.
        let more = lexical_cut || (result.semantic_available && result.total as usize >= asked);
        Ok(Window {
            hits,
            fused,
            asked,
            more,
            pool_cut,
            line_ids: line_ids_out,
            meta: HybridSearchResult {
                hits: Vec::new(),
                total: result.total,
                group_count: result.group_count,
                mode: result.mode,
                semantic_available: result.semantic_available,
                fallback_reason: result.fallback_reason,
                generation: result.generation,
                fulltext_total,
                fulltext_candidates: lexical_count as u32,
                truncated: false,
                fulltext: info,
                has_more: false,
                latency_ms: 0,
            },
        })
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
/// places, the rest come in the new window's order without the lines held. Under grouping
/// every line of a hit's group is held: a later hit leaves out the lines already held (its
/// lead line held: the hit is left out), so a line never shows twice. New votes rank the lines
/// not yet shown again. Holds no index or vector set: each page is given them; a page given an
/// index or vector set that changed since the session started (a reload, an update, another
/// generation) fails with a stale-session error: start a new session.
#[derive(Debug, Clone)]
pub struct HybridSession {
    request: HybridSearchRequest,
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
    /// The index and vector set the session's lines come from (set at the first page).
    stamp: Option<(Vec<String>, u64)>,
    /// The last expansion's result, for its counts and state.
    last: Option<HybridSearchResult>,
}

impl HybridSession {
    /// A session of `request` (its `semantic.k` / `offset` are not used: each page names its own).
    pub fn new(request: HybridSearchRequest) -> Self {
        Self {
            request,
            hits: Vec::new(),
            shown: 0,
            held: HashMap::new(),
            window: 0,
            exhausted: false,
            truncated: false,
            stamp: None,
            last: None,
        }
    }

    /// Replaces the votes: the lines not yet shown are ranked again at the next page. Lines of
    /// the hits shown stay held.
    pub fn set_votes(&mut self, votes: Vec<Vote>) {
        self.request.semantic.votes = votes;
        self.hits.truncate(self.shown);
        let shown = self.shown;
        self.held.retain(|_, &mut at| at < shown);
        self.window = 0;
        self.exhausted = false;
    }

    /// Adds `hit` after the lines held, leaving out of it the lines already held. When its own
    /// line is held, its new group lines join the hit holding it if that hit is not shown yet,
    /// or else come as a hit of their own, led by the first of them (`line_ids` names its line
    /// id). True when a line was added.
    fn hold(&mut self, mut hit: HybridHit, line_ids: &HashMap<(u64, u64), u64>) -> bool {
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
            let lead = hit.merged.remove(0);
            hit.book_id = lead.book_id;
            hit.line_index = lead.line_index;
            hit.line_id = line_ids.get(&(lead.book_id, lead.line_index)).copied();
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
}

/// What a session's lines depend on: the index's (and its peers') segments and the vector set's
/// generation.
fn session_stamp(index: &LineIndex, vectors: Option<&seforim_semantic::Engine>) -> (Vec<String>, u64) {
    let mut segments: Vec<String> = Vec::new();
    for i in std::iter::once(index).chain(index.peers().iter().map(|p| p.as_ref())) {
        for s in i.reader.searcher().segment_readers() {
            segments.push(format!("{}:{}", s.segment_id().uuid_string(), s.num_deleted_docs()));
        }
        segments.push("|".into());
    }
    (segments, vectors.map_or(0, |v| v.generation()))
}

impl LineIndex {
    /// The page `offset .. offset + k` of `session`'s list (see [`HybridSession`]): from what it
    /// holds, or after fusing a wider window with `vectors` (None = no vector set). The counts
    /// are the last expansion's; `has_more` says whether a page follows. Fails with a stale
    /// session error when the index or the vector set changed since the session's first page.
    pub fn hybrid_page(
        &self,
        session: &mut HybridSession,
        offset: usize,
        k: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        check_k(k)?;
        let started = std::time::Instant::now();
        let stamp = session_stamp(self, vectors);
        match &session.stamp {
            Some(s) if *s != stamp => {
                return Err(Error::Unsupported(
                    "hybrid search: stale session: the index or the vector set changed since its first page; start a new session".into(),
                ))
            }
            Some(_) => {}
            None => session.stamp = Some(stamp),
        }
        let want = offset.saturating_add(k);
        while session.hits.len() < want && !session.exhausted {
            let window = if session.window == 0 {
                want.max(2 * k).max(SESSION_FIRST_WINDOW)
            } else {
                want.max(2 * session.window)
            }
            .min(seforim_semantic::MAX_K);
            let win = self.fused_window(&session.request, window, vectors, cancel.clone())?;
            let longer = win.longer();
            let truncated = win.truncated();
            let mut added = 0;
            for hit in win.hits {
                added += usize::from(session.hold(hit, &win.line_ids));
            }
            // Every line fused is in (the list is no longer than the window), the cap is
            // reached, or a wider window added nothing new.
            session.exhausted = !longer
                || win.asked >= seforim_semantic::MAX_K
                || session.request.order == HybridOrder::Books
                || (added == 0 && session.window != 0);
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
        result.has_more = end < session.hits.len() || !session.exhausted;
        result.truncated = session.truncated;
        result.latency_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }
}

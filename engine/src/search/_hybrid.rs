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
//!    is read from the index (its first live line, [`LineIndex::book_first_positions`]).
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
    /// `order: books` only: the fused list was longer than the part ordered
    /// (`seforim_semantic::MAX_K` lines), so lines past it are left out.
    pub order_truncated: bool,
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

impl LineIndex {
    /// Runs `request`: the full-text search here, the semantic search in `vectors` (None = no
    /// vector set: the full-text lines alone, ranked by the same coordinator), one ranked
    /// page of both. Stops with [`Error::Cancelled`] once `cancel` is cancelled.
    pub fn hybrid_search(
        &self,
        request: &HybridSearchRequest,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        let started = std::time::Instant::now();
        let cancel = cancel.unwrap_or_default();
        let semantic_error = |e: seforim_semantic::Error| match e {
            seforim_semantic::Error::Cancelled => Error::Cancelled,
            e => Error::Unsupported(format!("hybrid search: {e}")),
        };
        let full_text = match (&request.full_text, &request.full_text_request) {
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
        };
        let mut semantic = request.semantic.clone();
        if semantic.books.is_none() {
            semantic.books = full_text.as_ref().and_then(|r| r.books.clone());
        }
        // Checked before the full-text side runs.
        if semantic.k == 0 || semantic.k > seforim_semantic::MAX_K {
            return Err(Error::Unsupported(format!(
                "hybrid search: k must be 1..={}, not {}",
                seforim_semantic::MAX_K,
                semantic.k
            )));
        }
        let ordered = request.order == HybridOrder::Books;
        let page = (semantic.offset, semantic.k);
        if ordered {
            // The whole list is fused first; the page is cut after ordering.
            semantic.offset = 0;
            semantic.k = seforim_semantic::MAX_K;
        }
        let pool = request
            .lexical_pool
            .unwrap_or(if ordered {
                MAX_LEXICAL_POOL
            } else {
                semantic.offset.saturating_add(semantic.k.saturating_mul(2))
            })
            .min(MAX_LEXICAL_POOL);

        // 1. The full-text side (unless the search is semantic only), run on this thread while
        //    the semantic side embeds and scans on another (`hybrid_search_with`).
        let mut side: Option<(HashMap<(u64, u64), u64>, u64, SearchInfo)> = None;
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
                    let best = best_by_score(scores, pool);
                    let keys: Vec<u64> = best.iter().map(|&i| found.hits[i].line_id).collect();
                    let columns = &request.columns;
                    let line_index: Vec<Option<u64>> = match &columns.line_index {
                        Some(name) => column(self, name, &keys)?,
                        None => {
                            let books = best.iter().map(|&i| found.hits[i].book_id).collect();
                            let first = self.book_first_positions(&books)?;
                            best.iter()
                                .map(|&i| {
                                    let hit = &found.hits[i];
                                    first.get(&hit.book_id).and_then(|&f| hit.position.checked_sub(f))
                                })
                                .collect()
                        }
                    };
                    let section = columns
                        .section
                        .as_deref()
                        .map(|n| column(self, n, &keys))
                        .transpose()?;
                    let line_hash = columns
                        .line_hash
                        .as_deref()
                        .map(|n| column(self, n, &keys))
                        .transpose()?;
                    let text = columns
                        .text
                        .as_deref()
                        .map(|n| self.stored_text(n, &keys))
                        .transpose()?;
                    let mut lexical = Vec::with_capacity(best.len());
                    let mut line_ids = HashMap::with_capacity(best.len());
                    for (j, &i) in best.iter().enumerate() {
                        let Some(line) = line_index[j] else { continue };
                        let hit = found.hits[i];
                        // The semantic key holds 32-bit book ids and line indexes: a line outside it
                        // (a footnote's virtual notes book, a user document) is left out of the list.
                        if hit.book_id > u64::from(u32::MAX) || line > u64::from(u32::MAX) {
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
        let mut hits = result.hits;
        let mut order_truncated = false;
        if ordered {
            order_truncated = result.group_count.unwrap_or(result.total) as usize > hits.len();
            let rank: HashMap<u64, usize> = request
                .book_order
                .iter()
                .enumerate()
                .map(|(i, &b)| (b, i))
                .collect();
            hits.sort_by_key(|h| {
                (
                    rank.get(&h.book_id).copied().unwrap_or(usize::MAX),
                    h.book_id,
                    h.line_index,
                )
            });
            hits = hits.into_iter().skip(page.0).take(page.1).collect();
        }
        Ok(HybridSearchResult {
            hits: hits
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
                .collect(),
            total: result.total,
            group_count: result.group_count,
            mode: result.mode,
            semantic_available: result.semantic_available,
            fallback_reason: result.fallback_reason,
            generation: result.generation,
            fulltext_total,
            fulltext_candidates: lexical_count as u32,
            order_truncated,
            fulltext: info,
            has_more: page.0.saturating_add(page.1) < result.group_count.unwrap_or(result.total) as usize,
            latency_ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// The first window a session fuses: twice the first page, at least this.
const SESSION_FIRST_WINDOW: usize = 100;

/// One combined result list paged in order, as Otzaria's semantic pagination session: the pages
/// continue the lines already shown, so none repeats or is skipped although a wider window
/// fuses into another order. A page past what the session holds fuses a wider window (each
/// expansion doubles it, up to `seforim_semantic::MAX_K` lines): the lines shown keep their
/// places, the rest come in the new window's order without the lines already held. New votes
/// rank the lines not yet shown again. Holds no index or vector set: each page is given them.
#[derive(Debug, Clone)]
pub struct HybridSession {
    request: HybridSearchRequest,
    /// The list so far, in order; `shown` of them were on a page.
    hits: Vec<HybridHit>,
    shown: usize,
    /// Every line in `hits`, with the lines grouped under them.
    held: std::collections::HashSet<(u64, u64)>,
    /// The window the last expansion fused (0 = none yet).
    window: usize,
    /// No wider window can add a line.
    exhausted: bool,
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
            held: Default::default(),
            window: 0,
            exhausted: false,
            last: None,
        }
    }

    /// Replaces the votes: the lines not yet shown are ranked again at the next page.
    pub fn set_votes(&mut self, votes: Vec<Vote>) {
        self.request.semantic.votes = votes;
        for h in self.hits.drain(self.shown..) {
            self.held.remove(&(h.book_id, h.line_index));
            for m in &h.merged {
                self.held.remove(&(m.book_id, m.line_index));
            }
        }
        self.window = self.shown;
        self.exhausted = false;
    }

    fn hold(&mut self, hit: HybridHit) {
        if self.held.contains(&(hit.book_id, hit.line_index)) {
            return;
        }
        self.held.insert((hit.book_id, hit.line_index));
        for m in &hit.merged {
            self.held.insert((m.book_id, m.line_index));
        }
        self.hits.push(hit);
    }
}

impl LineIndex {
    /// The page `offset .. offset + k` of `session`'s list (see [`HybridSession`]): from what it
    /// holds, or after fusing a wider window with `vectors` (None = no vector set). The counts
    /// are the last expansion's; `has_more` (here: `total`/`group_count` past the page or a
    /// wider window possible) is read with [`HybridSession::has_more`].
    pub fn hybrid_page(
        &self,
        session: &mut HybridSession,
        offset: usize,
        k: usize,
        vectors: Option<&seforim_semantic::Engine>,
        cancel: Option<CancelToken>,
    ) -> Result<HybridSearchResult> {
        if k == 0 || k > seforim_semantic::MAX_K {
            return Err(Error::Unsupported(format!(
                "hybrid search: k must be 1..={}, not {k}",
                seforim_semantic::MAX_K
            )));
        }
        let started = std::time::Instant::now();
        let want = offset.saturating_add(k);
        while session.hits.len() < want && !session.exhausted {
            let ordered = session.request.order == HybridOrder::Books;
            let window = if ordered {
                seforim_semantic::MAX_K
            } else if session.window == 0 {
                want.max(2 * k).max(SESSION_FIRST_WINDOW)
            } else {
                want.max(2 * session.window)
            }
            .min(seforim_semantic::MAX_K);
            let mut request = session.request.clone();
            request.semantic.offset = 0;
            request.semantic.k = window;
            let result = self.hybrid_search(&request, vectors, cancel.clone())?;
            let lines = result.group_count.unwrap_or(result.total) as usize;
            session.exhausted = window >= seforim_semantic::MAX_K || lines < window;
            session.window = window;
            for hit in result.hits.iter().cloned() {
                session.hold(hit);
            }
            session.last = Some(HybridSearchResult { hits: Vec::new(), ..result });
        }
        session.shown = session.shown.max(want.min(session.hits.len()));
        let mut result = session.last.clone().ok_or_else(|| {
            Error::Unsupported("hybrid search: the session found nothing".into())
        })?;
        result.hits = session.hits.iter().skip(offset).take(k).cloned().collect();
        result.has_more = session.has_more(offset + result.hits.len());
        result.latency_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }
}

impl HybridSession {
    /// More lines after `offset + shown_count`: held, or a wider window may add some.
    pub fn has_more(&self, end: usize) -> bool {
        end < self.hits.len() || !self.exhausted
    }

    /// The lines held so far.
    pub fn held(&self) -> usize {
        self.hits.len()
    }
}

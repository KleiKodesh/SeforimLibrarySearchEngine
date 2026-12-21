//! Combined search: one query through the full-text engine AND SeforimSemanticSearch, one
//! ranked list scored from both (`se_sss_combined_*`). Opt-in like the rest of this crate
//! (not shipped); kept apart from the full-text C ABI and from the submodule.
//!
//! How it runs:
//! 1. `se_sss_combined_search` runs the full-text search (the host's `SearchOptions`, in
//!    relevance order) and the semantic search (`query`), both over the same `books`, and keeps
//!    each side's best `fulltext_pool` / `semantic_pool` candidates.
//! 2. Full-text hits carry a line id, semantic hits a `(book_id, line_index)`. The engine holds
//!    no `lineIndex` (the host's database does), so `se_sss_combined_need_lines` lists the
//!    full-text candidates' line ids and the host answers with `se_sss_combined_add_lines`.
//!    A line the host does not map stays a full-text-only hit (`line_index` null).
//! 3. `se_sss_combined_page` fuses the two lists (once; again after more lines are added),
//!    one hit per line (deduplicated by book + line), and returns a page of it.
//!
//! Fusion (`fusion.mode`):
//! - `rrf` (default): weighted reciprocal-rank fusion, `w_ft / (k + rank_ft) + w_sem / (k +
//!   rank_sem)` (ranks from 1; a side that did not find the line adds 0; `k` 60). Rank based,
//!   so it needs no common scale between BM25-like relevance scores and cosine similarities,
//!   and it works when the full-text side has no scores (catalog order fallback).
//! - `blend`: `w_ft * n_ft + w_sem * n_sem`, each side's score min-max normalised over its own
//!   candidates to 0..=1 (all equal: 1; a side without scores: by rank, first 1, last 0; a
//!   side that did not find the line: 0).
//!
//! Ties: found by both first, then the better rank on either side, then book, line.

use std::collections::HashMap;
use std::ffi::c_char;
use std::ptr;

use seforim_engine::{CancelToken, LineIndex, ResultsOrder, SearchOptions};
use seforim_semantic::{CancellationToken, Engine, Error, SearchRequest, MAX_K};
use serde::{Deserialize, Serialize};

use crate::sss::{engine, out, sss_guard, token, Failure};
use engine_ffi::in_value;

/// The most full-text candidates one combined search keeps.
const MAX_FULLTEXT_POOL: usize = 100_000;

fn default_pool() -> usize {
    200
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FusionMode {
    #[default]
    Rrf,
    Blend,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Fusion {
    pub mode: FusionMode,
    /// RRF's rank constant.
    pub rrf_k: f64,
    pub fulltext_weight: f64,
    pub semantic_weight: f64,
}

impl Default for Fusion {
    fn default() -> Self {
        Fusion { mode: FusionMode::Rrf, rrf_k: 60.0, fulltext_weight: 1.0, semantic_weight: 1.0 }
    }
}

impl Fusion {
    fn check(&self) -> Result<(), String> {
        let weight = |w: f64| w.is_finite() && w >= 0.0;
        if !weight(self.fulltext_weight) || !weight(self.semantic_weight) {
            return Err("fusion weights must be finite and >= 0".into());
        }
        if self.fulltext_weight == 0.0 && self.semantic_weight == 0.0 {
            return Err("fusion weights cannot both be 0".into());
        }
        if !(self.rrf_k.is_finite() && self.rrf_k >= 0.0) {
            return Err("fusion.rrf_k must be finite and >= 0".into());
        }
        Ok(())
    }
}

/// The combined request (the full-text `SearchOptions` cross as their own argument).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CombinedRequest {
    /// The semantic side's query text.
    query: String,
    /// Books both sides may search; absent = the full-text options' `books`, else every book.
    #[serde(default)]
    books: Option<Vec<u64>>,
    #[serde(default = "default_pool")]
    fulltext_pool: usize,
    #[serde(default = "default_pool")]
    semantic_pool: usize,
    #[serde(default)]
    fusion: Fusion,
}

/// Only the public `SearchOptions` form (with `terms`) is taken.
#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    terms: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FtHit {
    pub line_id: u64,
    pub book_id: u64,
    pub position: u64,
    pub score: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SemHit {
    pub book_id: u64,
    pub line_index: u64,
    pub window: u8,
    pub score: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FoundBy {
    Both,
    Fulltext,
    Semantic,
}

/// One line of the fused list.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CombinedHit {
    pub book_id: u64,
    /// The line's `lineIndex` in its book; null for a full-text line the host did not map.
    pub line_index: Option<u64>,
    /// The full-text side's line id (null when only the semantic side found it).
    pub line_id: Option<u64>,
    /// The full-text side's catalog position.
    pub position: Option<u64>,
    pub found_by: FoundBy,
    /// The fused score the list is ordered by (higher first).
    pub score: f64,
    /// 1-based rank among the full-text candidates.
    pub fulltext_rank: Option<u32>,
    /// The full-text relevance score (null when that side ran in catalog order).
    pub fulltext_score: Option<f32>,
    pub semantic_rank: Option<u32>,
    pub semantic_score: Option<f32>,
    /// The window of the line whose vector matched.
    pub semantic_window: Option<u8>,
}

/// A combined search: both sides' candidates, the host's line map and the fused list.
pub struct Combined {
    ft: Vec<FtHit>,
    sem: Vec<SemHit>,
    lines: HashMap<u64, u64>,
    fusion: Fusion,
    fulltext_total: u64,
    fulltext_relevance: bool,
    semantic_available: bool,
    fallback_reason: Option<String>,
    generation: u64,
    fused: Option<Vec<CombinedHit>>,
}

#[derive(Serialize)]
struct Page<'a> {
    hits: &'a [CombinedHit],
    /// Lines in the fused list.
    total: u64,
    /// Every full-text hit (the candidates are its first `fulltext_pool`).
    fulltext_total: u64,
    fulltext_candidates: u64,
    semantic_candidates: u64,
    /// False when the full-text side could not rank by relevance (an index without the
    /// positions the query needs): its candidates are then in catalog order, with no scores.
    fulltext_relevance: bool,
    semantic_available: bool,
    fallback_reason: Option<&'a str>,
    generation: u64,
    /// Full-text candidates the host has not mapped to a line index.
    unmapped_lines: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Line(u64, u64),
    Unmapped(u64),
}

/// Fuses the two candidate lists (each best first) into one list, best first.
pub(crate) fn fuse(ft: &[FtHit], sem: &[SemHit], lines: &HashMap<u64, u64>, fusion: &Fusion) -> Vec<CombinedHit> {
    let mut out: Vec<CombinedHit> = Vec::with_capacity(ft.len() + sem.len());
    let mut at: HashMap<Key, usize> = HashMap::with_capacity(ft.len() + sem.len());
    let mut ft_rank = 0u32;
    for h in ft {
        let line_index = lines.get(&h.line_id).copied();
        let key = line_index.map_or(Key::Unmapped(h.line_id), |li| Key::Line(h.book_id, li));
        if at.contains_key(&key) {
            continue;
        }
        ft_rank += 1;
        at.insert(key, out.len());
        out.push(CombinedHit {
            book_id: h.book_id,
            line_index,
            line_id: Some(h.line_id),
            position: Some(h.position),
            found_by: FoundBy::Fulltext,
            score: 0.0,
            fulltext_rank: Some(ft_rank),
            fulltext_score: h.score,
            semantic_rank: None,
            semantic_score: None,
            semantic_window: None,
        });
    }
    let mut sem_rank = 0u32;
    for h in sem {
        let key = Key::Line(h.book_id, h.line_index);
        match at.get(&key) {
            Some(&i) if out[i].semantic_rank.is_some() => continue, // another window of a line taken
            Some(&i) => {
                sem_rank += 1;
                let o = &mut out[i];
                o.found_by = FoundBy::Both;
                o.semantic_rank = Some(sem_rank);
                o.semantic_score = Some(h.score);
                o.semantic_window = Some(h.window);
            }
            None => {
                sem_rank += 1;
                at.insert(key, out.len());
                out.push(CombinedHit {
                    book_id: h.book_id,
                    line_index: Some(h.line_index),
                    line_id: None,
                    position: None,
                    found_by: FoundBy::Semantic,
                    score: 0.0,
                    fulltext_rank: None,
                    fulltext_score: None,
                    semantic_rank: Some(sem_rank),
                    semantic_score: Some(h.score),
                    semantic_window: Some(h.window),
                });
            }
        }
    }
    let ft_norm = Normaliser::of(out.iter().filter_map(|h| h.fulltext_rank.map(|_| h.fulltext_score)), ft_rank as usize);
    let sem_norm = Normaliser::of(out.iter().filter_map(|h| h.semantic_score.map(Some)), sem_rank as usize);
    for h in &mut out {
        let side = |rank: Option<u32>, score: Option<f32>, weight: f64, norm: &Normaliser| -> f64 {
            let Some(rank) = rank else { return 0.0 };
            weight
                * match fusion.mode {
                    FusionMode::Rrf => 1.0 / (fusion.rrf_k + rank as f64),
                    FusionMode::Blend => norm.value(rank, score),
                }
        };
        h.score = side(h.fulltext_rank, h.fulltext_score, fusion.fulltext_weight, &ft_norm)
            + side(h.semantic_rank, h.semantic_score, fusion.semantic_weight, &sem_norm);
    }
    out.sort_by(|a, b| {
        let best = |h: &CombinedHit| h.fulltext_rank.unwrap_or(u32::MAX).min(h.semantic_rank.unwrap_or(u32::MAX));
        b.score
            .total_cmp(&a.score)
            .then_with(|| (b.found_by == FoundBy::Both).cmp(&(a.found_by == FoundBy::Both)))
            .then_with(|| best(a).cmp(&best(b)))
            .then_with(|| a.book_id.cmp(&b.book_id))
            .then_with(|| a.line_index.cmp(&b.line_index))
            .then_with(|| a.line_id.cmp(&b.line_id))
    });
    out
}

/// Min-max normalisation of one side's scores; by rank when the side has no scores.
struct Normaliser {
    range: Option<(f64, f64)>,
    count: usize,
}

impl Normaliser {
    fn of(scores: impl Iterator<Item = Option<f32>>, count: usize) -> Self {
        let mut range: Option<(f64, f64)> = None;
        let mut all = true;
        for s in scores {
            match s {
                Some(s) if s.is_finite() => {
                    let s = s as f64;
                    range = Some(range.map_or((s, s), |(lo, hi)| (lo.min(s), hi.max(s))));
                }
                _ => all = false,
            }
        }
        Normaliser { range: if all { range } else { None }, count }
    }

    fn value(&self, rank: u32, score: Option<f32>) -> f64 {
        match (self.range, score) {
            (Some((lo, hi)), Some(s)) if hi > lo => (s as f64 - lo) / (hi - lo),
            (Some(_), Some(_)) => 1.0,
            _ if self.count <= 1 => 1.0,
            _ => 1.0 - (rank.saturating_sub(1) as f64) / ((self.count - 1) as f64),
        }
    }
}

fn fulltext_failure(e: seforim_engine::Error) -> Failure {
    match e {
        seforim_engine::Error::Cancelled => Failure::Api(Error::Cancelled),
        e => Failure::FullText(e.to_string()),
    }
}

unsafe fn combined<'a>(c: *mut Combined) -> Result<&'a mut Combined, Failure> {
    c.as_mut().ok_or_else(|| "null combined search".into())
}

/// Runs a combined search. `fulltext` is the full-text `SearchOptions` exactly as `se_search`
/// takes them (the form with `terms`; their `order` is replaced by relevance); `request` is
/// `{"query", "books"?, "fulltext_pool"? (200, 1..=100000), "semantic_pool"? (200,
/// 1..=10000), "fusion"?: {"mode": "rrf" | "blend", "rrf_k"? (60), "fulltext_weight"? (1),
/// "semantic_weight"? (1)}}`. `books` filters both sides; it may instead come from the
/// full-text options' `books` (both given: they must be equal). The result holds copies only:
/// the index and the engine may close after. Free with `se_sss_combined_free`. Null on error
/// (a full-text failure has kind `fulltext`; a cancel of either token: `cancelled`).
///
/// # Safety
/// `index` (a library index handle) and `engine_` live; both requests valid for their lengths;
/// `fulltext_cancel` (`se_cancel_token_new`) and `cancel` (`se_sss_cancel_new`) null or live.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_sss_combined_search(
    index: *const LineIndex,
    fulltext: *const u8,
    fulltext_len: usize,
    engine_: *const Engine,
    request: *const u8,
    request_len: usize,
    fulltext_cancel: *const CancelToken,
    cancel: *const CancellationToken,
) -> *mut Combined {
    sss_guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let engine = engine(engine_)?;
        let r: CombinedRequest = in_value(request, request_len)?;
        r.fusion.check()?;
        if !(1..=MAX_FULLTEXT_POOL).contains(&r.fulltext_pool) {
            return Err(format!("fulltext_pool must be 1..={MAX_FULLTEXT_POOL}").into());
        }
        if !(1..=MAX_K).contains(&r.semantic_pool) {
            return Err(format!("semantic_pool must be 1..={MAX_K}").into());
        }
        let probe: Probe = in_value(fulltext, fulltext_len)?;
        if probe.terms.is_none() {
            return Err("the full-text request must be SearchOptions (with \"terms\")".into());
        }
        let mut options: SearchOptions = in_value(fulltext, fulltext_len)?;
        let books = match (r.books, options.books.take()) {
            (Some(a), Some(b)) if a != b => return Err("books differ between the request and the full-text options".into()),
            (a, b) => a.or(b),
        };
        options.books = books.clone();
        options.order = ResultsOrder::Relevance;

        let sss_cancel = token(cancel);
        if sss_cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        let ft_cancel = fulltext_cancel.as_ref().cloned();
        let result = index.search_options_cancellable(&options, ft_cancel).map_err(fulltext_failure)?;
        let fulltext_total = result.hits.len() as u64;
        let scores = result.scores();
        let ft: Vec<FtHit> = result
            .hits
            .iter()
            .take(r.fulltext_pool)
            .enumerate()
            .map(|(i, h)| FtHit {
                line_id: h.line_id,
                book_id: h.book_id,
                position: h.position,
                score: scores.and_then(|s| s.get(i).copied()),
            })
            .collect();
        let fulltext_relevance = scores.is_some();
        drop(result);

        let semantic = engine.search(
            &SearchRequest { query: r.query, k: r.semantic_pool, offset: 0, books },
            &sss_cancel,
        )?;
        let sem = semantic
            .hits
            .iter()
            .map(|h| SemHit { book_id: h.book_id, line_index: h.line_index, window: h.window, score: h.score })
            .collect();
        Ok(Box::into_raw(Box::new(Combined {
            ft,
            sem,
            lines: HashMap::new(),
            fusion: r.fusion,
            fulltext_total,
            fulltext_relevance,
            semantic_available: semantic.semantic_available,
            fallback_reason: semantic.fallback_reason,
            generation: semantic.generation,
            fused: None,
        })))
    })
}

/// The full-text candidates' line ids the host has not mapped yet (`[line_id, ...]`, best
/// first): answer with `se_sss_combined_add_lines`.
///
/// # Safety
/// `c` live, not used by another thread during the call.
#[no_mangle]
pub unsafe extern "C" fn se_sss_combined_need_lines(c: *mut Combined) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let c = combined(c)?;
        let mut seen = std::collections::HashSet::new();
        let need: Vec<u64> = c
            .ft
            .iter()
            .map(|h| h.line_id)
            .filter(|id| !c.lines.contains_key(id) && seen.insert(*id))
            .collect();
        out(&need)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lines {
    /// `[[line_id, line_index], ...]`.
    lines: Vec<(u64, u64)>,
}

/// The host's line indexes of full-text lines: `{"lines": [[line_id, line_index], ...]}`.
/// The fused list is made again at the next page. 0, or -1 on error.
///
/// # Safety
/// `c` live, not used by another thread during the call; `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_combined_add_lines(c: *mut Combined, request: *const u8, request_len: usize) -> i32 {
    sss_guard(-1, || {
        let c = combined(c)?;
        let r: Lines = in_value(request, request_len)?;
        if !r.lines.is_empty() {
            c.lines.extend(r.lines);
            c.fused = None;
        }
        Ok(0)
    })
}

/// Hits `[offset, offset + count)` of the fused list with the search's facts: `{"hits":
/// [{"book_id", "line_index", "line_id", "position", "found_by": "both" | "fulltext" |
/// "semantic", "score", "fulltext_rank", "fulltext_score", "semantic_rank", "semantic_score",
/// "semantic_window"}...], "total", "fulltext_total", "fulltext_candidates",
/// "semantic_candidates", "fulltext_relevance", "semantic_available", "fallback_reason",
/// "generation", "unmapped_lines"}`.
///
/// # Safety
/// `c` live, not used by another thread during the call.
#[no_mangle]
pub unsafe extern "C" fn se_sss_combined_page(c: *mut Combined, offset: u64, count: u64) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let c = combined(c)?;
        if c.fused.is_none() {
            c.fused = Some(fuse(&c.ft, &c.sem, &c.lines, &c.fusion));
        }
        let fused = c.fused.as_deref().unwrap_or_default();
        let start = usize::try_from(offset).unwrap_or(usize::MAX).min(fused.len());
        let end = start.saturating_add(usize::try_from(count).unwrap_or(usize::MAX)).min(fused.len());
        let mut seen = std::collections::HashSet::new();
        let unmapped = c.ft.iter().filter(|h| !c.lines.contains_key(&h.line_id) && seen.insert(h.line_id)).count();
        out(&Page {
            hits: &fused[start..end],
            total: fused.len() as u64,
            fulltext_total: c.fulltext_total,
            fulltext_candidates: c.ft.len() as u64,
            semantic_candidates: c.sem.len() as u64,
            fulltext_relevance: c.fulltext_relevance,
            semantic_available: c.semantic_available,
            fallback_reason: c.fallback_reason.as_deref(),
            generation: c.generation,
            unmapped_lines: unmapped as u64,
        })
    })
}

/// # Safety
/// `c` from `se_sss_combined_search`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_combined_free(c: *mut Combined) {
    if !c.is_null() {
        drop(Box::from_raw(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ft(line_id: u64, book_id: u64, score: Option<f32>) -> FtHit {
        FtHit { line_id, book_id, position: line_id, score }
    }

    fn sem(book_id: u64, line_index: u64, score: f32) -> SemHit {
        SemHit { book_id, line_index, window: 0, score }
    }

    #[test]
    fn rrf_dedupes_and_ranks_lines_found_by_both_first() {
        let fts = [ft(10, 1, Some(5.0)), ft(11, 1, Some(3.0)), ft(12, 2, Some(1.0))];
        let sems = [sem(2, 7, 0.9), sem(1, 1, 0.8), sem(1, 1, 0.7), sem(3, 0, 0.5)];
        let lines = HashMap::from([(10, 0), (11, 1), (12, 7)]);
        let out = fuse(&fts, &sems, &lines, &Fusion::default());
        assert_eq!(out.len(), 4, "book 1 line 1 and book 2 line 7 deduped, a second window dropped");
        assert_eq!(out[0].found_by, FoundBy::Both);
        assert_eq!(out[1].found_by, FoundBy::Both);
        // (2,7): ft rank 3 + sem rank 1 -> 1/63+1/61 just above (1,1): ft rank 2 + sem rank 2 -> 2/62
        assert_eq!((out[0].book_id, out[0].line_index), (2, Some(7)));
        assert_eq!((out[1].book_id, out[1].line_index), (1, Some(1)));
        assert_eq!(out[1].fulltext_rank, Some(2));
        assert_eq!(out[1].semantic_rank, Some(2));
        assert_eq!(out[1].fulltext_score, Some(3.0));
        assert_eq!(out[1].semantic_score, Some(0.8));
        assert_eq!(out[1].line_id, Some(11));
        assert_eq!(out[0].semantic_window, Some(0));
        assert_eq!(out[2].found_by, FoundBy::Fulltext);
        assert_eq!(out[3].found_by, FoundBy::Semantic);
        assert_eq!(out[3].semantic_rank, Some(3), "ranks count lines, not windows");
        assert!((out[0].score - (1.0 / 63.0 + 1.0 / 61.0)).abs() < 1e-12);
        assert!((out[1].score - 2.0 / 62.0).abs() < 1e-12);
    }

    #[test]
    fn unmapped_full_text_lines_stay_apart() {
        let fts = [ft(10, 1, None)];
        let sems = [sem(1, 0, 0.9)];
        let out = fuse(&fts, &sems, &HashMap::new(), &Fusion::default());
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|h| h.found_by != FoundBy::Both));
        assert_eq!(out.iter().find(|h| h.line_id == Some(10)).unwrap().line_index, None);
    }

    #[test]
    fn weights_steer_the_order() {
        let fts = [ft(10, 1, Some(2.0))];
        let sems = [sem(5, 5, 0.9)];
        let lines = HashMap::from([(10, 0)]);
        let semantic_first = Fusion { fulltext_weight: 0.5, ..Fusion::default() };
        assert_eq!(fuse(&fts, &sems, &lines, &semantic_first)[0].found_by, FoundBy::Semantic);
        let fulltext_first = Fusion { semantic_weight: 0.5, ..Fusion::default() };
        assert_eq!(fuse(&fts, &sems, &lines, &fulltext_first)[0].found_by, FoundBy::Fulltext);
        let only_semantic = Fusion { fulltext_weight: 0.0, ..Fusion::default() };
        let out = fuse(&fts, &sems, &lines, &only_semantic);
        assert_eq!(out.iter().find(|h| h.found_by == FoundBy::Fulltext).unwrap().score, 0.0);
    }

    #[test]
    fn blend_normalises_each_side() {
        let fts = [ft(10, 1, Some(9.0)), ft(11, 1, Some(5.0)), ft(12, 1, Some(1.0))];
        let sems = [sem(1, 2, 0.6), sem(1, 0, 0.2)];
        let lines = HashMap::from([(10, 0), (11, 1), (12, 2)]);
        let blend = Fusion { mode: FusionMode::Blend, ..Fusion::default() };
        let out = fuse(&fts, &sems, &lines, &blend);
        let score = |li| out.iter().find(|h| h.line_index == Some(li)).unwrap().score;
        assert!((score(0) - (1.0 + 0.0)).abs() < 1e-9);
        assert!((score(1) - 0.5).abs() < 1e-9);
        assert!((score(2) - (0.0 + 1.0)).abs() < 1e-9);
        // no full-text scores (catalog order): by rank
        let fts = [ft(10, 1, None), ft(11, 1, None), ft(12, 1, None)];
        let out = fuse(&fts, &[], &lines, &blend);
        let scores: Vec<f64> = out.iter().map(|h| h.score).collect();
        assert_eq!(scores, vec![1.0, 0.5, 0.0]);
    }

    #[test]
    fn fusion_options_are_checked() {
        assert!(Fusion::default().check().is_ok());
        assert!(Fusion { fulltext_weight: 0.0, semantic_weight: 0.0, ..Fusion::default() }.check().is_err());
        assert!(Fusion { fulltext_weight: -1.0, ..Fusion::default() }.check().is_err());
        assert!(Fusion { rrf_k: f64::NAN, ..Fusion::default() }.check().is_err());
    }
}

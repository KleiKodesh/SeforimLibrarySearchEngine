//! Otzaria's `semantic_nearest` (otzaria_search_engine 7.6.1, `SearchEngine::semantic_nearest`):
//! the lines nearest to one or more points (vectors of the set's width; the host embeds a text
//! point with its query model, as a query or a passage, first). Each point's exact scan keeps
//! `top_k` vectors under the book filter; then either every point's lines in their own list
//! ([`NearestPool::PerPoint`]), or one pool ([`NearestPool::Best`]): each vector once, scored
//! for every point when there are several (a point that missed the vector's top-k can still
//! score it best), the best `max_candidates` kept, resolved to lines with the point that
//! scores each best and, with `rescore`, every point's score. Excluded spans and lines under
//! `min_score` are dropped after resolution.

use std::sync::atomic::AtomicBool;

use seforim_vectors::CHUNK_BORROWED;
use seforim_vectors::scan::{SlotRef, VectorHit};
use seforim_vectors::set::{
    CandidateResolver, LineHit, LineSearch, Resolved, ScannedLines, SegmentSet,
    DEFAULT_WINDOW_PENALTY,
};
use serde::{Deserialize, Serialize};

/// Otzaria's `MAX_NEAREST_POINTS`.
pub const MAX_NEAREST_POINTS: usize = 64;
/// Otzaria's `MAX_NEAREST_TOP_K`.
pub const MAX_NEAREST_TOP_K: u32 = 2_000;
/// Otzaria's `MAX_NEAREST_CANDIDATES`.
pub const MAX_NEAREST_CANDIDATES: u32 = 5_000;
/// Otzaria's `SCORE_BATCH`: slots scored at a time, to bound scratch space.
const SCORE_BATCH: usize = 4096;

/// Otzaria's `SemanticPool`: JSON `"best"` / `"per_point"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NearestPool {
    /// One list: every line any point found, once, at its best score over the points.
    #[default]
    Best,
    /// One list per point, in the order the points were given.
    PerPoint,
}

/// Lines never returned (Otzaria's `SemanticLineSpan`, by the host's line ids): the lines of
/// `book_id` whose id is `from_line ..= to_line`, such as the passage the points came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSpan {
    pub book_id: u64,
    pub from_line: u64,
    pub to_line: u64,
}

/// What [`crate::semantic::SemanticIndex::semantic_nearest`] searches for (Otzaria's
/// `SemanticNearestInput` without its points; JSON at the C ABI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NearestOptions {
    /// Vectors each point's scan keeps, 1 to [`MAX_NEAREST_TOP_K`].
    pub top_k: u32,
    /// Only these host books (Otzaria's `facets` + `book_paths`, resolved by the host). None:
    /// every book; an empty list is refused, as Otzaria refuses it.
    pub books: Option<Vec<u64>>,
    pub exclude: Vec<LineSpan>,
    /// Lines scoring under it are dropped.
    pub min_score: Option<f32>,
    pub pool: NearestPool,
    /// [`NearestPool::Best`] only: the most vectors pooled before resolving, 1 to
    /// [`MAX_NEAREST_CANDIDATES`]; the best-scored are kept.
    pub max_candidates: u32,
    /// [`NearestPool::Best`] only: every line scored against every point (`point_scores`).
    pub rescore: bool,
    /// Scan threads (0: Otzaria's default).
    pub threads: usize,
    /// Otzaria's default ranking's window / alias penalties.
    pub window_penalty: f32,
    pub alias_penalty: f32,
    /// As [`seforim_vectors::set::LineSearch::otzaria_compat`].
    pub otzaria_compat: bool,
}

impl Default for NearestOptions {
    fn default() -> Self {
        NearestOptions {
            top_k: 10,
            books: None,
            exclude: Vec::new(),
            min_score: None,
            pool: NearestPool::Best,
            max_candidates: 1_000,
            rescore: false,
            threads: 0,
            window_penalty: DEFAULT_WINDOW_PENALTY,
            alias_penalty: DEFAULT_WINDOW_PENALTY,
            otzaria_compat: false,
        }
    }
}

/// One line found (Otzaria's `SemanticNearestHit`; the host reads title, reference and
/// ordinal from its catalog).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NearestHit {
    pub line_id: u64,
    pub book_id: u64,
    /// The line's similarity to the point that found it best, minus its window / alias penalty.
    pub score: f32,
    /// That point's index.
    pub point: u32,
    /// The occurrence's window (0 first, n the n-th, bit 31 an alias), Otzaria's `matched_window`.
    pub matched_window: u32,
    /// With `rescore`: the line's score for each point, in their order, under the same
    /// penalty; null where the set no longer holds the line's vector. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub point_scores: Vec<Option<f32>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

/// What a nearest search found (Otzaria's `SemanticNearestResponse`, without its timings).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NearestResult {
    /// [`NearestPool::Best`]: every line found, best first. Empty for per-point.
    pub hits: Vec<NearestHit>,
    /// [`NearestPool::PerPoint`]: one list per point, each best first. Empty for best.
    pub per_point: Vec<Vec<NearestHit>>,
    /// The set generation scanned.
    pub generation: u64,
    /// Vectors found that no live line of the admitted books holds.
    pub unresolved: u32,
    /// The best pool held more than `max_candidates` vectors and kept the best.
    pub truncated: bool,
    /// Not empty: nothing found yet; the host rows the resolver needs first
    /// (`add_semantic_rows`, then ask again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub need_rows: Vec<u64>,
}

fn invalid(message: String) -> seforim_vectors::Error {
    seforim_vectors::Error::Invalid(message)
}

/// Otzaria's checks of the input, and its points scaled to unit length.
pub fn check(points: &[Vec<f32>], dims: usize, options: &NearestOptions) -> seforim_vectors::Result<Vec<Vec<f32>>> {
    if points.is_empty() || points.len() > MAX_NEAREST_POINTS {
        return Err(invalid(format!("semantic_nearest takes 1 to {MAX_NEAREST_POINTS} points, not {}", points.len())));
    }
    if !(1..=MAX_NEAREST_TOP_K).contains(&options.top_k) {
        return Err(invalid(format!("top_k is 1 to {MAX_NEAREST_TOP_K}, not {}", options.top_k)));
    }
    if options.pool == NearestPool::Best && !(1..=MAX_NEAREST_CANDIDATES).contains(&options.max_candidates) {
        return Err(invalid(format!("max_candidates is 1 to {MAX_NEAREST_CANDIDATES}, not {}", options.max_candidates)));
    }
    if options.books.as_ref().is_some_and(|b| b.is_empty()) {
        return Err(invalid("books cannot be empty".into()));
    }
    points
        .iter()
        .enumerate()
        .map(|(index, vector)| {
            if vector.len() != dims {
                return Err(invalid(format!("point {index}: expected a {dims}-dimensional vector, got {}", vector.len())));
            }
            let norm = vector.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>().sqrt();
            if !norm.is_finite() || norm == 0.0 {
                return Err(invalid(format!("point {index}: a vector must contain finite values with at least one nonzero value")));
            }
            Ok(vector.iter().map(|&v| (f64::from(v) / norm) as f32).collect())
        })
        .collect()
}

/// A line's window / alias penalty.
fn line_penalty(chunk: u32, options: &NearestOptions) -> f32 {
    match chunk {
        0 => 0.0,
        CHUNK_BORROWED => options.alias_penalty,
        _ => options.window_penalty,
    }
}

/// The search over `set` (points already checked by [`check`]); `Err(rows)`: the host rows
/// the resolver needs first.
pub fn run(
    set: &SegmentSet,
    resolver: &dyn CandidateResolver,
    points: &[Vec<f32>],
    options: &NearestOptions,
    cancel: Option<&AtomicBool>,
) -> seforim_vectors::Result<std::result::Result<NearestResult, Vec<u64>>> {
    let search = LineSearch {
        k: options.top_k as usize,
        books: options.books.clone(),
        threads: options.threads,
        window_penalty: options.window_penalty,
        alias_penalty: options.alias_penalty,
        otzaria_compat: options.otzaria_compat,
    };
    let mut scans: Vec<ScannedLines> = Vec::with_capacity(points.len());
    for point in points {
        scans.push(set.scan_lines(point, resolver, &search, cancel)?);
    }
    let mut out = NearestResult { generation: set.generation(), ..Default::default() };
    let excluded = |line: &LineHit| {
        options
            .exclude
            .iter()
            .any(|s| s.book_id == line.book_id && (s.from_line..=s.to_line).contains(&line.line_id))
    };
    // lines of `scan` (cut nowhere), the hits none resolved counted; None: rows needed
    let mut lines_of = |scan: &ScannedLines| -> seforim_vectors::Result<std::result::Result<Vec<LineHit>, Vec<u64>>> {
        match scan.resolve(resolver, &search, false, cancel)? {
            Resolved::NeedRows(rows) => Ok(Err(rows)),
            Resolved::Done(r) => {
                let mut resolved = vec![false; scan.hits().len()];
                for line in &r.hits {
                    if let Some(seen) = resolved.get_mut(line.hit as usize) {
                        *seen = true;
                    }
                }
                out.unresolved += resolved.iter().filter(|r| !**r).count() as u32;
                Ok(Ok(r.hits))
            }
        }
    };
    let keep = |line: &LineHit| !excluded(line) && options.min_score.is_none_or(|least| line.score >= least);
    match options.pool {
        NearestPool::PerPoint => {
            let mut per_point = Vec::with_capacity(points.len());
            for (point, scan) in scans.iter().enumerate() {
                let lines = match lines_of(scan)? {
                    Ok(lines) => lines,
                    Err(rows) => return Ok(Err(rows)),
                };
                per_point.push(
                    lines
                        .into_iter()
                        .filter(|l| keep(l))
                        .map(|l| NearestHit {
                            line_id: l.line_id,
                            book_id: l.book_id,
                            score: l.score,
                            point: point as u32,
                            matched_window: l.chunk,
                            point_scores: Vec::new(),
                            stale: l.stale,
                        })
                        .collect(),
                );
            }
            out.per_point = per_point;
        }
        NearestPool::Best => {
            struct Candidate {
                point: u32,
                hit: VectorHit,
                raw_scores: Vec<Option<f32>>,
            }
            // each vector once, by the point that scanned it best
            let mut best: std::collections::HashMap<(u16, u32), Candidate> = Default::default();
            for (point, scan) in scans.iter().enumerate() {
                for hit in scan.hits() {
                    let candidate = Candidate { point: point as u32, hit: hit.clone(), raw_scores: Vec::new() };
                    match best.entry((hit.seg, hit.slot)) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(candidate);
                        }
                        std::collections::hash_map::Entry::Occupied(mut e) if candidate.hit.score > e.get().hit.score => {
                            e.insert(candidate);
                        }
                        _ => {}
                    }
                }
            }
            let mut pool: Vec<Candidate> = best.into_values().collect();
            let limit = options.max_candidates as usize;
            out.truncated = pool.len() > limit;
            let views: Vec<&[f32]> = points.iter().map(Vec::as_slice).collect();
            // every point's score of each candidate: the best becomes its point and score
            let score_pool = |pool: &mut [Candidate], keep_scores: bool| -> seforim_vectors::Result<()> {
                for batch in pool.chunks_mut(SCORE_BATCH) {
                    let slots: Vec<SlotRef> =
                        batch.iter().map(|c| SlotRef { seg: c.hit.seg, slot: c.hit.slot, key: c.hit.key }).collect();
                    let rows = set.score_slots(&views, &slots, cancel)?;
                    for (index, candidate) in batch.iter_mut().enumerate() {
                        let original = candidate.point as usize;
                        let original_score = candidate.hit.score + candidate.hit.applied_penalty;
                        let mut best_raw = f32::NEG_INFINITY;
                        if keep_scores {
                            candidate.raw_scores.clear();
                            candidate.raw_scores.reserve_exact(rows.len());
                        }
                        for (point, row) in rows.iter().enumerate() {
                            let raw = row[index].or((point == original).then_some(original_score));
                            if let Some(raw) = raw {
                                if raw > best_raw {
                                    best_raw = raw;
                                    candidate.point = point as u32;
                                }
                            }
                            if keep_scores {
                                candidate.raw_scores.push(raw);
                            }
                        }
                        candidate.hit.score = best_raw - candidate.hit.applied_penalty;
                    }
                }
                Ok(())
            };
            if views.len() > 1 {
                score_pool(&mut pool, options.rescore && !out.truncated)?;
            }
            let compare = |a: &Candidate, b: &Candidate| {
                b.hit.score.total_cmp(&a.hit.score).then_with(|| (a.hit.seg, a.hit.slot).cmp(&(b.hit.seg, b.hit.slot)))
            };
            if out.truncated {
                pool.select_nth_unstable_by(limit, compare);
                pool.truncate(limit);
            }
            pool.sort_unstable_by(compare);
            if options.rescore {
                if views.len() == 1 {
                    for c in &mut pool {
                        c.raw_scores = vec![Some(c.hit.score + c.hit.applied_penalty)];
                    }
                } else if out.truncated {
                    score_pool(&mut pool, true)?;
                }
            }
            let (hits, meta): (Vec<VectorHit>, Vec<(u32, Vec<Option<f32>>)>) =
                pool.into_iter().map(|c| (c.hit, (c.point, c.raw_scores))).unzip();
            let Some(first) = scans.first() else { return Ok(Ok(out)) };
            let lines = match lines_of(&first.with_hits(hits))? {
                Ok(lines) => lines,
                Err(rows) => return Ok(Err(rows)),
            };
            out.hits = lines
                .into_iter()
                .filter(|l| keep(l))
                .map(|l| {
                    let (point, raw) = &meta[l.hit as usize];
                    let penalty = line_penalty(l.chunk, options);
                    NearestHit {
                        line_id: l.line_id,
                        book_id: l.book_id,
                        score: l.score,
                        point: *point,
                        matched_window: l.chunk,
                        point_scores: raw.iter().map(|r| r.map(|r| r - penalty)).collect(),
                        stale: l.stale,
                    }
                })
                .collect();
        }
    }
    Ok(Ok(out))
}

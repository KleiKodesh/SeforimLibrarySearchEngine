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

use hebrew_fts::SnippetWindowLocator;
use tantivy::fastfield::AliveBitSet;
use tantivy::query::Scorer;
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED};

use std::collections::HashSet;
use std::sync::Arc;

use crate::cross_line::{CrossIndex, CrossInput, CrossMatcher, CrossRule};
use crate::positioned::{DocKey, PositionSource};
use crate::search::{
    decide_tokenized, CancelToken, Matcher, NegativeFilter, PlacedHit, PlacedSegmentCollector,
    TermMaps, WordWindow,
};
use crate::section_scope::SectionKey;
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
        let mut r = Ranged {
            inner,
            ranges,
            at: 0,
            doc: TERMINATED,
        };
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
            max_doc: if start >= max_doc && start > 0 {
                0
            } else {
                max_doc
            },
            cross: None,
        }
    }

    /// Up to `chunk` candidates (whole), and whether the source is spent.
    fn next(&mut self, chunk: usize, cancel: Option<&CancelToken>) -> Result<(Batch, bool)> {
        match self {
            Source::Scorer {
                child,
                scorer,
                alive,
                max_doc,
                cross,
            } => {
                let doc = if *max_doc == 0 {
                    TERMINATED
                } else {
                    crate::search::drain_alive(
                        scorer.as_mut(),
                        alive.as_ref(),
                        cancel,
                        |doc, alive| {
                            if child.collected() >= chunk {
                                return std::ops::ControlFlow::Break(());
                            }
                            if alive {
                                child.collect_doc(doc);
                            }
                            std::ops::ControlFlow::Continue(())
                        },
                    )?
                };
                if doc == TERMINATED {
                    *max_doc = 0;
                }
                let (hits, docs) = child.drain();
                // segment 0: a scan runs only on the one position-sorted
                // segment (`LineIndex::catalog_ordered`)
                let docs: Vec<(u64, u32, DocId)> = hits
                    .iter()
                    .zip(docs)
                    .map(|(h, d)| (h.line_id, 0, d))
                    .collect();
                let done = doc == TERMINATED;
                let batch = Batch {
                    hits,
                    docs,
                    scores: None,
                    windows: None,
                };
                match cross {
                    Some(run) => Ok((run.chunk(batch, done, cancel)?, done)),
                    None => Ok((batch, done)),
                }
            }
            Source::Hits {
                hits,
                docs,
                scores,
                at,
            } => {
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

/// A streamed cross-line search's pass (see `crate::cross_line`): the
/// lines `L` of each chunk, from the one before (`lo`) to the chunk's last
/// in-line hit, are decided with the chunk; `L + 1` may be the next chunk's
/// first line (read from the index, not from the chunk).
pub(crate) struct CrossRun {
    pub ix: CrossIndex,
    pub searcher: tantivy::Searcher,
    /// Each way of matching: its slots' terms, its matcher, its rule.
    pub ways: Vec<(Vec<Vec<String>>, Matcher, CrossRule)>,
    pub books: Option<Arc<crate::search::HitScope>>,
    pub negative: Option<Box<dyn tantivy::query::Weight>>,
    pub drop_sections: Option<Arc<HashSet<SectionKey>>>,
    pub marked: Option<tantivy::schema::Field>,
    pub inline_exact: bool,
    pub columns: crate::cross_line::CrossColumns,
    /// The first line `L` not decided yet.
    pub lo: u64,
}

impl CrossRun {
    /// The chunk's in-line hits with its cross-line hits merged in, in
    /// catalog order (in-line hits that continue get `next_line_id`).
    fn chunk(
        &mut self,
        mut batch: Batch,
        done: bool,
        cancel: Option<&CancelToken>,
    ) -> Result<Batch> {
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
            .map(|(terms, m, rule)| CrossMatcher {
                terms,
                prepared: &m.prepared,
                rule: rule.clone(),
                matcher: m,
            })
            .collect();
        let out = crate::cross_line::find(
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
        let mut all: Vec<(PlacedHit, (u64, u32, DocId))> =
            batch.hits.into_iter().zip(batch.docs).collect();
        all.extend(
            out.hits
                .into_iter()
                .map(|(h, (s, d))| (h, (h.line_id, s, d))),
        );
        all.sort_by_key(|x| x.0.position);
        let (hits, docs) = all.into_iter().unzip();
        Ok(Batch {
            hits,
            docs,
            scores: None,
            windows: None,
        })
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
    fn passes(
        &mut self,
        docs: &[(u64, u32, DocId)],
        crossing: &[bool],
    ) -> Result<Vec<Option<WordWindow>>> {
        let keys: Vec<Option<DocKey>> = docs.iter().map(|&(_, s, d)| Some((s, d))).collect();
        let occurrences = self.source.occurrences(&keys)?;
        let marked = match self.marked {
            Some(field) => Some(self.source.marked_docs(field, &keys)?),
            None => None,
        };
        let maps = TermMaps {
            matchers: &self.source.matcher_maps,
            negatives: &self.source.negative_maps,
        };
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
            out.push(decide_tokenized(
                &self.matchers,
                &self.negative,
                &mut self.locator,
                line_marked,
                maps,
            ));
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
                let crossing: Vec<bool> = batch
                    .hits
                    .iter()
                    .map(|h| h.next_line_id.is_some())
                    .collect();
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
    pub(crate) fn recv(
        &self,
        deadline: Option<Instant>,
    ) -> std::result::Result<Option<Batch>, Option<Error>> {
        let got = match deadline {
            None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(d) => self.rx.recv_timeout(
                d.saturating_duration_since(Instant::now())
                    .max(Duration::ZERO),
            ),
        };
        match got {
            Ok(Ok(batch)) => Ok(Some(batch)),
            Ok(Err(e)) => Err(Some(e)),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(RecvTimeoutError::Timeout) => Err(None),
        }
    }
}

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
//! scorer (generation order too: the drained doc ids are arranged by book
//! run, and each chunk reads the columns of its own hits only); any other
//! order (relevance, an index of several segments, generation order with
//! cross-line pairs) collects and sorts first, then streams the decision. The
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
use crate::section_scope::SectionKey;
use crate::search::{decide_tokenized, CancelToken, Matcher, NegativeFilter, PlacedHit, PlacedSegmentCollector, TermMaps, WordWindow};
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
    /// The search's exact total and per-book counts (`(book, lines)`,
    /// ascending book), sent once with the batch where they become known,
    /// when no hit can be rejected after the scorer (see [`EarlyCounts`]).
    pub counts: Option<(u64, Vec<(u64, u64)>)>,
}

/// Exact counts in the same pass as the hits, for a search whose hits no
/// rule rejects after the scorer: the scan drains the scorer's doc ids once
/// (the collector's own filters applied), counts them per book while
/// walking the book doc ranges (the index is catalog-sorted: a book is one
/// run of docs), and hands the hits out in chunks from the drained ids. No
/// column read and no map per hit; the counts go out with the second batch
/// (the first stays small for a fast first page).
pub(crate) struct EarlyCounts {
    /// Book runs `(first, last, book)`, ascending, disjoint.
    runs: Vec<(DocId, DocId, u64)>,
    at: usize,
    /// Docs of the collector's list counted so far.
    counted: usize,
    /// `(book, lines)` in catalog order (a book's lines are one run).
    books: Vec<(u64, u64)>,
    total: u64,
    sent: bool,
}

impl EarlyCounts {
    /// From each book's (first, last) doc; None when two books' ranges
    /// overlap (not one run each: the hits are counted instead).
    pub(crate) fn new(book_docs: &std::collections::HashMap<u64, (DocId, DocId)>) -> Option<EarlyCounts> {
        let mut runs: Vec<(DocId, DocId, u64)> = book_docs.iter().map(|(&b, &(f, l))| (f, l, b)).collect();
        runs.sort_unstable();
        if runs.windows(2).any(|w| w[1].0 <= w[0].1) {
            return None;
        }
        Some(EarlyCounts { runs, at: 0, counted: 0, books: Vec::new(), total: 0, sent: false })
    }

    /// Counts `docs` (ascending, after every doc counted before).
    fn count(&mut self, docs: &[DocId]) {
        for &doc in docs {
            while self.at < self.runs.len() && self.runs[self.at].1 < doc {
                self.at += 1;
            }
            // a doc outside every run has no book id value: book 0, as the
            // hit's column read gives it
            let book = match self.runs.get(self.at) {
                Some(&(first, _, book)) if first <= doc => book,
                _ => 0,
            };
            match self.books.last_mut() {
                Some(last) if last.0 == book => last.1 += 1,
                _ => self.books.push((book, 1)),
            }
        }
        self.total += docs.len() as u64;
    }

    fn finish(&mut self) -> (u64, Vec<(u64, u64)>) {
        self.sent = true;
        let mut books = std::mem::take(&mut self.books);
        books.sort_unstable();
        // (book 0 may come up in more than one place)
        books.dedup_by(|b, a| {
            if a.0 == b.0 {
                a.1 += b.1;
                true
            } else {
                false
            }
        });
        (self.total, books)
    }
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
        /// The segment scanned (for [`Source::count_early`]).
        segment: SegmentReader,
        /// Exact counts in the same pass (see [`EarlyCounts`]).
        counts: Option<EarlyCounts>,
        /// Batches sent so far.
        sent: usize,
        /// Generation order (see [`Generation`]); None: catalog order.
        generation: Option<Generation>,
    },
    /// Hits already collected and put in the requested order.
    Hits {
        hits: Vec<PlacedHit>,
        docs: Vec<(u64, u32, DocId)>,
        scores: Option<Vec<Score>>,
        at: usize,
        /// Send the exact counts with the first batch (no rule rejects a hit).
        count: bool,
    },
}

/// Generation order on the one position-sorted segment: the scan drains
/// the scorer's doc ids once (no column read), puts the runs of one book in
/// the order of their book's rank (stable: equal ranks keep catalog order;
/// a book is one run of docs), and hands the hits out in chunks, reading
/// the columns of each chunk's hits only. Equal to sorting the hits by
/// `(rank, position)` (`relevance::sort_hits`).
pub(crate) struct Generation {
    /// Book runs `(first, last, book)`, ascending, disjoint.
    runs: Vec<(DocId, DocId, u64)>,
    /// Book -> rank (a later pair for the same book wins); unlisted: last.
    rank: std::collections::HashMap<u64, u32>,
    arranged: bool,
}

impl Generation {
    /// From each book's (first, last) doc and the request's generations;
    /// None when two books' ranges overlap (the hits are sorted instead).
    pub(crate) fn new(
        book_docs: &std::collections::HashMap<u64, (DocId, DocId)>,
        generations: &[(u64, u32)],
    ) -> Option<Generation> {
        let mut runs: Vec<(DocId, DocId, u64)> = book_docs.iter().map(|(&b, &(f, l))| (f, l, b)).collect();
        runs.sort_unstable();
        if runs.windows(2).any(|w| w[1].0 <= w[0].1) {
            return None;
        }
        Some(Generation { runs, rank: generations.iter().copied().collect(), arranged: false })
    }

    /// `docs` (ascending) with the runs of one book ordered by rank.
    fn arrange(&self, docs: &[DocId]) -> Vec<DocId> {
        let mut groups: Vec<(u64, usize, usize)> = Vec::new();
        let (mut at, mut start, mut current) = (0usize, 0usize, None::<u64>);
        for (i, &doc) in docs.iter().enumerate() {
            while at < self.runs.len() && self.runs[at].1 < doc {
                at += 1;
            }
            // a doc outside every run has no book id value: book 0, as the
            // hit's column read gives it
            let book = match self.runs.get(at) {
                Some(&(first, _, book)) if first <= doc => book,
                _ => 0,
            };
            if current != Some(book) {
                if let Some(b) = current {
                    groups.push((self.rank_of(b), start, i));
                }
                current = Some(book);
                start = i;
            }
        }
        if let Some(b) = current {
            groups.push((self.rank_of(b), start, docs.len()));
        }
        if groups.windows(2).all(|w| w[0].0 <= w[1].0) {
            return docs.to_vec();
        }
        groups.sort_by_key(|g| g.0); // stable
        let mut out = Vec::with_capacity(docs.len());
        for (_, s, e) in groups {
            out.extend_from_slice(&docs[s..e]);
        }
        out
    }

    fn rank_of(&self, book: u64) -> u64 {
        self.rank.get(&book).map_or(u64::MAX, |&g| u64::from(g))
    }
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
            segment: segment.clone(),
            counts: None,
            sent: 0,
            generation: None,
        }
    }

    /// Hands the scan's hits out in generation order (see [`Generation`]).
    pub(crate) fn in_generation_order(&mut self, generation: Generation) {
        if let Source::Scorer { generation: slot, cross: None, .. } = self {
            *slot = Some(generation);
        }
    }

    /// The scanned segment, when the source is a scan with no cross-line
    /// pass (the only scan [`Source::count_early`] applies to).
    pub(crate) fn plain_scan_segment(&self) -> Option<&SegmentReader> {
        match self {
            Source::Scorer { cross: None, segment, .. } => Some(segment),
            _ => None,
        }
    }

    /// Exact counts in the same pass (see [`EarlyCounts`]); only for a
    /// search whose hits no rule rejects after the scorer.
    pub(crate) fn count_early(&mut self, counts: Option<EarlyCounts>) {
        if let Source::Scorer { counts: slot, cross: None, .. } = self {
            *slot = counts;
        }
    }

    /// Up to `chunk` candidates (whole), and whether the source is spent.
    fn next(&mut self, chunk: usize, cancel: Option<&CancelToken>) -> Result<(Batch, bool)> {
        match self {
            Source::Scorer { child, scorer, alive, max_doc, cross, counts, sent, generation, .. } => {
                // counting: after the first (small) batch the whole scorer
                // is drained at once, its hits handed out in chunks; generation
                // order drains it all before the first batch (any book may come first)
                let limit = if generation.is_some() || (counts.is_some() && *sent > 0) { usize::MAX } else { chunk };
                *sent += 1;
                let doc = if *max_doc == 0 {
                    TERMINATED
                } else {
                    crate::search::drain_alive(scorer.as_mut(), alive.as_ref(), cancel, |doc, alive| {
                        if child.collected() >= limit {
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
                let mut early = None;
                if let Some(g) = generation.as_mut().filter(|g| !g.arranged) {
                    // every doc is drained: count in catalog order, then arrange
                    let all = child.kept_docs();
                    if let Some(c) = counts.as_mut() {
                        c.count(all);
                        early = Some(c.finish());
                    }
                    let arranged = g.arrange(all);
                    child.replace_kept(arranged);
                    g.arranged = true;
                }
                if let Some(c) = counts.as_mut().filter(|_| generation.is_none()) {
                    let all = child.kept_docs();
                    c.count(&all[c.counted..]);
                    if doc == TERMINATED && !c.sent {
                        early = Some(c.finish());
                    }
                }
                let (hits, docs) = child.drain_first(chunk);
                if let Some(c) = counts.as_mut() {
                    // every collected doc is counted (the list may be cleared)
                    c.counted = child.kept_docs().len();
                }
                // segment 0: a scan runs only on the one position-sorted
                // segment (`LineIndex::catalog_ordered`)
                let docs: Vec<(u64, u32, DocId)> = hits.iter().zip(docs).map(|(h, d)| (h.line_id, 0, d)).collect();
                let done = doc == TERMINATED && child.collected() == 0;
                let batch = Batch { hits, docs, scores: None, windows: None, counts: early };
                match cross {
                    Some(run) => Ok((run.chunk(batch, done, cancel)?, done)),
                    None => Ok((batch, done)),
                }
            }
            Source::Hits { hits, docs, scores, at, count } => {
                let end = (*at + chunk).min(hits.len());
                // every hit is already here: counted once, sent with the first batch
                let counts = if std::mem::take(count) {
                    let mut books = std::collections::BTreeMap::<u64, u64>::new();
                    for h in hits.iter() {
                        *books.entry(h.book_id).or_default() += 1;
                    }
                    Some((hits.len() as u64, books.into_iter().collect()))
                } else {
                    None
                };
                let batch = Batch {
                    hits: hits[*at..end].to_vec(),
                    docs: docs[*at..end].to_vec(),
                    scores: scores.as_ref().map(|s| s[*at..end].to_vec()),
                    windows: None,
                    counts,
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
        let mut all: Vec<(PlacedHit, (u64, u32, DocId))> = batch.hits.into_iter().zip(batch.docs).collect();
        all.extend(out.hits.into_iter().map(|(h, (s, d))| (h, (h.line_id, s, d))));
        all.sort_by_key(|x| x.0.position);
        let (hits, docs) = all.into_iter().unzip();
        Ok(Batch { hits, docs, scores: None, windows: None, counts: batch.counts })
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
    pub(crate) fn passes(&mut self, docs: &[(u64, u32, DocId)], crossing: &[bool]) -> Result<Vec<Option<WordWindow>>> {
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

#[cfg(test)]
mod tests {
    use crate::*;

    fn line(id: u64, position: u64, book: u64, text: &str) -> LineDoc {
        LineDoc { line_id: id, position, book_id: book, text: text.into(), scope_key: None, no_cross: false, extra: Vec::new() }
    }

    fn word(w: &str) -> GroupSpec {
        GroupSpec::Word { word: w.into(), options: WalkOptionsSpec::default() }
    }

    /// Generation order on the catalog-ordered segment arranges the scan's
    /// doc ids by book run and reads the columns per chunk: hits, order and
    /// counts equal the collected and sorted path's, for every request shape
    /// (book filter, position ranges, resume, distance, negatives), both
    /// index flavours, and on several segments (the collected path there).
    #[test]
    fn generation_scan_equals_the_sorted_hits() {
        let texts = ["alpha beta", "alpha gamma delta beta", "gamma", "beta alpha"];
        let docs: Vec<LineDoc> = (0..5000u64)
            .map(|i| line(10_000 + i * 7 % 5000, i, 1 + i / 37, texts[(i as usize * 7 + i as usize / 5) % 4]))
            .collect();
        let gens: Vec<Vec<(u64, u32)>> = vec![
            vec![],
            vec![(100, 0), (3, 1), (50, 1), (3, 5), (999, 0)],
            vec![(1, 2), (2, 1), (130, 0)],
        ];
        for positions in [true, false] {
            for merged in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
                let mut w = index.writer(50_000_000, 1).unwrap();
                for (k, l) in docs.iter().enumerate() {
                    w.add(l).unwrap();
                    if k % 1700 == 1699 {
                        w.commit(None).unwrap();
                    }
                }
                w.commit(None).unwrap();
                if merged {
                    w.merge_all().unwrap();
                }
                index.reload().unwrap();
                assert_eq!(index.catalog_ordered(&index.reader.searcher()), merged);
                for g in &gens {
                    let shapes: Vec<SearchRequest> = vec![
                        SearchRequest { groups: vec![word("alpha")], ..Default::default() },
                        SearchRequest { groups: vec![word("alpha"), word("beta")], ..Default::default() },
                        SearchRequest { groups: vec![word("beta")], books: Some(vec![3, 50, 100, 7, 120]), ..Default::default() },
                        SearchRequest { groups: vec![word("alpha")], position_ranges: Some(vec![(30, 900), (3000, 3100)]), ..Default::default() },
                        SearchRequest { groups: vec![word("alpha")], after_position: Some(2222), ..Default::default() },
                        SearchRequest { groups: vec![word("alpha"), word("beta")], max_word_distance: Some(0), ..Default::default() },
                        SearchRequest {
                            groups: vec![word("alpha")],
                            exclude: Some(ExcludeSpec { groups: vec![word("delta")], ..Default::default() }),
                            ..Default::default()
                        },
                    ];
                    for base in shapes {
                        let req = SearchRequest { order: ResultsOrder::Generation, book_generations: g.clone(), ..base };
                        let run = |no_scan: bool, stream: bool| {
                            index.test_only_no_scan.store(no_scan, std::sync::atomic::Ordering::Relaxed);
                            let r = if stream {
                                let mut r = index.search_streaming(&req, None).unwrap();
                                while !r.pull(r.hits.len() + 1, None).unwrap() {}
                                r
                            } else {
                                index.search(&req).unwrap()
                            };
                            index.test_only_no_scan.store(false, std::sync::atomic::Ordering::Relaxed);
                            let c = r.counts();
                            (r.hits.clone(), c.total, c.books)
                        };
                        let want = run(true, false);
                        assert!(!want.0.is_empty() || req.books.is_some());
                        for stream in [false, true] {
                            let got = run(false, stream);
                            assert_eq!(got, want, "positions={positions} merged={merged} gens={g:?} stream={stream} {req:?}");
                        }
                    }
                }
            }
        }
    }
}

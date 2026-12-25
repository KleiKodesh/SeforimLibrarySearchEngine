//! The same-section scope (Otzaria's `SearchScope::SameSection`,
//! otzaria_search_engine 5babbce `section_scope.rs`): every query word
//! somewhere under one heading, the words spread over the section's lines.
//!
//! The section of a line is Otzaria's (`add_text_book`'s `reference_of_line`):
//! within a book a new section starts at each heading line (a line whose raw
//! text starts with `<h`); the heading belongs to the section it opens, and
//! the lines before a book's first heading form one section. That rule is the
//! HOST's: it supplies each line's key (`LineDoc::scope_key`) and the writer
//! stores it as ONE u64 per line, the scope role's fast field; the engine
//! only compares keys (lines sharing a key form one scope). The hosts' key is
//! the line id of the section's opening line (the heading, or the book's
//! first line), so a key is unique across books and never needs the book id;
//! a footnote line (a host's virtual notes book) is given its anchor line's
//! key, as Otzaria indexes a note inside its line. A line fed without a key
//! is its own scope.
//!
//! One walk per word, the rarest word first ([`SectionWalk::find`]):
//! 1. Sections holding all the words (or at least N, Otzaria's word match):
//!    only the first `words - N + 1` words can open a section, every later one
//!    is checked against the sections still possible, and with none left the
//!    remaining words are not read. A word's lines in a possible section are
//!    kept on the way, so no walk runs twice.
//! 2. The kept lines of the sections found, per segment, are the hits' doc
//!    lists ([`DocSetQuery`]); the rest of the search composes with them.
//!
//! Only the docs of the search's scope are read ([`LineIndex::section_ranges`]):
//! a section's lines are those in the filter's books, or in the position ranges
//! plus the lines a range's edge cuts off the section, in any segment. Lines of
//! one section elsewhere (a footnote's, in a book of its own) count when that
//! book is in the filter too (an index of lines with their notes as parts has none).
//! They are why a later word is read over the whole scope, not only beside the
//! possible sections: only the lines' own keys say which section they are of.
//!
//! The negative query's section scope walks the same way, for the sections
//! alone (a word is read until every possible section has it): a section
//! holding every negative word is dropped whole (the collectors skip its
//! lines).

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;
use tantivy::columnar::Column;
use tantivy::fastfield::AliveBitSet;
use tantivy::query::{ConstScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, Searcher, SegmentReader, COLLECT_BLOCK_BUFFER_LEN, TERMINATED};

use crate::index::lines::LineIndex;
use crate::search::searcher::pool::search_pool;
use crate::search::searcher::{merge_ranges, CancelToken, HitScope};
use crate::{Error, Result};

/// A section: the line id of its opening line.
pub(crate) type SectionKey = u64;

/// The `section_id` column of one segment.
#[derive(Clone)]
pub(crate) struct SectionColumns {
    section: Column<u64>,
}

impl SectionColumns {
    /// `scope`: the index's scope-key field (None: a schema error, as a
    /// missing column gives).
    pub(crate) fn open(reader: &SegmentReader, scope: Option<tantivy::schema::Field>) -> Result<SectionColumns> {
        Ok(SectionColumns { section: crate::index::lines::fast_u64_opt(reader, scope)? })
    }

    pub(crate) fn key(&self, doc: DocId) -> SectionKey {
        self.section.first(doc).unwrap_or(SectionKey::MAX)
    }
}

/// An index built before the section field cannot serve the scope.
pub(crate) fn require(index: &LineIndex) -> Result<()> {
    if index.fields.section_id.is_none() {
        return Err(Error::Unsupported(
            "the same-section scope needs an index built with section ids: rebuild the index".into(),
        ));
    }
    Ok(())
}

/// A set of section keys (u64: a fast hash, no SipHash; the keys are the
/// index's own section ids, not outside input).
pub(crate) type SectionSet = rustc_hash::FxHashSet<SectionKey>;

/// A segment's docs to read: inclusive ranges, sorted, apart.
pub(crate) type DocRanges = Vec<(DocId, DocId)>;

impl LineIndex {
    /// The docs a same-section search of `scope` reads, per segment of
    /// `searcher`: the scope's own ([`LineIndex::scope_doc_ranges`]) and, where a
    /// position range cuts a section, the section's lines running on from the
    /// range's edge in any segment (the hits stay the scope's: the collector
    /// checks each).
    pub(crate) fn section_ranges(&self, searcher: &Searcher, scope: Option<&HitScope>) -> Result<Vec<DocRanges>> {
        let segments = searcher.segment_readers();
        let whole = |s: &SegmentReader| if s.max_doc() == 0 { Vec::new() } else { vec![(0, s.max_doc() - 1)] };
        let Some(scope) = scope else { return Ok(segments.iter().map(whole).collect()) };
        let mut ranges = segments.iter().map(|s| self.scope_doc_ranges(searcher, s, scope)).collect::<Result<Vec<DocRanges>>>()?;
        if scope.position_ranges().is_empty() {
            return Ok(ranges);
        }
        let columns =
            segments.iter().map(|s| SectionColumns::open(s, self.fields.section_id)).collect::<Result<Vec<_>>>()?;
        for &(first, last) in scope.position_ranges() {
            // per segment, the range's docs `from..to`, and the sections at its two edges
            let (mut left, mut right, mut at) = (Vec::new(), Vec::new(), Vec::with_capacity(segments.len()));
            for (segment, column) in segments.iter().zip(&columns) {
                let from = if first == 0 { 0 } else { self.first_doc_after(segment, first - 1)? };
                let to = self.first_doc_after(segment, last)?.max(from);
                let alive = |d: &DocId| !segment.is_deleted(*d);
                left.extend((from..to).find(alive).map(|d| column.key(d)));
                right.extend((from..to).rev().find(alive).map(|d| column.key(d)));
                at.push((from, to));
            }
            let mut read = 0u64;
            for (s, (segment, column)) in segments.iter().zip(&columns).enumerate() {
                let (from, to) = at[s];
                // (a deleted line ends no section)
                let goes_on = |d: DocId, keys: &[SectionKey]| segment.is_deleted(d) || keys.contains(&column.key(d));
                let (mut lo, mut hi) = (from, to);
                while lo > 0 && goes_on(lo - 1, &left) {
                    lo -= 1;
                }
                while hi < segment.max_doc() && goes_on(hi, &right) {
                    hi += 1;
                }
                if lo < from {
                    ranges[s].push((lo, from - 1));
                }
                if hi > to {
                    ranges[s].push((to, hi - 1));
                }
                read += u64::from(from - lo) + u64::from(hi - to);
            }
            self.section_docs_read.fetch_add(read, Ordering::Relaxed);
        }
        Ok(ranges.into_iter().map(merge_ranges).collect())
    }
}

/// What a walk over words' sections reads.
pub(crate) struct SectionWalk<'a> {
    pub(crate) searcher: &'a Searcher,
    /// The index's scope-key field.
    pub(crate) field: Option<tantivy::schema::Field>,
    /// The docs to read, per segment ([`LineIndex::section_ranges`]).
    pub(crate) ranges: &'a [DocRanges],
    /// Keep the words' lines too (the positive query's hits); else the
    /// sections alone.
    pub(crate) keep_docs: bool,
    /// Counts the docs read (for the tests).
    pub(crate) reads: &'a AtomicU64,
    pub(crate) cancel: Option<&'a CancelToken>,
}

/// Consecutive kept docs of one section: from `start` in [`Part::docs`] to the
/// next run's.
struct Run {
    /// The section's key, then its number in [`Found::counts`] once it has one.
    section: u64,
    start: u32,
}

/// One word's docs in a part of one segment, ascending.
struct Part {
    segment: usize,
    docs: Vec<DocId>,
    runs: Vec<Run>,
}

/// The sections met, each with how many of the words it holds, and the words' lines.
pub(crate) struct Found {
    min: u32,
    ids: rustc_hash::FxHashMap<SectionKey, u32>,
    counts: Vec<u32>,
    /// Per word read (`keep_docs`), its parts in (segment, doc) order.
    words: Vec<Vec<Part>>,
    segments: usize,
}

/// A part of a segment holds at least half this many docs of the ranges read.
const RANGE_MIN_DOCS: usize = 256 * 1024;

impl SectionWalk<'_> {
    /// The sections holding at least `min` of the words (`weights`), the word
    /// with the fewest lines read first. Each word is one walk, in parts of the
    /// segments in parallel on the search pool. Every word's scorer is built on
    /// every segment, also where nothing is read: that fills its sink.
    pub(crate) fn find(&self, weights: &[Box<dyn Weight>], min: usize) -> Result<Found> {
        let segments = self.searcher.segment_readers();
        let words = weights.len();
        let min = min.min(words).max(1);
        let mut found = Found {
            min: min as u32,
            ids: Default::default(),
            counts: Vec::new(),
            words: Vec::new(),
            segments: segments.len(),
        };
        if words == 0 || segments.is_empty() {
            return Ok(found);
        }
        let pool = search_pool();
        // each word's first scorer, one word after another, before the fan-out: a
        // walk's capped term set (computed by the weight's first scorer) is then
        // computed once per word
        let mut scorers: Vec<Vec<Box<dyn Scorer>>> = Vec::with_capacity(words);
        for weight in weights {
            check(self.cancel)?;
            scorers.push(vec![pool.install(|| weight.scorer(&segments[0], 1.0))?]);
        }
        if segments.len() > 1 {
            let others: Vec<(usize, usize)> = (0..words).flat_map(|w| (1..segments.len()).map(move |s| (w, s))).collect();
            let built: Vec<Box<dyn Scorer>> = pool.install(|| {
                others.into_par_iter().map(|(w, s)| weights[w].scorer(&segments[s], 1.0)).collect::<tantivy::Result<_>>()
            })?;
            let mut built = built.into_iter();
            scorers.iter_mut().for_each(|word| word.extend(built.by_ref().take(segments.len() - 1)));
        }
        let mut order: Vec<usize> = (0..words).collect();
        order.sort_by_key(|&w| scorers[w].iter().map(|s| u64::from(s.size_hint())).sum::<u64>());

        // the last word (its place in `order` + 1) counted in each section
        let mut last: Vec<usize> = Vec::new();
        for (i, &w) in order.iter().enumerate() {
            let own = std::mem::take(&mut scorers[w]);
            let parts = if i <= words - min {
                // a section none of the words before is in can still hold `min`
                let mut parts = self.read(weights[w].as_ref(), own, &Some, &|| false)?;
                let Found { ids, counts, .. } = &mut found;
                for run in parts.iter_mut().flat_map(|p| p.runs.iter_mut()) {
                    let id = *ids.entry(run.section).or_insert_with(|| {
                        counts.push(0);
                        last.push(0);
                        counts.len() as u32 - 1
                    });
                    if last[id as usize] != i + 1 {
                        last[id as usize] = i + 1;
                        counts[id as usize] += 1;
                    }
                    run.section = u64::from(id);
                }
                parts
            } else {
                let left = (words - i) as u32;
                let (ids, counts, min) = (&found.ids, &found.counts, found.min);
                let possible = |id: usize| counts[id] + left >= min;
                let open = (0..counts.len()).filter(|&id| possible(id)).count();
                if open == 0 {
                    break;
                }
                let holds: Vec<AtomicBool> = counts.iter().map(|_| AtomicBool::new(false)).collect();
                let missing = AtomicUsize::new(open);
                let place = |key: SectionKey| {
                    let id = *ids.get(&key)?;
                    if !possible(id as usize) {
                        return None;
                    }
                    let held = &holds[id as usize];
                    if !held.load(Ordering::Relaxed) && !held.swap(true, Ordering::Relaxed) {
                        missing.fetch_sub(1, Ordering::Relaxed);
                    }
                    Some(u64::from(id))
                };
                let done = || !self.keep_docs && missing.load(Ordering::Relaxed) == 0;
                let parts = self.read(weights[w].as_ref(), own, &place, &done)?;
                for (count, held) in found.counts.iter_mut().zip(holds) {
                    *count += u32::from(held.into_inner());
                }
                parts
            };
            if self.keep_docs {
                found.words.push(parts);
            }
        }
        Ok(found)
    }

    /// One word's docs in the ranges whose section `place` takes (it gives the
    /// run's `section`), until `done`. `scorers`: one per segment.
    fn read(
        &self,
        weight: &dyn Weight,
        scorers: Vec<Box<dyn Scorer>>,
        place: &(dyn Fn(SectionKey) -> Option<u64> + Sync),
        done: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<Part>> {
        let segments = self.searcher.segment_readers();
        let pool = search_pool();
        let threads = pool.current_num_threads().max(1);
        // the first part of a segment takes the scorer already built
        let mut tasks: Vec<(usize, DocRanges, Option<Box<dyn Scorer>>)> = Vec::new();
        for (s, scorer) in scorers.into_iter().enumerate() {
            let mut scorer = Some(scorer);
            tasks.extend(parts_of(&self.ranges[s], threads * 2).into_iter().map(|ranges| (s, ranges, scorer.take())));
        }
        let one = |(s, ranges, scorer): (usize, DocRanges, Option<Box<dyn Scorer>>)| -> Result<Part> {
            check(self.cancel)?;
            let segment = &segments[s];
            let column = SectionColumns::open(segment, self.field)?;
            let mut scorer = match scorer {
                Some(scorer) => scorer,
                None => weight.scorer(segment, 1.0)?,
            };
            let mut part = Part { segment: s, docs: Vec::new(), runs: Vec::new() };
            // consecutive lines mostly share a section: one lookup per run
            let mut last: Option<(SectionKey, bool)> = None;
            let read = read_batches(scorer.as_mut(), &ranges, segment.alive_bitset(), self.cancel, |docs| {
                let mut keys = [None; COLLECT_BLOCK_BUFFER_LEN];
                let keys = &mut keys[..docs.len()];
                column.section.first_vals(docs, keys);
                for (&doc, key) in docs.iter().zip(keys.iter()) {
                    let key = key.unwrap_or(SectionKey::MAX);
                    let kept = match last {
                        Some((k, kept)) if k == key => kept,
                        _ => {
                            let section = place(key);
                            if let Some(section) = section {
                                part.runs.push(Run { section, start: part.docs.len() as u32 });
                            }
                            last = Some((key, section.is_some()));
                            section.is_some()
                        }
                    };
                    if kept && self.keep_docs {
                        part.docs.push(doc);
                    }
                }
                if done() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
            })?;
            self.reads.fetch_add(read, Ordering::Relaxed);
            Ok(part)
        };
        if tasks.len() > 1 {
            pool.install(|| tasks.into_par_iter().map(one).collect())
        } else {
            tasks.into_iter().map(one).collect()
        }
    }
}

impl Found {
    /// The keys of the sections holding enough of the words.
    pub(crate) fn sections(self) -> SectionSet {
        let Found { min, ids, counts, .. } = self;
        ids.into_iter().filter(|&(_, id)| counts[id as usize] >= min).map(|(key, _)| key).collect()
    }

    /// The words' lines in those sections, per segment ordinal, ascending and distinct.
    pub(crate) fn docs(self) -> Vec<Vec<DocId>> {
        let Found { min, counts, words, segments, .. } = self;
        let mut out: Vec<Vec<DocId>> = vec![Vec::new(); segments];
        for parts in words {
            let kept: Vec<(usize, Vec<DocId>)> =
                search_pool().install(|| parts.into_par_iter().map(|p| (p.segment, p.surviving(&counts, min))).collect());
            let mut word: Vec<Vec<DocId>> = vec![Vec::new(); segments];
            for (s, docs) in kept {
                if word[s].is_empty() {
                    word[s] = docs;
                } else {
                    word[s].extend(docs);
                }
            }
            for (all, docs) in out.iter_mut().zip(word) {
                *all = merge_docs(std::mem::take(all), docs);
            }
        }
        out
    }
}

impl Part {
    fn surviving(&self, counts: &[u32], min: u32) -> Vec<DocId> {
        let mut out = Vec::new();
        for (i, run) in self.runs.iter().enumerate() {
            if counts[run.section as usize] >= min {
                let end = self.runs.get(i + 1).map_or(self.docs.len(), |next| next.start as usize);
                out.extend_from_slice(&self.docs[run.start as usize..end]);
            }
        }
        out
    }
}

/// Two ascending doc lists as one, each doc once.
fn merge_docs(a: Vec<DocId>, b: Vec<DocId>) -> Vec<DocId> {
    if a.is_empty() || b.is_empty() {
        return if a.is_empty() { b } else { a };
    }
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        out.push(x.min(y));
        i += usize::from(x <= y);
        j += usize::from(y <= x);
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// `ranges` in at most `max` parts of about as many docs each, in order; few
/// docs are one part, none is none.
fn parts_of(ranges: &DocRanges, max: usize) -> Vec<DocRanges> {
    let docs: usize = ranges.iter().map(|&(lo, hi)| (hi - lo) as usize + 1).sum();
    if docs == 0 {
        return Vec::new();
    }
    let parts = if docs < RANGE_MIN_DOCS { 1 } else { max.clamp(1, docs / (RANGE_MIN_DOCS / 2)) };
    let size = docs.div_ceil(parts);
    let mut out = vec![DocRanges::new()];
    let mut room = size;
    for &(mut lo, hi) in ranges {
        loop {
            if room == 0 {
                out.push(DocRanges::new());
                room = size;
            }
            let end = hi.min(lo.saturating_add((room - 1) as DocId));
            if let Some(part) = out.last_mut() {
                part.push((lo, end));
            }
            room -= (end - lo) as usize + 1;
            if end == hi {
                break;
            }
            lo = end + 1;
        }
    }
    out
}

/// The alive docs of `scorer` inside `ranges`, a batch at a time until `each`
/// breaks; between two ranges it seeks. Returns the docs read (up to a batch
/// more than the ranges hold).
fn read_batches(
    scorer: &mut dyn DocSet,
    ranges: &DocRanges,
    alive: Option<&AliveBitSet>,
    cancel: Option<&CancelToken>,
    mut each: impl FnMut(&[DocId]) -> ControlFlow<()>,
) -> Result<u64> {
    let mut buffer = [0; COLLECT_BLOCK_BUFFER_LEN];
    let (mut at, mut read, mut batches) = (0, 0u64, 0u32);
    loop {
        let doc = scorer.doc();
        while at < ranges.len() && ranges[at].1 < doc {
            at += 1;
        }
        if doc == TERMINATED || at == ranges.len() {
            return Ok(read);
        }
        if doc < ranges[at].0 {
            scorer.seek(ranges[at].0);
            continue;
        }
        let filled = scorer.fill_buffer(&mut buffer);
        read += filled as u64;
        let mut kept = 0;
        for i in 0..filled {
            let doc = buffer[i];
            while at < ranges.len() && ranges[at].1 < doc {
                at += 1;
            }
            if at == ranges.len() {
                break;
            }
            if doc >= ranges[at].0 && alive.is_none_or(|a| a.is_alive(doc)) {
                buffer[kept] = doc;
                kept += 1;
            }
        }
        if kept > 0 && each(&buffer[..kept]).is_break() {
            return Ok(read);
        }
        batches = batches.wrapping_add(1);
        if batches % 64 == 0 {
            check(cancel)?;
        }
    }
}

fn check(cancel: Option<&CancelToken>) -> Result<()> {
    if cancel.is_some_and(|t| t.is_cancelled()) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// A precomputed doc set as a query: the section scope's lines, per
/// segment, served as constant-score docs so the rest of the search
/// (phrase alternatives, the negative query, the book filter, collection)
/// composes with it as with any query.
#[derive(Clone)]
pub(crate) struct DocSetQuery {
    docs: std::sync::Arc<HashMap<tantivy::index::SegmentId, std::sync::Arc<[DocId]>>>,
}

impl std::fmt::Debug for DocSetQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n: usize = self.docs.values().map(|d| d.len()).sum();
        write!(f, "DocSetQuery({n} docs)")
    }
}

impl DocSetQuery {
    /// `docs` per segment ordinal of `searcher`, ascending and distinct.
    pub(crate) fn new(searcher: &Searcher, docs: Vec<Vec<DocId>>) -> DocSetQuery {
        let map = searcher.segment_readers().iter().map(|r| r.segment_id()).zip(docs.into_iter().map(std::sync::Arc::<[DocId]>::from)).collect();
        DocSetQuery { docs: std::sync::Arc::new(map) }
    }
}

impl Query for DocSetQuery {
    fn weight(&self, _enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(DocSetWeight { docs: self.docs.clone() }))
    }
}

struct DocSetWeight {
    docs: std::sync::Arc<HashMap<tantivy::index::SegmentId, std::sync::Arc<[DocId]>>>,
}

impl Weight for DocSetWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        // one shared list per segment: every scorer (one per doc range) reads it, none copies it
        let docs = self.docs.get(&reader.segment_id()).cloned().unwrap_or_else(|| std::sync::Arc::from(Vec::new()));
        Ok(Box::new(ConstScorer::new(SortedDocs { docs, cursor: 0 }, boost)))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let found = self.docs.get(&reader.segment_id()).is_some_and(|d| d.binary_search(&doc).is_ok());
        if !found {
            return Err(tantivy::TantivyError::InvalidArgument(format!("doc {doc} is not in the section scope")));
        }
        Ok(Explanation::new("DocSetQuery", 1.0))
    }
}

/// A sorted, distinct doc list as a doc set.
struct SortedDocs {
    docs: std::sync::Arc<[DocId]>,
    cursor: usize,
}

impl DocSet for SortedDocs {
    fn advance(&mut self) -> DocId {
        self.cursor = (self.cursor + 1).min(self.docs.len());
        self.doc()
    }

    fn seek(&mut self, target: DocId) -> DocId {
        if self.doc() < target {
            self.cursor += self.docs[self.cursor..].partition_point(|&d| d < target);
        }
        self.doc()
    }

    fn doc(&self) -> DocId {
        self.docs.get(self.cursor).copied().unwrap_or(TERMINATED)
    }

    fn size_hint(&self) -> u32 {
        (self.docs.len() - self.cursor) as u32
    }
}

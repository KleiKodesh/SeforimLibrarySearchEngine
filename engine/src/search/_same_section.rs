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
//! Two passes, as Otzaria:
//! 1. Per word, the set of sections its lines fall in (Otzaria's
//!    `SectionIdsCollector`), each (word, segment) pair drained on its own
//!    task of the engine's search pool; the sets are intersected (all words) or counted (Otzaria's
//!    word match: at least N of the words per section).
//! 2. The union of the words' lines wrapped in [`SectionFilteredQuery`]
//!    (Otzaria's), which admits a line only when its section survived: the
//!    filter runs inside the normal search pass. The words' lines come from
//!    pass 1 (kept as doc lists), so each walk runs once.
//!
//! The negative query's section scope uses the same per-word sets: a section
//! holding every negative word is dropped whole (the collectors skip its
//! lines).

use std::collections::HashMap;
use std::sync::Arc;

use rayon::prelude::*;
use tantivy::columnar::Column;
use tantivy::query::{ConstScorer, EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, Searcher, SegmentReader, TERMINATED};

use crate::index::lines::LineIndex;
use crate::search::searcher::CancelToken;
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
        self.section.first(doc).unwrap_or(u64::MAX)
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

/// One word's pass-1 result: its alive docs per segment ordinal (ascending;
/// empty unless asked for) and the sections they fall in.
pub(crate) struct WordSections {
    pub(crate) docs: Vec<Vec<DocId>>,
    pub(crate) sections: SectionSet,
}

/// Pass 1 (Otzaria's `SectionIdsCollector`) for each of `weights`: every
/// (word, segment) pair drained on its own task of the engine's search pool. Building a scorer
/// runs the word's walk (and fills its sink). `keep_docs`: also keep the
/// docs (the positive scope serves them in pass 2). `scope` None: no
/// section is read (every word's set is one placeholder key).
pub(crate) fn collect(
    weights: &[Box<dyn Weight>],
    searcher: &Searcher,
    scope: Option<tantivy::schema::Field>,
    keep_docs: bool,
    cancel: Option<&CancelToken>,
) -> Result<Vec<WordSections>> {
    let segments = searcher.segment_readers();
    // (word, segment, doc range): a big segment in several ranges, so two
    // words over one segment still fill the pool's threads
    let threads = crate::search::searcher::pool::search_pool().current_num_threads().max(1);
    let ranges = |s: usize| -> usize {
        let max_doc = segments[s].max_doc() as usize;
        if max_doc < RANGE_MIN_DOCS {
            1
        } else {
            (threads * 2).div_ceil(weights.len().max(1)).clamp(1, max_doc / (RANGE_MIN_DOCS / 2))
        }
    };
    let tasks: Vec<(usize, usize, usize, usize)> = (0..weights.len())
        .flat_map(|w| (0..segments.len()).flat_map(move |s| (0..ranges(s)).map(move |r| (w, s, r, ranges(s)))))
        .collect();
    let tasks_len = tasks.len();
    let pool = crate::search::searcher::pool::search_pool();
    // each word's first scorer (first segment, first range) built here, one
    // word after another, before the fan-out: a walk's capped term set
    // (computed by the weight's first scorer) is then computed once per word
    let mut first: Vec<std::sync::Mutex<Option<Box<dyn tantivy::query::Scorer>>>> = Vec::with_capacity(weights.len());
    for weight in weights {
        first.push(std::sync::Mutex::new(match segments.first() {
            Some(segment) if tasks_len > 1 => Some(pool.install(|| weight.scorer(segment, 1.0))?),
            _ => None,
        }));
    }
    let run = || -> Result<Vec<(usize, usize, usize, Vec<DocId>, SectionSet)>> {
        tasks
            .into_par_iter()
            .map(|(w, s, r, n)| -> Result<(usize, usize, usize, Vec<DocId>, SectionSet)> {
                check(cancel)?;
                let segment = &segments[s];
                let max_doc = segment.max_doc() as u64;
                let (lo, hi) = ((max_doc * r as u64 / n as u64) as DocId, (max_doc * (r as u64 + 1) / n as u64) as DocId);
                // no scope field asked for: the sections decide nothing (none read)
                let columns = match scope {
                    Some(_) => Some(SectionColumns::open(segment, scope)?),
                    None => None,
                };
                let built = if s == 0 && r == 0 { first[w].lock().unwrap_or_else(|e| e.into_inner()).take() } else { None };
                let mut scorer = match built {
                    Some(scorer) => scorer,
                    None => weights[w].scorer(segment, 1.0)?,
                };
                if scorer.doc() < lo {
                    scorer.seek(lo);
                }
                let mut docs = Vec::new();
                let mut sections = SectionSet::default();
                // consecutive lines mostly share a section: one set insert per run
                let mut last: Option<SectionKey> = None;
                crate::search::searcher::drain_alive(scorer.as_mut(), segment.alive_bitset(), cancel, |doc, alive| {
                    if doc >= hi {
                        return std::ops::ControlFlow::Break(());
                    }
                    if alive {
                        let key = columns.as_ref().map_or(SectionKey::MAX, |c| c.key(doc));
                        if last != Some(key) {
                            sections.insert(key);
                            last = Some(key);
                        }
                        if keep_docs {
                            docs.push(doc);
                        }
                    }
                    std::ops::ControlFlow::Continue(())
                })?;
                Ok((w, s, r, docs, sections))
            })
            .collect::<Result<Vec<_>>>()
    };
    // the engine's search pool, as the other parallel search steps
    let mut parts = if tasks_len > 1 { pool.install(run)? } else { run()? };
    // each segment's docs in range order
    parts.sort_unstable_by_key(|p| (p.0, p.1, p.2));
    let mut out: Vec<WordSections> = (0..weights.len())
        .map(|_| WordSections { docs: vec![Vec::new(); segments.len()], sections: SectionSet::default() })
        .collect();
    let mut sets: Vec<Vec<SectionSet>> = (0..weights.len()).map(|_| Vec::new()).collect();
    for (w, s, _, docs, sections) in parts {
        if out[w].docs[s].is_empty() {
            out[w].docs[s] = docs;
        } else {
            out[w].docs[s].extend(docs);
        }
        sets[w].push(sections);
    }
    // each word's sets joined into its largest, sized once for all of them
    // (growing it set by set rehashed it again and again)
    for (word, mut parts) in out.iter_mut().zip(sets) {
        let Some(big) = (0..parts.len()).max_by_key(|&i| parts[i].len()) else { continue };
        let mut all = parts.swap_remove(big);
        all.reserve(parts.iter().map(|p| p.len()).sum());
        for part in parts {
            all.extend(part);
        }
        word.sections = all;
    }
    Ok(out)
}

/// A segment below this many docs is drained in one task per word.
const RANGE_MIN_DOCS: usize = 256 * 1024;

fn check(cancel: Option<&CancelToken>) -> Result<()> {
    if cancel.is_some_and(|t| t.is_cancelled()) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// The sections holding at least `min` of the words (all of them when
/// `min` is their count): an intersection, or a count per section.
pub(crate) fn surviving(per_word: Vec<SectionSet>, min: usize) -> SectionSet {
    let n = per_word.len();
    if n == 0 {
        return SectionSet::default();
    }
    if min >= n {
        // the smallest set is the one walked
        let mut per_word = per_word;
        per_word.sort_unstable_by_key(|s| s.len());
        let mut iter = per_word.into_iter();
        let mut all = iter.next().unwrap_or_default();
        for set in iter {
            if all.is_empty() {
                break;
            }
            all.retain(|k| set.contains(k));
        }
        return all;
    }
    let mut counts: rustc_hash::FxHashMap<SectionKey, usize> = Default::default();
    for set in per_word {
        for key in set {
            *counts.entry(key).or_default() += 1;
        }
    }
    counts.into_iter().filter(|&(_, c)| c >= min).map(|(k, _)| k).collect()
}

/// The union of the words' docs, per segment ordinal, ascending and distinct.
pub(crate) fn union_docs(per_word: &[WordSections], segments: usize) -> Vec<Vec<DocId>> {
    // each word's docs come ascending: merged in, no sort
    let mut out: Vec<Vec<DocId>> = vec![Vec::new(); segments];
    let mut merged = Vec::new();
    for word in per_word {
        for (segment, docs) in word.docs.iter().enumerate() {
            let acc = &mut out[segment];
            merged.clear();
            merged.reserve(acc.len() + docs.len());
            let (mut i, mut j) = (0, 0);
            while i < acc.len() && j < docs.len() {
                let (a, b) = (acc[i], docs[j]);
                merged.push(a.min(b));
                i += usize::from(a <= b);
                j += usize::from(b <= a);
            }
            merged.extend_from_slice(&acc[i..]);
            merged.extend_from_slice(&docs[j..]);
            std::mem::swap(acc, &mut merged);
        }
    }
    out
}

/// Wraps a query and admits only the docs whose section is in `allowed`
/// (Otzaria's `SectionFilteredQuery`): the filter runs in the scorer, so
/// counting, the book filter, the negative query and collection all see the
/// filtered doc set.
pub(crate) struct SectionFilteredQuery {
    inner: Box<dyn Query>,
    scope: Option<tantivy::schema::Field>,
    allowed: Arc<SectionSet>,
}

// Sorted, as Otzaria's: a set's order is random.
impl std::fmt::Debug for SectionFilteredQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut allowed: Vec<&u64> = self.allowed.iter().collect();
        allowed.sort_unstable();
        f.debug_struct("SectionFilteredQuery").field("inner", &self.inner).field("allowed", &allowed).finish()
    }
}

impl Clone for SectionFilteredQuery {
    fn clone(&self) -> Self {
        Self { inner: self.inner.box_clone(), scope: self.scope, allowed: self.allowed.clone() }
    }
}

impl SectionFilteredQuery {
    pub(crate) fn new(inner: Box<dyn Query>, scope: Option<tantivy::schema::Field>, allowed: Arc<SectionSet>) -> Self {
        Self { inner, scope, allowed }
    }
}

impl Query for SectionFilteredQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(SectionFilteredWeight { inner: self.inner.weight(enable_scoring)?, scope: self.scope, allowed: self.allowed.clone() }))
    }
}

struct SectionFilteredWeight {
    inner: Box<dyn Weight>,
    scope: Option<tantivy::schema::Field>,
    allowed: Arc<SectionSet>,
}

fn to_tantivy(e: Error) -> tantivy::TantivyError {
    match e {
        Error::Tantivy(t) => t,
        other => tantivy::TantivyError::InternalError(other.to_string()),
    }
}

impl Weight for SectionFilteredWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        if self.allowed.is_empty() {
            return Ok(Box::new(EmptyScorer));
        }
        let inner = self.inner.scorer(reader, boost)?;
        let columns = SectionColumns::open(reader, self.scope).map_err(to_tantivy)?;
        Ok(Box::new(SectionFilteredScorer::new(inner, columns, self.allowed.clone())))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        self.inner.explain(reader, doc)
    }
}

struct SectionFilteredScorer {
    inner: Box<dyn Scorer>,
    columns: SectionColumns,
    allowed: Arc<SectionSet>,
}

impl SectionFilteredScorer {
    fn new(inner: Box<dyn Scorer>, columns: SectionColumns, allowed: Arc<SectionSet>) -> Self {
        let mut scorer = Self { inner, columns, allowed };
        // a fresh doc set already sits on its first matching doc
        let mut doc = scorer.inner.doc();
        while doc != TERMINATED && !scorer.admitted(doc) {
            doc = scorer.inner.advance();
        }
        scorer
    }

    fn admitted(&self, doc: DocId) -> bool {
        self.allowed.contains(&self.columns.key(doc))
    }
}

impl DocSet for SectionFilteredScorer {
    fn advance(&mut self) -> DocId {
        loop {
            let doc = self.inner.advance();
            if doc == TERMINATED || self.admitted(doc) {
                return doc;
            }
        }
    }

    fn seek(&mut self, target: DocId) -> DocId {
        if self.inner.doc() >= target {
            return self.inner.doc();
        }
        let mut doc = self.inner.seek(target);
        while doc != TERMINATED && !self.admitted(doc) {
            doc = self.inner.advance();
        }
        doc
    }

    fn doc(&self) -> DocId {
        self.inner.doc()
    }

    fn size_hint(&self) -> u32 {
        self.inner.size_hint()
    }
}

impl Scorer for SectionFilteredScorer {
    fn score(&mut self) -> Score {
        self.inner.score()
    }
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

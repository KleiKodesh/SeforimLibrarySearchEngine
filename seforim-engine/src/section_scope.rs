//! The same-section scope (Otzaria's `SearchScope::SameSection`,
//! otzaria_search_engine 5babbce `section_scope.rs`): every query word
//! somewhere under one heading, the words spread over the section's lines.
//!
//! The section of a line is Otzaria's (`add_text_book`'s `reference_of_line`):
//! within a book a new section starts at each heading line (a line whose raw
//! text starts with `<h`); the heading belongs to the section it opens, and
//! the lines before a book's first heading form one section. The writer
//! computes it at index time (`index::SectionTracker`) and stores ONE u64 per
//! line, the `section_id` fast field: the line id of the section's opening
//! line (the heading, or the book's first line), so a key is unique across
//! books and never needs the book id. A footnote line (a host's virtual notes
//! book) takes its anchor line's section (`LineDoc::section_of`), as Otzaria
//! indexes a note inside its line.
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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rayon::prelude::*;
use tantivy::columnar::Column;
use tantivy::query::{ConstScorer, EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, Searcher, SegmentReader, TERMINATED};

use crate::index::LineIndex;
use crate::search::CancelToken;
use crate::{Error, Result};

/// A section: the line id of its opening line.
pub(crate) type SectionKey = u64;

/// The `section_id` column of one segment.
#[derive(Clone)]
pub(crate) struct SectionColumns {
    section: Column<u64>,
}

impl SectionColumns {
    pub(crate) fn open(reader: &SegmentReader) -> Result<SectionColumns> {
        Ok(SectionColumns {
            section: reader.fast_fields().u64("section_id")?,
        })
    }

    pub(crate) fn key(&self, doc: DocId) -> SectionKey {
        self.section.first(doc).unwrap_or(u64::MAX)
    }
}

/// An index built before the section field cannot serve the scope.
pub(crate) fn require(index: &LineIndex) -> Result<()> {
    if index.fields.section_id.is_none() {
        return Err(Error::Unsupported(
            "the same-section scope needs an index built with section ids: rebuild the index"
                .into(),
        ));
    }
    Ok(())
}

/// One word's pass-1 result: its alive docs per segment ordinal (ascending;
/// empty unless asked for) and the sections they fall in.
pub(crate) struct WordSections {
    pub(crate) docs: Vec<Vec<DocId>>,
    pub(crate) sections: HashSet<SectionKey>,
}

/// Pass 1 (Otzaria's `SectionIdsCollector`) for each of `weights`: every
/// (word, segment) pair drained on its own task of the engine's search pool. Building a scorer
/// runs the word's walk (and fills its sink). `keep_docs`: also keep the
/// docs (the positive scope serves them in pass 2).
pub(crate) fn collect(
    weights: &[Box<dyn Weight>],
    searcher: &Searcher,
    keep_docs: bool,
    cancel: Option<&CancelToken>,
) -> Result<Vec<WordSections>> {
    let segments = searcher.segment_readers();
    let tasks: Vec<(usize, usize)> = (0..weights.len())
        .flat_map(|w| (0..segments.len()).map(move |s| (w, s)))
        .collect();
    let tasks_len = tasks.len();
    let run = || -> Result<Vec<(usize, usize, Vec<DocId>, HashSet<SectionKey>)>> {
        tasks
            .into_par_iter()
            .map(
                |(w, s)| -> Result<(usize, usize, Vec<DocId>, HashSet<SectionKey>)> {
                    check(cancel)?;
                    let segment = &segments[s];
                    let columns = SectionColumns::open(segment)?;
                    let mut scorer = weights[w].scorer(segment, 1.0)?;
                    let mut docs = Vec::new();
                    let mut sections = HashSet::new();
                    crate::search::drain_alive(
                        scorer.as_mut(),
                        segment.alive_bitset(),
                        cancel,
                        |doc, alive| {
                            if alive {
                                sections.insert(columns.key(doc));
                                if keep_docs {
                                    docs.push(doc);
                                }
                            }
                            std::ops::ControlFlow::Continue(())
                        },
                    )?;
                    Ok((w, s, docs, sections))
                },
            )
            .collect::<Result<Vec<_>>>()
    };
    // the engine's search pool, as the other parallel search steps
    let parts = if tasks_len > 1 {
        crate::pools::search_pool().install(run)?
    } else {
        run()?
    };
    let mut out: Vec<WordSections> = (0..weights.len())
        .map(|_| WordSections {
            docs: vec![Vec::new(); segments.len()],
            sections: HashSet::new(),
        })
        .collect();
    for (w, s, docs, sections) in parts {
        out[w].docs[s] = docs;
        out[w].sections.extend(sections);
    }
    Ok(out)
}

fn check(cancel: Option<&CancelToken>) -> Result<()> {
    if cancel.is_some_and(|t| t.is_cancelled()) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// The sections holding at least `min` of the words (all of them when
/// `min` is their count): an intersection, or a count per section.
pub(crate) fn surviving(per_word: Vec<HashSet<SectionKey>>, min: usize) -> HashSet<SectionKey> {
    let n = per_word.len();
    if n == 0 {
        return HashSet::new();
    }
    if min >= n {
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
    let mut counts: HashMap<SectionKey, usize> = HashMap::new();
    for set in per_word {
        for key in set {
            *counts.entry(key).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|&(_, c)| c >= min)
        .map(|(k, _)| k)
        .collect()
}

/// The union of the words' docs, per segment ordinal, ascending and distinct.
pub(crate) fn union_docs(per_word: &[WordSections], segments: usize) -> Vec<Vec<DocId>> {
    let mut out: Vec<Vec<DocId>> = vec![Vec::new(); segments];
    for word in per_word {
        for (segment, docs) in word.docs.iter().enumerate() {
            out[segment].extend_from_slice(docs);
        }
    }
    for docs in &mut out {
        docs.sort_unstable();
        docs.dedup();
    }
    out
}

/// Wraps a query and admits only the docs whose section is in `allowed`
/// (Otzaria's `SectionFilteredQuery`): the filter runs in the scorer, so
/// counting, the book filter, the negative query and collection all see the
/// filtered doc set.
pub(crate) struct SectionFilteredQuery {
    inner: Box<dyn Query>,
    allowed: Arc<HashSet<SectionKey>>,
}

// Sorted, as Otzaria's: a set's order is random.
impl std::fmt::Debug for SectionFilteredQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut allowed: Vec<&u64> = self.allowed.iter().collect();
        allowed.sort_unstable();
        f.debug_struct("SectionFilteredQuery")
            .field("inner", &self.inner)
            .field("allowed", &allowed)
            .finish()
    }
}

impl Clone for SectionFilteredQuery {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.box_clone(),
            allowed: self.allowed.clone(),
        }
    }
}

impl SectionFilteredQuery {
    pub(crate) fn new(inner: Box<dyn Query>, allowed: Arc<HashSet<SectionKey>>) -> Self {
        Self { inner, allowed }
    }
}

impl Query for SectionFilteredQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(SectionFilteredWeight {
            inner: self.inner.weight(enable_scoring)?,
            allowed: self.allowed.clone(),
        }))
    }
}

struct SectionFilteredWeight {
    inner: Box<dyn Weight>,
    allowed: Arc<HashSet<SectionKey>>,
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
        let columns = SectionColumns::open(reader).map_err(to_tantivy)?;
        Ok(Box::new(SectionFilteredScorer::new(
            inner,
            columns,
            self.allowed.clone(),
        )))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        self.inner.explain(reader, doc)
    }
}

struct SectionFilteredScorer {
    inner: Box<dyn Scorer>,
    columns: SectionColumns,
    allowed: Arc<HashSet<SectionKey>>,
}

impl SectionFilteredScorer {
    fn new(
        inner: Box<dyn Scorer>,
        columns: SectionColumns,
        allowed: Arc<HashSet<SectionKey>>,
    ) -> Self {
        let mut scorer = Self {
            inner,
            columns,
            allowed,
        };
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
    docs: std::sync::Arc<HashMap<tantivy::index::SegmentId, Vec<DocId>>>,
}

impl std::fmt::Debug for DocSetQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n: usize = self.docs.values().map(Vec::len).sum();
        write!(f, "DocSetQuery({n} docs)")
    }
}

impl DocSetQuery {
    /// `docs` per segment ordinal of `searcher`, ascending and distinct.
    pub(crate) fn new(searcher: &Searcher, docs: Vec<Vec<DocId>>) -> DocSetQuery {
        let map = searcher
            .segment_readers()
            .iter()
            .map(|r| r.segment_id())
            .zip(docs)
            .collect();
        DocSetQuery {
            docs: std::sync::Arc::new(map),
        }
    }
}

impl Query for DocSetQuery {
    fn weight(&self, _enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(DocSetWeight {
            docs: self.docs.clone(),
        }))
    }
}

struct DocSetWeight {
    docs: std::sync::Arc<HashMap<tantivy::index::SegmentId, Vec<DocId>>>,
}

impl Weight for DocSetWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let docs = self
            .docs
            .get(&reader.segment_id())
            .cloned()
            .unwrap_or_default();
        Ok(Box::new(ConstScorer::new(
            SortedDocs { docs, cursor: 0 },
            boost,
        )))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let found = self
            .docs
            .get(&reader.segment_id())
            .is_some_and(|d| d.binary_search(&doc).is_ok());
        if !found {
            return Err(tantivy::TantivyError::InvalidArgument(format!(
                "doc {doc} is not in the section scope"
            )));
        }
        Ok(Explanation::new("DocSetQuery", 1.0))
    }
}

/// A sorted, distinct doc list as a doc set.
struct SortedDocs {
    docs: Vec<DocId>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use tantivy::query::AllQuery;

    /// Otzaria's `equal_filters_print_the_same`: the Debug text does not
    /// depend on the set's order.
    #[test]
    fn equal_filters_print_the_same() {
        let forward: HashSet<u64> = (0..64).collect();
        let backward: HashSet<u64> = (0..64).rev().collect();
        let print = |allowed| {
            format!(
                "{:?}",
                SectionFilteredQuery::new(Box::new(AllQuery), Arc::new(allowed))
            )
        };
        assert_eq!(print(forward), print(backward));
    }

    #[test]
    fn surviving_intersects_or_counts() {
        let a: HashSet<u64> = [1, 2, 3].into();
        let b: HashSet<u64> = [2, 3, 4].into();
        let c: HashSet<u64> = [3, 4, 5].into();
        assert_eq!(
            surviving(vec![a.clone(), b.clone(), c.clone()], 3),
            HashSet::from([3])
        );
        let mut two: Vec<u64> = surviving(vec![a, b, c], 2).into_iter().collect();
        two.sort_unstable();
        assert_eq!(two, vec![2, 3, 4]);
    }
}

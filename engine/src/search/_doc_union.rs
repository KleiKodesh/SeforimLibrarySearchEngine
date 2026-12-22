//! The docs of several terms' postings, asked in ascending order: only the
//! postings behind the asked doc move (a min-heap by current doc), so a doc
//! costs the terms that hold it, not every term (`SimpleUnion` seeks each
//! one: a common word's marked spellings, or an open line-regex atom such as
//! `רב*`, can be hundreds of terms). Shared by the relevance order's parts
//! ([`crate::search::order`]) and the line regex's word positions
//! ([`crate::search::_line_shape`]).

use tantivy::postings::{Postings, SegmentPostings};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, InvertedIndexReader, Term};

use crate::Result;

pub(crate) struct DocUnion {
    postings: Vec<SegmentPostings>,
    heap: std::collections::BinaryHeap<std::cmp::Reverse<(DocId, u32)>>,
    /// The summed doc counts of the terms (an upper bound of the docs).
    docs: u32,
    /// The postings on the current doc ([`DocUnion::positions`]'s scratch).
    at: Vec<u32>,
}

impl DocUnion {
    /// The union of `terms` in this segment; None when no term is in it.
    pub(crate) fn open<S: AsRef<str>>(
        inverted: &InvertedIndexReader,
        field: Field,
        terms: &[S],
        option: IndexRecordOption,
    ) -> Result<Option<DocUnion>> {
        let mut postings = Vec::new();
        for t in terms {
            if let Some(p) = inverted.read_postings(&Term::from_field_text(field, t.as_ref()), option)? {
                postings.push(p);
            }
        }
        Ok(DocUnion::new(postings))
    }

    /// The union of these postings; None when there are none.
    pub(crate) fn new(postings: Vec<SegmentPostings>) -> Option<DocUnion> {
        if postings.is_empty() {
            return None;
        }
        let docs = postings.iter().map(|p| p.size_hint()).fold(0u32, u32::saturating_add);
        let heap = postings
            .iter()
            .enumerate()
            .filter(|(_, p)| p.doc() != tantivy::TERMINATED)
            .map(|(i, p)| std::cmp::Reverse((p.doc(), i as u32)))
            .collect();
        Some(DocUnion { postings, heap, docs, at: Vec::new() })
    }

    /// The summed doc counts of the terms.
    pub(crate) fn docs(&self) -> u32 {
        self.docs
    }

    /// The current doc (TERMINATED: none left).
    pub(crate) fn doc(&self) -> DocId {
        self.heap.peek().map_or(tantivy::TERMINATED, |r| r.0 .0)
    }

    /// The first doc at or after `target` a term holds: every posting
    /// behind it moved there or past it (the heap's top moved in place).
    pub(crate) fn seek(&mut self, target: DocId) -> DocId {
        while let Some(mut top) = self.heap.peek_mut() {
            let std::cmp::Reverse((at, i)) = *top;
            if at >= target {
                break;
            }
            let next = self.postings[i as usize].seek(target);
            if next == tantivy::TERMINATED {
                std::collections::binary_heap::PeekMut::pop(top);
            } else {
                *top = std::cmp::Reverse((next, i));
            }
        }
        self.doc()
    }

    /// The doc after the current one.
    pub(crate) fn advance(&mut self) -> DocId {
        let d = self.doc();
        if d == tantivy::TERMINATED {
            return d;
        }
        self.seek(d + 1)
    }

    /// True when a term holds `doc` (docs asked in ascending order).
    pub(crate) fn holds(&mut self, doc: DocId) -> bool {
        self.seek(doc) == doc
    }

    /// Appends the positions of every term at the current doc to `out`,
    /// sorted and deduplicated (postings opened with positions).
    pub(crate) fn positions(&mut self, out: &mut Vec<u32>) {
        let d = self.doc();
        if d == tantivy::TERMINATED {
            return;
        }
        // the postings on `d` are the heap's top ones: taken off and put
        // back (not a walk over every term's entry)
        self.at.clear();
        while let Some(&std::cmp::Reverse((top, i))) = self.heap.peek() {
            if top != d {
                break;
            }
            self.heap.pop();
            self.at.push(i);
        }
        for &i in &self.at {
            self.postings[i as usize].append_positions_with_offset(0, out);
            self.heap.push(std::cmp::Reverse((d, i)));
        }
        if self.at.len() > 1 {
            out.sort_unstable();
            out.dedup();
        }
    }
}

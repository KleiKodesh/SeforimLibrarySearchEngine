//! What a filtered semantic search weighs besides the books it admits: a port
//! of otzaria_search_engine 7.2.0 `semantic_moves.rs` (`SetView`, `Arrival`,
//! `Known`, `Postings`), part of the Otzaria-compat option
//! ([`crate::semantic::SemanticOptions::otzaria_compat`]).
//!
//! A filtered search scans only the vectors with a record in an admitted
//! book, and a set's records say where its texts were when it was built. A
//! text that has since moved into an admitted book from a book the filter
//! does not admit is never reached by that scan. So a planned search reads
//! every admitted book's **arrivals** (its live texts, by `chunk_key` value,
//! that no live record of the set places in it, with the live slots holding
//! their vectors), kept with the view under the book's postings and its text
//! hash; the vectors no admitted book's records reach are **unreached** and
//! weighed beside the scan. An unfiltered search plans every book, with
//! nothing unreached.
//!
//! User's note (2026-11-23): keeping the vector set in step with the library
//! is the UPDATE logic's job, not the search engine's; this is ported only so
//! the Otzaria host behaves as Otzaria does.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use seforim_vectors::moves::SetReads;
use seforim_vectors::scan::SlotRef;
use seforim_vectors::set::SegmentSet;

/// Where a book's lines are in the index: every segment that holds one, with
/// how many documents of that segment are deleted. The same postings are the
/// same lines.
pub(crate) type Postings = Vec<(String, u32)>;

/// A text a book holds that no live record of the set places in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Arrival {
    /// The live slot of its vector.
    pub(crate) slot: SlotRef,
    /// The first line of the book that holds it: where the resolver looks first.
    pub(crate) ordinal: u32,
}

/// What a view knows of a book.
#[derive(Clone)]
pub(crate) enum Known {
    Arrivals(Arc<[Arrival]>),
    /// The texts it holds that the set does not record in it, by value and
    /// first line, not yet looked up in the set.
    Unlooked(Arc<[(u64, u32)]>),
}

struct Arrivals {
    postings: Postings,
    /// The book's text hash then, when its lines agree on one; 0 never matches.
    text_hash: u64,
    known: Known,
}

/// One generation of an open vector set as a plan reads it.
pub(crate) struct SetView {
    /// Unique to this open: a plan made with another view is not this one's.
    id: u64,
    reads: SetReads,
    arrivals: Mutex<HashMap<Arc<str>, Arrivals>>,
}

impl SetView {
    pub(crate) fn new(set: Arc<SegmentSet>) -> Self {
        static OPENED: AtomicU64 = AtomicU64::new(0);
        SetView {
            id: OPENED.fetch_add(1, Ordering::Relaxed),
            reads: SetReads::new(set),
            arrivals: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn reads(&self) -> &SetReads {
        &self.reads
    }

    pub(crate) fn generation(&self) -> u64 {
        self.reads.generation()
    }

    /// What the view knows of `book`, when its postings are those given.
    pub(crate) fn known_arrivals(&self, book: &str, postings: &Postings) -> Option<(u64, Known)> {
        let arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        let known = arrivals.get(book)?;
        (known.postings == *postings).then(|| (known.text_hash, known.known.clone()))
    }

    /// What the view knows of `book` when its text is still `text_hash` (a
    /// merge moved its lines): the postings are updated to these.
    pub(crate) fn known_arrivals_of_text(
        &self,
        book: &str,
        text_hash: u64,
        postings: &Postings,
    ) -> Option<Known> {
        if text_hash == 0 {
            return None;
        }
        let mut arrivals = self.arrivals.lock().unwrap_or_else(PoisonError::into_inner);
        let known = arrivals.get_mut(book)?;
        if known.text_hash != text_hash {
            return None;
        }
        known.postings.clone_from(postings);
        Some(known.known.clone())
    }

    pub(crate) fn remember_arrivals(
        &self,
        book: Arc<str>,
        postings: Postings,
        text_hash: u64,
        known: Known,
    ) {
        self.arrivals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                book,
                Arrivals {
                    postings,
                    text_hash,
                    known,
                },
            );
    }
}

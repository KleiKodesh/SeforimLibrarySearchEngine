//! Running a search ([`LineIndex::search`]): one tantivy BooleanQuery of per-group walks, every
//! matching line with its placement in catalog order (or the requested order), and a
//! [`SnippetSession`] (in `search::snippets::session`) filled with the groups' matched words (from
//! the sinks) for FtsLib snippet location over the texts the host fetches.
//!
//! Holds: [`CancelToken`], [`PlacedHit`], [`SearchResult`] / [`SearchInfo`] / [`HitCounts`], the hit
//! scope ([`PositionSet`], books / ranges), [`SearchPaths`], the collectors, and the search itself.
//! The request types are in `search::options`.
//!
//! Section: `streamed_hits` (a search whose hits a producer thread streams in batches).

use crate::{
    ExactTermsQuery, HebrewFuzzyQuery, HebrewRegexQuery, HebrewWalkQuery, HebrewWildcardQuery, PreparedQueryGroups,
    Proximity, SnippetWindowLocator, WalkOptions,
};
use serde::{Deserialize, Serialize};
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::columnar::Column;
use std::sync::Arc;

use tantivy::query::{
    BooleanQuery, MatchedTermsSink, Occur, Query, SpanQuery, SpanTermSource,
};
use tantivy::{DocId, Score, SegmentOrdinal, SegmentReader};

use crate::search::_cross_line::{self as cross_line, CrossInput, CrossMatcher, CrossRule};
use crate::index::fm_index::expansion;
use crate::search::_same_section::{self as same_section, DocSetQuery, SectionColumns};
use crate::index::fm_index::FmIndex;
use crate::index::lines::LineIndex;
use crate::search::options::{GroupSpec, SearchOptions, SearchRequest, WalkOptionsSpec};
use crate::search::snippets::session::{HitText, HitWindows, Matcher, NegativeFilter, Snippet, SnippetSession, TermTable, WordWindow};
use crate::search::order::{self, ResultsOrder};
use crate::{Error, Result};

/// Cancels a running search from another thread (Otzaria's
/// `cancel_lexical_search`). Cheap to clone; every clone shares one flag. A
/// token cannot be reset: a new search takes a new token. Checked before
/// the query weight (the walks), per segment, every 4096 collected docs,
/// and per chunk of every snippet locate / count batch; a cancelled call
/// returns [`Error::Cancelled`].
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<CancelState>);

/// A token's flag and what its cancel wakes: a parked stream producer
/// ([`streamed_hits::Wake`]) or a linked token ([`CancelToken::link`]).
#[derive(Default)]
struct CancelState {
    flag: Arc<std::sync::atomic::AtomicBool>,
    listeners: std::sync::Mutex<Vec<Listener>>,
}

enum Listener {
    Wake(std::sync::Weak<streamed_hits::Wake>),
    Token(std::sync::Weak<CancelState>),
}

impl std::fmt::Debug for CancelState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelState").field("cancelled", &self.flag.load(std::sync::atomic::Ordering::Relaxed)).finish()
    }
}

/// While held, cancelling the token it came from also cancels the linked one
/// ([`CancelToken::link`]); dropped, the link ends.
pub(crate) struct CancelLink<'a> {
    from: &'a CancelToken,
    to: std::sync::Weak<CancelState>,
}

impl Drop for CancelLink<'_> {
    fn drop(&mut self) {
        let mut l = self.from.0.listeners.lock().unwrap_or_else(|e| e.into_inner());
        l.retain(|x| !matches!(x, Listener::Token(t) if t.ptr_eq(&self.to)));
    }
}

/// Walks `scorer` from its current doc to the end, calling `step(doc,
/// alive)` for every doc (alive = not deleted: `for_each_no_score` and a
/// raw scorer do not skip deleted docs) and checking `cancel` every 4096
/// docs. `step` returning `Break` stops before consuming that doc. Returns
/// the doc it stopped at (`TERMINATED` when spent). The one alive-checked
/// drain every hand-walked scorer goes through.
/// A segment of at least this many docs (past the resume point) is
/// collected in doc ranges on the search pool.
const PARALLEL_COLLECT_MIN_DOCS: usize = 256 * 1024;

/// A streamed relevance order of any-order words scans at most this many
/// hits for its first places (`order::bounded_first_places`); fewer hits
/// are all scored at once (in parallel, it costs little).
const BOUNDED_SCAN_LIMIT: usize = 8 * crate::search::searcher::streamed_hits::FIRST_CHUNK;

/// A generation order reads generations with few lines together, as one band sorted whole: the
/// first band up to this many docs, each next one up to 4 times more, at most
/// [`BAND_DOCS_MAX`]. So a band costs about what was read before it, and an order of thousands of
/// generations (one per book) opens the query's postings a few times, not once per generation.
const FIRST_BAND_DOCS: u64 = 4096;
const BAND_DOCS_MAX: u64 = 1 << 20;

/// Per segment, the doc ranges a scan reads (inclusive, sorted, disjoint); None: all of it.
pub(crate) type SegmentRanges = Vec<Option<Vec<(DocId, DocId)>>>;

/// A group of books in a search's order, scanned in catalog order in every segment.
pub(crate) struct OrderGroup {
    /// The filter of the hits found in `ranges`.
    pub(crate) scan: Option<Arc<HitScope>>,
    /// The group's books within the request's scope: the cross-line pass's filter.
    pub(crate) books: Option<Arc<HitScope>>,
    pub(crate) ranges: SegmentRanges,
    /// Several generations read together: the group's hits are sorted before the first goes out.
    pub(crate) mixed: bool,
}

/// A search's order as groups of books, one after the other.
pub(crate) type OrderGroups = std::collections::VecDeque<OrderGroup>;

/// Every hit of `weight` in `segment` (its ordinal `ord`) from doc `start` on, with its doc, in
/// doc order. A large segment is collected in doc ranges on the search pool, each with its own
/// scorer and collector, joined in doc order; `first`, a scorer the walks already ran in, takes
/// the first range (else it is built here, before the fan-out: a walk's capped term set,
/// computed by the weight's first scorer, is then computed once, not by every range at once).
pub(crate) fn collect_segment(
    weight: &dyn tantivy::query::Weight,
    segment: &SegmentReader,
    ord: SegmentOrdinal,
    collector: &PlacedCollector,
    start: DocId,
    cancel: Option<&CancelToken>,
    first: Option<Box<dyn tantivy::query::Scorer>>,
) -> Result<(Vec<PlacedHit>, Vec<DocId>)> {
    use rayon::prelude::*;
    let pool = crate::search::searcher::pool::search_pool();
    let ranges = parallel_ranges(start, segment.max_doc());
    let first = match first {
        Some(scorer) => scorer,
        None => pool.install(|| weight.scorer(segment, 1.0))?,
    };
    let first = std::sync::Mutex::new(Some(first));
    let range = |i: usize, lo: DocId, hi: DocId| -> Result<(Vec<PlacedHit>, Vec<DocId>)> {
        let mut child = collector.for_segment(ord, segment)?;
        let built = if i == 0 { first.lock().unwrap_or_else(|e| e.into_inner()).take() } else { None };
        let mut scorer = match built {
            Some(scorer) => scorer,
            None => weight.scorer(segment, 1.0)?,
        };
        if scorer.doc() < lo {
            scorer.seek(lo);
        }
        drain_alive(scorer.as_mut(), segment.alive_bitset(), cancel, |doc, alive| {
            if doc >= hi {
                return std::ops::ControlFlow::Break(());
            }
            if alive {
                child.collect(doc, 0.0);
            }
            std::ops::ControlFlow::Continue(())
        })?;
        Ok(child.drain())
    };
    let parts: Vec<Result<(Vec<PlacedHit>, Vec<DocId>)>> = if ranges.len() > 1 {
        pool.install(|| ranges.par_iter().enumerate().map(|(i, &(lo, hi))| range(i, lo, hi)).collect())
    } else {
        vec![range(0, ranges[0].0, ranges[0].1)]
    };
    let (mut hits, mut docs) = (Vec::new(), Vec::new());
    for part in parts {
        let (h, d) = part?;
        hits.extend(h);
        docs.extend(d);
    }
    Ok((hits, docs))
}

/// The doc ranges `[start, max_doc)` is collected or counted in: 2 per
/// search-pool thread when the segment is large and there are several
/// threads, else one.
fn parallel_ranges(start: DocId, max_doc: DocId) -> Vec<(DocId, DocId)> {
    let threads = crate::search::searcher::pool::search_pool().current_num_threads() as u32;
    if threads > 1 && max_doc.saturating_sub(start) as usize >= PARALLEL_COLLECT_MIN_DOCS {
        let span = (max_doc - start).div_ceil(threads * 2);
        (0..threads * 2).map(|i| (start + i * span, (start + (i + 1) * span).min(max_doc))).filter(|(lo, hi)| lo < hi).collect()
    } else {
        vec![(start, max_doc)]
    }
}

pub(crate) fn drain_alive(
    scorer: &mut dyn tantivy::DocSet,
    alive: Option<&tantivy::fastfield::AliveBitSet>,
    cancel: Option<&CancelToken>,
    mut step: impl FnMut(DocId, bool) -> std::ops::ControlFlow<()>,
) -> Result<DocId> {
    let mut doc = scorer.doc();
    let mut seen = 0u32;
    while doc != tantivy::TERMINATED {
        if step(doc, alive.is_none_or(|a| a.is_alive(doc))).is_break() {
            break;
        }
        seen = seen.wrapping_add(1);
        if seen % 4096 == 0 {
            CancelToken::check(cancel)?;
        }
        doc = scorer.advance();
    }
    Ok(doc)
}

impl CancelToken {
    /// A token that is not cancelled.
    pub fn new() -> CancelToken {
        CancelToken::default()
    }

    /// Asks the search holding this token to stop. Returns at once (a stream
    /// producer parked for its host is woken to end).
    pub fn cancel(&self) {
        self.0.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        let listeners = std::mem::take(&mut *self.0.listeners.lock().unwrap_or_else(|e| e.into_inner()));
        for l in listeners {
            match l {
                Listener::Wake(w) => {
                    if let Some(w) = w.upgrade() {
                        w.poke();
                    }
                }
                Listener::Token(t) => {
                    if let Some(t) = t.upgrade() {
                        CancelToken(t).cancel();
                    }
                }
            }
        }
    }

    /// Whether [`cancel`](Self::cancel) has been called.
    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The shared flag (for a tantivy operation that takes one).
    pub fn flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.0.flag.clone()
    }

    fn listen(&self, l: Listener) {
        {
            let mut all = self.0.listeners.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|x| match x {
                Listener::Wake(w) => w.strong_count() > 0,
                Listener::Token(t) => t.strong_count() > 0,
            });
            all.push(l);
        }
        // cancelled before (or while) it was added: the cancel may have missed it
        if self.is_cancelled() {
            self.cancel();
        }
    }

    /// `wake` is poked when this token is cancelled (a parked producer ends).
    pub(crate) fn wake_on_cancel(&self, wake: &Arc<streamed_hits::Wake>) {
        self.listen(Listener::Wake(Arc::downgrade(wake)));
    }

    /// From now on, cancelling this token also cancels `to` (for as long as
    /// `to` lives).
    pub(crate) fn cancels(&self, to: &CancelToken) {
        self.listen(Listener::Token(Arc::downgrade(&to.0)));
    }

    /// While the returned link is held, cancelling this token cancels `to`.
    pub(crate) fn link<'a>(&'a self, to: &CancelToken) -> CancelLink<'a> {
        let weak = Arc::downgrade(&to.0);
        self.listen(Listener::Token(weak.clone()));
        CancelLink { from: self, to: weak }
    }

    pub(crate) fn check(token: Option<&CancelToken>) -> Result<()> {
        if token.is_some_and(|t| t.is_cancelled()) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// True when `group` has a [`GroupSpec::Unmarked`] member.
fn has_unmarked(group: &GroupSpec) -> bool {
    match group {
        GroupSpec::Unmarked { .. } => true,
        GroupSpec::Any { alternatives } => alternatives.iter().any(has_unmarked),
        GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => has_unmarked(group),
        _ => false,
    }
}

/// True when a word of `group` expands under a cap (`cap`: the request's, 0 = none).
fn is_capped(group: &GroupSpec, cap: usize) -> bool {
    match group {
        GroupSpec::Any { alternatives } => alternatives.iter().any(|g| is_capped(g, cap)),
        GroupSpec::Capped { group, cap } => is_capped(group, *cap),
        GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } => is_capped(group, cap),
        _ => cap != 0,
    }
}

/// A weight as a query and as its weight: the queries that hold it share its
/// dictionary walks (each runs once).
#[derive(Clone)]
struct SharedWeight(Arc<dyn tantivy::query::Weight>);

impl std::fmt::Debug for SharedWeight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedWeight")
    }
}

impl Query for SharedWeight {
    fn weight(&self, _: tantivy::query::EnableScoring<'_>) -> tantivy::Result<Box<dyn tantivy::query::Weight>> {
        Ok(Box::new(self.clone()))
    }
}

impl tantivy::query::Weight for SharedWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn tantivy::query::Scorer>> {
        self.0.scorer(reader, boost)
    }

    fn collect_matched_terms(&self, reader: &SegmentReader) -> tantivy::Result<()> {
        self.0.collect_matched_terms(reader)
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<tantivy::query::Explanation> {
        self.0.explain(reader, doc)
    }
}

/// Sets `phrase_word` on every word of `group`.
fn mark_phrase_word(group: &mut GroupSpec) {
    match group {
        GroupSpec::Word { options, .. } => options.phrase_word = true,
        GroupSpec::Any { alternatives } => alternatives.iter_mut().for_each(mark_phrase_word),
        GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
            mark_phrase_word(group)
        }
        _ => {}
    }
}

/// One matching line (hits come in the requested order, catalog by default): only the ids the index keeps. The
/// host fetches its text (and any placement: line index, section) from
/// SQLite by `line_id` and locates the snippet through the session.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlacedHit {
    pub position: u64,
    pub line_id: u64,
    pub book_id: u64,
    /// Cross-line matching: the next line's id when the match may continue
    /// onto it (a cross-line hit, or an in-line candidate the text decides).
    /// The host then locates the hit with both texts
    /// ([`SnippetSession::locate_pair`]). None otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_line_id: Option<u64>,
}

/// What a search returns: every matching line in the requested order
/// (catalog order by default), and the session to locate their snippets.
pub struct SearchResult {
    pub hits: Vec<PlacedHit>,
    pub session: SnippetSession,
    /// Text validation progress for the exact count (see `count_batch`).
    tally: CountTally,
    /// Relevance order only: each hit's score, aligned with `hits`.
    scores: Option<Vec<Score>>,
    /// The adjacency boost's words left to the texts (see
    /// [`SearchRequest::fuzzy_phrase_from_texts`]).
    text_phrase: Option<Vec<Vec<String>>>,
    /// Notices about how the search was served (see [`notices`](Self::notices)).
    notices: Vec<String>,
    /// A walk hit its expansion cap (see [`truncated`](Self::truncated)).
    truncated: bool,
    /// The search was declined (see [`declined`](Self::declined)).
    declined: bool,
    /// See [`SearchInfo::order_stamp`].
    order_stamp: String,
    /// The hits still being decided from the index positions (issue #21,
    /// `crate::search::searcher::streamed_hits`): `hits` holds the ones decided so far, every one
    /// passing. None: `hits` is complete.
    stream: Option<crate::search::searcher::streamed_hits::HitStream>,
    /// See `SearchRequest::word_windows`: aligned with `hits`, decided during
    /// the search. None: not asked, or read on demand (`pending_windows`).
    windows: Option<HitWindows>,
    /// `SearchRequest::word_windows` of a search no rule of which needs the
    /// positions (`SearchPaths::windows_on_demand`): the hits pass as they
    /// come, and [`word_windows`](Self::word_windows) reads the positions of
    /// the hits asked only.
    pending_windows: Option<crate::search::searcher::streamed_hits::HitFilter>,
    /// `SearchRequest::by_score`: the number of lines the search matched before the best
    /// were kept (None: not known until every hit is decided).
    pub(crate) scored_total: Option<usize>,
    /// `SearchRequest::by_score`: the candidates left out as the semantic key cannot name them.
    pub(crate) out_of_key: usize,
    /// `SearchRequest::count_only`: the hits counted as the scorer yielded
    /// them (none collected); [`counts`](Self::counts) returns these.
    counted: Option<HitCounts>,
    /// `SearchRequest::max_hits`: the most hits kept (None = every hit).
    max_hits: Option<u64>,
    /// The stream ended with this error (None: it did not fail): every
    /// later pull returns it again and the result never reads as complete.
    failed: Option<Failure>,
}

/// How a streamed search failed (see `SearchResult::failed`).
#[derive(Debug, Clone)]
enum Failure {
    Cancelled,
    Error(String),
}

impl Failure {
    fn of(e: &Error) -> Failure {
        match e {
            Error::Cancelled => Failure::Cancelled,
            e => Failure::Error(e.to_string()),
        }
    }

    fn error(&self) -> Error {
        match self {
            Failure::Cancelled => Error::Cancelled,
            Failure::Error(m) => Error::Unsupported(format!("the search failed: {m}")),
        }
    }
}

/// How a search was served (see [`SearchResult::info`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchInfo {
    /// See [`SearchResult::notices`].
    pub notices: Vec<String>,
    /// See [`SearchResult::truncated`].
    pub truncated: bool,
    /// See [`SearchResult::declined`].
    #[serde(default)]
    pub declined: bool,
    /// The identity of the catalog order the hits' positions belong to
    /// (the index snapshot searched: its segments and their deletes). Pass
    /// it back as `resume_stamp` with `after_position` to resume safely
    /// (issue #12); any commit, merge or rebuild changes it.
    #[serde(default)]
    pub order_stamp: String,
}

/// Exact totals of a search: the lines that pass every filter (including
/// the distance / order / proximity / negative checks), in all and per
/// book (Otzaria's `count` / `count_by_book`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitCounts {
    /// Lines that passed, among the hits counted so far.
    pub total: u64,
    /// `(book_id, lines)`, ascending book id; books with no line absent.
    pub books: Vec<(u64, u64)>,
    /// Hits counted so far (from the first, in hit order).
    pub validated: u64,
    /// True when every hit is counted: `total` and `books` are final.
    pub exact: bool,
}

/// The totals of a search without its hits ([`LineIndex::count`]): Otzaria's
/// `count` / `count_by_book` for a request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchCount {
    /// Lines that pass every filter (exact), or, when `exact` is false, every
    /// candidate line (an upper bound: an index without positions whose
    /// distance / order / phrase / negative rule is checked on the line
    /// texts, or a line regex; the host then counts through a search,
    /// [`SearchResult::count_batch`]).
    pub total: u64,
    /// `(book_id, lines)`, ascending book id; books with no line absent.
    pub books: Vec<(u64, u64)>,
    /// See `total`.
    pub exact: bool,
    /// A walk hit its expansion cap (see [`SearchResult::truncated`]).
    pub truncated: bool,
    /// The search was declined (see [`SearchResult::declined`]): no count.
    pub declined: bool,
    /// See [`SearchResult::notices`].
    pub notices: Vec<String>,
}

#[derive(Debug, Default)]
struct CountTally {
    validated: usize,
    books: std::collections::BTreeMap<u64, u64>,
    total: u64,
}

impl SearchResult {
    pub(crate) fn new(hits: Vec<PlacedHit>, session: SnippetSession) -> SearchResult {
        SearchResult {
            hits,
            session,
            tally: CountTally::default(),
            scores: None,
            text_phrase: None,
            notices: Vec::new(),
            truncated: false,
            declined: false,
            order_stamp: String::new(),
            stream: None,
            windows: None,
            pending_windows: None,
            scored_total: None,
            out_of_key: 0,
            counted: None,
            max_hits: None,
            failed: None,
        }
    }

    /// A result whose hits a producer thread streams (see `crate::search::searcher::streamed_hits`).
    /// `threads`: the searched index's (its producer is one of them).
    pub(crate) fn streamed(
        threads: &crate::index::lines::Threads,
        session: SnippetSession,
        source: crate::search::searcher::streamed_hits::Source,
        filter: Option<crate::search::searcher::streamed_hits::HitFilter>,
        relevance: bool,
    ) -> Result<SearchResult> {
        Self::streamed_shaped(threads, session, source, filter, relevance, crate::search::searcher::streamed_hits::Shape::default())
    }

    /// [`streamed`](Self::streamed); `bounded`: the producer waits for the
    /// host (at most one batch ahead of the hits taken in), for a source
    /// that may hold every line (a line regex with no selective word).
    pub(crate) fn streamed_with(
        threads: &crate::index::lines::Threads,
        session: SnippetSession,
        source: crate::search::searcher::streamed_hits::Source,
        filter: Option<crate::search::searcher::streamed_hits::HitFilter>,
        relevance: bool,
        bounded: bool,
    ) -> Result<SearchResult> {
        let shape = crate::search::searcher::streamed_hits::Shape { bounded, ..Default::default() };
        Self::streamed_shaped(threads, session, source, filter, relevance, shape)
    }

    /// [`streamed`](Self::streamed) of the given [`Shape`](crate::search::searcher::streamed_hits::Shape).
    pub(crate) fn streamed_shaped(
        threads: &crate::index::lines::Threads,
        mut session: SnippetSession,
        source: crate::search::searcher::streamed_hits::Source,
        filter: Option<crate::search::searcher::streamed_hits::HitFilter>,
        relevance: bool,
        shape: crate::search::searcher::streamed_hits::Shape,
    ) -> Result<SearchResult> {
        let bounded = shape.bounded;
        // windows decided during the search (else none, or read on demand)
        let windows = filter.as_ref().is_some_and(|f| f.windows);
        // decided from positions, the hits are exact as they arrive: no text decides
        // them (without a filter the flag already says what the hits need: an index
        // without positions streams candidates the text still decides)
        if filter.is_some() {
            session.count_needs_text = false;
        }
        let (tx, rx, wake) = if bounded {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let wake = std::sync::Arc::new(crate::search::searcher::streamed_hits::Wake::default());
            (crate::search::searcher::streamed_hits::Tx::Bounded(tx, wake.clone()), rx, Some(wake))
        } else {
            let (tx, rx) = std::sync::mpsc::channel();
            (crate::search::searcher::streamed_hits::Tx::Free(tx), rx, None)
        };
        // the producer's own token: the search's cancel and the index's
        // close_wait both stop it
        let stop = CancelToken::new();
        if let Some(search) = &session.cancel {
            search.cancels(&stop);
        }
        threads.closing.cancels(&stop);
        let cancel = Some(stop.clone());
        let demand = std::sync::Arc::new(crate::search::searcher::streamed_hits::Wake::default());
        let wanted = demand.clone();
        // a cancel wakes a producer waiting for the host
        if let Some(c) = &cancel {
            c.wake_on_cancel(&demand);
            if let Some(w) = &wake {
                c.wake_on_cancel(w);
            }
        }
        // its own short name (Linux keeps 15 bytes; the pool's threads are
        // "seforim-search-N")
        threads
            .spawn("seforim-stream", move || {
                // a panic must not read as a complete stream (the sender
                // dropped): it ends the stream with an error
                let fail = tx.clone();
                let fail_cancel = cancel.clone();
                let run = std::panic::AssertUnwindSafe(|| crate::search::searcher::streamed_hits::produce(source, filter, cancel, tx, &wanted, shape));
                if std::panic::catch_unwind(run).is_err() {
                    fail.send(Err(Error::Unsupported("internal panic in the search stream".into())), fail_cancel.as_ref());
                }
            })
            .map_err(Error::Io)?;
        let mut r = SearchResult::new(Vec::new(), session);
        r.stream = Some(crate::search::searcher::streamed_hits::HitStream { rx, wake, demand, stop, idle: 0 });
        if windows {
            r.windows = Some(HitWindows::default());
        }
        if relevance {
            r.scores = Some(Vec::new());
        }
        Ok(r)
    }

    /// Streaming (issue #21): takes in the hits decided so far, waiting
    /// until at least `min_hits` hits are in, the search is complete, or
    /// `timeout` passes (None: no limit). Returns true once every hit is in
    /// ([`hits`](Self::hits) final, [`counts`](Self::counts) exact). A
    /// result that does not stream is complete at once. A cancelled search
    /// returns [`Error::Cancelled`].
    ///
    /// On an index with positions every search streams: the blocking
    /// [`LineIndex::search`] drains it before returning;
    /// [`LineIndex::search_streaming`] returns after the first batch.
    pub fn pull(&mut self, min_hits: usize, timeout: Option<std::time::Duration>) -> Result<bool> {
        if let Some(f) = &self.failed {
            return Err(f.error());
        }
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        let mut took = false;
        while let Some(stream) = &mut self.stream {
            let got = if self.hits.len() >= min_hits {
                // enough: take only what has already arrived
                match stream.try_recv() {
                    Ok(Ok(batch)) => Ok(Some(batch)),
                    Ok(Err(e)) => Err(Some(e)),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if !took && min_hits == 0 {
                            stream.found_nothing();
                        }
                        return Ok(false);
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Ok(None),
                }
            } else {
                stream.recv(min_hits, deadline)
            };
            match got {
                Ok(Some(batch)) => {
                    took = true;
                    self.append(batch);
                    self.cut_to_max_hits();
                }
                Ok(None) => {
                    let stopped = stream.stop.is_cancelled();
                    self.stream = None;
                    // a cancelled producer may end without sending its error
                    // (cancelled by the search's token or the index's close_wait)
                    if stopped || CancelToken::check(self.session.cancel.as_ref()).is_err() {
                        self.failed = Some(Failure::Cancelled);
                        return Err(Error::Cancelled);
                    }
                }
                Err(Some(e)) => {
                    self.stream = None;
                    self.failed = Some(Failure::of(&e));
                    return Err(e);
                }
                Err(None) => return Ok(false),
            }
        }
        Ok(true)
    }

    /// True once every hit is in (see [`pull`](Self::pull)).
    pub fn is_complete(&self) -> bool {
        self.stream.is_none() && self.failed.is_none()
    }

    fn append(&mut self, batch: crate::search::searcher::streamed_hits::Batch) {
        if let Some(all) = self.windows.as_mut() {
            match &batch.windows {
                Some(w) => all.append(w),
                None => all.push_none(batch.hits.len()),
            }
        }
        self.hits.extend_from_slice(&batch.hits);
        if let Some(p) = self.session.positions.as_mut() {
            p.hit_docs.extend_from_slice(&batch.docs);
        }
        if let (Some(all), Some(s)) = (self.scores.as_mut(), batch.scores) {
            all.extend(s);
        }
    }

    /// `SearchRequest::max_hits`: keeps at most `max` hits from here on
    /// (the hits already in included).
    pub(crate) fn set_max_hits(&mut self, max: Option<u64>) {
        self.max_hits = max;
        self.cut_to_max_hits();
    }

    /// Final hits (no text decides them) past `max_hits`: the one more
    /// and every hit after it go, the stream ends, the result is truncated.
    /// Hits the texts decide are cut by [`count_batch`](Self::count_batch).
    fn cut_to_max_hits(&mut self) {
        let Some(max) = self.max_hits else { return };
        if self.session.count_needs_text || self.counted.is_some() {
            return;
        }
        let max = usize::try_from(max).unwrap_or(usize::MAX);
        if self.hits.len() > max {
            self.cut_hits(max);
        }
    }

    /// Drops the hits from `end` on, ends the stream, sets `truncated`.
    fn cut_hits(&mut self, end: usize) {
        self.hits.truncate(end);
        if let Some(w) = self.windows.as_mut() {
            w.truncate(end);
        }
        if let Some(sc) = self.scores.as_mut() {
            sc.truncate(end);
        }
        if let Some(p) = self.session.positions.as_mut() {
            p.hit_docs.truncate(end);
        }
        self.stream = None;
        self.truncated = true;
    }

    pub(crate) fn with_notices(mut self, notices: Vec<String>) -> SearchResult {
        self.notices = notices;
        self
    }

    /// A declined search: no hit, [`declined`](Self::declined) set.
    fn declined_with(session: SnippetSession, notices: Vec<String>) -> SearchResult {
        let mut r = SearchResult::new(Vec::new(), session).with_notices(notices);
        r.declined = true;
        r.truncated = true;
        r
    }

    /// True when the index could not answer this search exactly and gave no
    /// hit (issue G-K1, FtsLib `FindSubstringCandidates` returning null):
    /// with `decline_over_cap` a word's expansion exceeded its cap; or a
    /// substring word had no indexable fragment, or the index has no usable
    /// FM sidecar. The host answers by reading the lines itself.
    pub fn declined(&self) -> bool {
        self.declined
    }

    fn with_truncated(mut self, truncated: bool) -> SearchResult {
        self.truncated = truncated;
        self
    }

    /// True when a walk of this search (any word, alternative or negative
    /// word, FM-sidecar expansions included) hit its expansion cap (2000 per
    /// segment): matching terms beyond the cap were not searched. Costs
    /// nothing when no cap is hit.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Notices about how the search was served, not errors:
    /// [`NOTICE_RELEVANCE_NEEDS_POSITIONS`](crate::search::order::NOTICE_RELEVANCE_NEEDS_POSITIONS)
    /// (relevance order asked for a phrase / proximity / multi-word fuzzy
    /// query on an index without positions: the hits are in catalog order),
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`](crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE)
    /// (the FM sidecar file is corrupt or stale: walks served, same hits).
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// The word-level descriptors of hits `[offset, offset + count)` (of the
    /// hits taken in so far), in hit order (see `SearchRequest::word_windows`).
    /// Empty when the search did not keep them (not asked, or an index
    /// without positions). When a rule of the search needs the positions to
    /// decide its hits, every window was decided during the search; else
    /// (`SearchPaths::windows_on_demand`) only the asked hits' positions are
    /// read here, each call anew (nothing kept): the same windows.
    pub fn word_windows(&mut self, offset: usize, count: usize) -> Result<Vec<WordWindow>> {
        if let Some(w) = &self.windows {
            let end = offset.saturating_add(count).min(w.len());
            return Ok(w.windows().get(offset..end).unwrap_or_default().to_vec());
        }
        Ok(self.read_windows(offset, count)?.windows().to_vec())
    }

    /// [`word_windows`](Self::word_windows), each with the term ids of its
    /// window's own matched words (`Snippet::window_terms`; no context word
    /// whatever the session's context; empty for [`WordWindow::NONE`]):
    /// both from one read of the hit's positions, during the search or here.
    pub fn window_words(&mut self, offset: usize, count: usize) -> Result<Vec<(WordWindow, Vec<u32>)>> {
        let read = match &self.windows {
            Some(w) => w.pick(offset..offset.saturating_add(count).min(w.len())),
            None => self.read_windows(offset, count)?,
        };
        let session = &mut self.session;
        Ok(read.windows().iter().enumerate().map(|(i, &w)| (w, session.window_term_ids(w, read.words_of(i)))).collect())
    }

    /// The windows and words of hits `[offset, offset + count)` read from
    /// their positions now (`pending_windows`; else none).
    fn read_windows(&mut self, offset: usize, count: usize) -> Result<HitWindows> {
        let Some(filter) = self.pending_windows.as_mut() else { return Ok(HitWindows::default()) };
        let end = offset.saturating_add(count).min(self.hits.len());
        let docs = match self.session.positions.as_ref().and_then(|p| p.hit_docs.get(offset..end)) {
            Some(d) if !d.is_empty() => d,
            _ => return Ok(HitWindows::default()),
        };
        let crossing: Vec<bool> = self.hits[offset..end].iter().map(|h| h.next_line_id.is_some()).collect();
        // every hit passed already: the decision only finds its window
        Ok(filter.passes(docs, &crossing)?.1)
    }

    /// See [`SnippetSession::try_finish_windows`].
    pub fn finish_windows(&mut self, items: &[(WordWindow, &str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        self.session.try_finish_windows(items)
    }

    /// How the search was served (the C ABI's `se_search_info`).
    pub fn info(&self) -> SearchInfo {
        SearchInfo { notices: self.notices.clone(), truncated: self.truncated(), declined: self.declined, order_stamp: self.order_stamp.clone() }
    }

    /// The relevance score of each hit (aligned with `hits`), when the
    /// search was ordered by relevance.
    pub fn scores(&self) -> Option<&[Score]> {
        self.scores.as_deref()
    }

    /// A complete result cut down to the hits at `keep`, in that order (the combined search's
    /// full-text side keeps only the lines it can read; the rest are freed).
    pub(crate) fn keep_only(&mut self, keep: &[usize]) {
        debug_assert!(self.stream.is_none());
        let pick = |v: &[PlacedHit]| keep.iter().map(|&i| v[i]).collect::<Vec<_>>();
        let n = self.hits.len();
        self.hits = pick(&self.hits);
        if let Some(sc) = self.scores.as_mut() {
            *sc = keep.iter().map(|&i| sc[i]).collect();
        }
        if let Some(w) = self.windows.as_mut() {
            *w = w.pick(keep.iter().copied());
        }
        if let Some(p) = self.session.positions.as_mut() {
            if p.hit_docs.len() == n {
                p.hit_docs = keep.iter().map(|&i| p.hit_docs[i]).collect();
            } else {
                p.hit_docs.clear();
            }
        }
    }

    /// With [`SearchRequest::fuzzy_phrase_from_texts`] on an index without
    /// positions: the adjacency boost the scores leave out, as each typed
    /// word's spelling terms (in order; within one word of each other, worth
    /// [`crate::search::order::FUZZY_BOOST_PHRASE`] when the line holds them).
    pub fn text_phrase(&self) -> Option<&[Vec<String>]> {
        self.text_phrase.as_deref()
    }

    /// True when the exact count needs the hits' texts: feed them in
    /// hit order with [`count_batch`](Self::count_batch). False: every
    /// hit passes and [`counts`](Self::counts) is exact at once.
    pub fn count_needs_text(&self) -> bool {
        self.session.count_needs_text && !self.hits.is_empty()
    }

    /// Validates the texts of the next `texts.len()` hits (hit order,
    /// continuing from the previous batch) across all cores and adds the
    /// passing ones to the counts. Returns how many passed. The test is
    /// exactly [`SnippetSession::locate`]'s. When no text is needed the
    /// texts are not read (every hit passes).
    pub fn count_batch(&mut self, texts: &[&str]) -> Result<usize> {
        let items: Vec<HitText<'_>> = texts.iter().map(|&t| (t, None)).collect();
        self.count_batch_pairs(&items)
    }

    /// [`count_batch`](Self::count_batch), also returning which texts
    /// passed and were counted (false past a line regex's cap): the host
    /// then locates only those (the same test as `locate`'s).
    pub fn count_batch_passing(&mut self, texts: &[&str]) -> Result<(usize, Vec<bool>)> {
        let items: Vec<HitText<'_>> = texts.iter().map(|&t| (t, None)).collect();
        let mut passing = Vec::with_capacity(texts.len());
        let passed = self.count_batch_into(&items, Some(&mut passing))?;
        Ok((passed, passing))
    }

    /// [`count_batch`](Self::count_batch) for hits given with their next
    /// line's text when they have `next_line_id` (cross-line matching).
    pub fn count_batch_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<usize> {
        self.count_batch_into(texts, None)
    }

    fn count_batch_into(&mut self, texts: &[(&str, Option<&str>)], mut passing: Option<&mut Vec<bool>>) -> Result<usize> {
        let start = self.tally.validated;
        let end = start + texts.len();
        if end > self.hits.len() {
            return Err(Error::Unsupported(format!(
                "count_batch: {} texts past the last hit ({} of {} counted)",
                texts.len(),
                start,
                self.hits.len()
            )));
        }
        let pass = if self.session.count_needs_text {
            self.session.passes_pairs(texts)?
        } else {
            CancelToken::check(self.session.cancel.as_ref())?;
            vec![true; texts.len()]
        };
        // `max_hits`: one more passing hit ends the search truncated (as
        // Otzaria's run_line_search: `truncated` only when a further line matches)
        let cap = self.max_hits.unwrap_or(u64::MAX);
        let mut passed = 0;
        let mut end = end;
        let mut over = false;
        for (i, (hit, ok)) in self.hits[start..end].iter().zip(pass).enumerate() {
            if ok {
                if self.tally.total + passed as u64 >= cap {
                    // the first line past the cap: it and every hit after it go
                    end = start + i;
                    over = true;
                    break;
                }
                *self.tally.books.entry(hit.book_id).or_default() += 1;
                passed += 1;
            }
            if let Some(p) = passing.as_deref_mut() {
                p.push(ok);
            }
        }
        if let Some(p) = passing {
            p.resize(texts.len(), false);
        }
        self.tally.total += passed as u64;
        self.tally.validated = end;
        if over {
            self.cut_hits(end);
        }
        Ok(passed)
    }

    /// The counts so far. Exact at once when no text is needed (every hit
    /// passes: counted from the hits' book ids, no text read); otherwise
    /// exact once [`count_batch`](Self::count_batch) has seen every hit.
    pub fn counts(&self) -> HitCounts {
        if let Some(counted) = &self.counted {
            return counted.clone();
        }
        if !self.count_needs_text() {
            let mut books = std::collections::BTreeMap::<u64, u64>::new();
            for h in &self.hits {
                *books.entry(h.book_id).or_default() += 1;
            }
            // streaming: the hits so far, exact once the stream is complete
            return HitCounts {
                total: self.hits.len() as u64,
                books: books.into_iter().collect(),
                validated: self.hits.len() as u64,
                exact: self.is_complete(),
            };
        }
        HitCounts {
            total: self.tally.total,
            books: self.tally.books.iter().map(|(&b, &n)| (b, n)).collect(),
            validated: self.tally.validated as u64,
            exact: self.is_complete() && self.tally.validated == self.hits.len(),
        }
    }
}

// ── Hit scope: the book filter and the position ranges ───────────────

/// The positions inside one range of `a` and one of `b` (inclusive ranges, any order).
fn intersect_position_ranges(a: &[(u64, u64)], b: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for &(a0, a1) in a {
        for &(b0, b1) in b {
            let (lo, hi) = (a0.max(b0), a1.min(b1));
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    out
}

/// Which lines a search may return: the book filter (`books`) and the
/// catalog-position ranges (`position_ranges`) together. One check per
/// doc, shared by the collector, the cross-line pass and the line regex.
#[derive(Debug, Clone, Default)]
pub(crate) struct HitScope {
    books: Option<std::collections::HashSet<u64>>,
    /// Positions the caller already holds (`SearchRequest::skip_positions`).
    skip: Option<PositionSet>,
    /// Sorted by start, overlapping ranges merged.
    ranges: Option<Vec<(u64, u64)>>,
}

/// A set of catalog positions as a bitmap (FtsLib's `FtsPositionSet`):
/// bit `p & 7` of byte `p >> 3` is position `p`. Base64 on the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionSet(pub Arc<Vec<u8>>);

impl PositionSet {
    /// Whether `position` is in the set.
    pub fn contains(&self, position: u64) -> bool {
        let at = (position >> 3) as usize;
        self.0.get(at).is_some_and(|b| b & (1 << (position & 7)) != 0)
    }
}

impl Serialize for PositionSet {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&crate::base64::encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PositionSet {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::base64::decode(&text).map(|b| PositionSet(Arc::new(b))).map_err(serde::de::Error::custom)
    }
}

/// Each book's (first, last) doc in one segment.
pub(crate) type BookDocs = std::collections::HashMap<u64, (DocId, DocId)>;

/// An index and its attached peers, each with the searcher a search read
/// ([`LineIndex::set_snapshot`]).
#[derive(Clone)]
pub(crate) struct SetSnapshot {
    pub(crate) peers: Vec<Arc<LineIndex>>,
    /// This index's, then each peer's.
    pub(crate) searchers: Vec<tantivy::Searcher>,
}

impl SetSnapshot {
    /// Pins this view on the calling thread ([`crate::index::lines::SharedReader::pin`]) for
    /// `index` (the index the snapshot was taken of) and its peers.
    pub(crate) fn pin(&self, index: &LineIndex) -> Vec<crate::index::lines::Pin> {
        std::iter::once(index)
            .chain(self.peers.iter().map(|p| p.as_ref()))
            .zip(&self.searchers)
            .map(|(i, s)| i.reader.pin(s.clone()))
            .collect()
    }

    /// Whether `index`'s attached peers are still this snapshot's.
    pub(crate) fn same_peers(&self, index: &LineIndex) -> bool {
        let now = index.peers();
        now.len() == self.peers.len() && now.iter().zip(&self.peers).all(|(a, b)| Arc::ptr_eq(a, b))
    }

    /// What the view is: each index's segments and their deletes (a reload, an update or a merge
    /// changes it).
    pub(crate) fn stamp(&self) -> Vec<String> {
        let mut out = Vec::new();
        for searcher in &self.searchers {
            for s in searcher.segment_readers() {
                out.push(format!("{}:{}", s.segment_id().uuid_string(), s.num_deleted_docs()));
            }
            out.push("|".into());
        }
        out
    }
}


impl HitScope {
    /// The scope of `request`; None when it restricts nothing.
    pub(crate) fn of(request: &SearchRequest) -> Option<Arc<HitScope>> {
        let mut scope = Self::new(request.books.as_deref(), request.position_ranges.as_deref());
        if let Some(skip) = &request.skip_positions {
            let mut s = scope.map(|s| Arc::try_unwrap(s).unwrap_or_else(|a| (*a).clone())).unwrap_or_default();
            s.skip = Some(skip.clone());
            scope = Some(Arc::new(s));
        }
        scope
    }

    pub(crate) fn new(books: Option<&[u64]>, ranges: Option<&[(u64, u64)]>) -> Option<Arc<HitScope>> {
        if books.is_none() && ranges.is_none() {
            return None;
        }
        let ranges = ranges.map(|r| {
            let mut v: Vec<(u64, u64)> = r.iter().copied().filter(|(a, b)| a <= b).collect();
            v.sort_unstable();
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(v.len());
            for (a, b) in v {
                match merged.last_mut() {
                    Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                    _ => merged.push((a, b)),
                }
            }
            merged
        });
        Some(Arc::new(HitScope { books: books.map(|b| b.iter().copied().collect()), skip: None, ranges }))
    }

    /// The check reads the hit's book id (a book filter).
    fn reads_book(&self) -> bool {
        self.books.is_some()
    }

    /// The check reads the hit's position (position ranges).
    fn reads_position(&self) -> bool {
        self.ranges.is_some() || self.skip.is_some()
    }

    /// The position ranges, sorted by start, apart (none: no such limit).
    pub(crate) fn position_ranges(&self) -> &[(u64, u64)] {
        self.ranges.as_deref().unwrap_or_default()
    }

    /// True when a line of `book_id` at `position` is in scope.
    pub(crate) fn admits(&self, book_id: u64, position: u64) -> bool {
        if self.books.as_ref().is_some_and(|b| !b.contains(&book_id)) {
            return false;
        }
        if self.skip.as_ref().is_some_and(|s| s.contains(position)) {
            return false;
        }
        match &self.ranges {
            None => true,
            Some(r) => {
                let i = r.partition_point(|&(first, _)| first <= position);
                i > 0 && r[i - 1].1 >= position
            }
        }
    }
}

/// The parts of `a` inside `b` (both sorted by start after this sorts them).
fn intersect_ranges(mut a: Vec<(DocId, DocId)>, mut b: Vec<(DocId, DocId)>) -> Vec<(DocId, DocId)> {
    a.sort_unstable();
    b.sort_unstable();
    let mut out = Vec::new();
    for &(x0, x1) in &a {
        let from = b.partition_point(|&(_, y1)| y1 < x0);
        for &(y0, y1) in &b[from..] {
            if y0 > x1 {
                break;
            }
            out.push((x0.max(y0), x1.min(y1)));
        }
    }
    out
}

/// Inclusive doc ranges sorted, those that overlap or touch joined.
pub(crate) fn merge_ranges(mut ranges: Vec<(DocId, DocId)>) -> Vec<(DocId, DocId)> {
    ranges.sort_unstable();
    let mut merged: Vec<(DocId, DocId)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match merged.last_mut() {
            Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// Which of the engine's equivalent internal paths a search on one index
/// takes ([`LineIndex::set_search_paths`]): every choice returns the same
/// hits and words; they differ in speed and memory only. For A/B speed runs
/// and for checks that two paths agree. [`Default`] is the production choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchPaths {
    /// Leading-`*`, inner and open-letter words expand through the FM-index
    /// sidecar when the index has a usable one (default); false: FST walks
    /// over the term dictionary.
    pub fm_sidecar: bool,
    /// An index with positions decides its hits (distance, order, cross-line
    /// pairs) on the postings' positions (default); false: the hits stay
    /// undecided and the texts the host fetches decide them.
    pub decide_by_positions: bool,
    /// A catalog or generation order streams its hits from the scorers
    /// (default); false: every hit is collected first (one cross-line pass
    /// over every line), the tests' reference.
    pub stream: bool,
    /// A relevance search on a catalog-ordered index with positions scores
    /// only the hits its first places need (the bounded scan, default);
    /// false: every hit is scored (the tests' reference).
    pub bounded_scan: bool,
    /// Word-level descriptors (`SearchRequest::word_windows`) of a search
    /// whose hits need no positions to be decided (no distance, order,
    /// phrase or text-level negative left) are read from the positions only
    /// for the hits the host asks ([`SearchResult::word_windows`], default);
    /// false: every hit's positions are read during the search.
    pub windows_on_demand: bool,
}

impl Default for SearchPaths {
    fn default() -> Self {
        SearchPaths {
            fm_sidecar: true,
            decide_by_positions: true,
            stream: true,
            bounded_scan: true,
            windows_on_demand: true,
        }
    }
}

/// True when a request matches nikud / te'amim as typed somewhere (it
/// needs an index that keeps marks and its `marked` line flag).
pub(crate) fn is_vocalized(request: &SearchRequest) -> bool {
        fn wants(g: &GroupSpec) -> bool {
            match g {
                GroupSpec::Word { options, .. } => options.match_nikud || options.match_teamim,
                // a wildcard / fuzzy word with typed marks left is vocalized
                GroupSpec::Wildcard { pattern: w, .. } | GroupSpec::Fuzzy { word: w, .. } => {
                    w.chars().any(crate::tokenizer::character_classifier::is_term_mark)
                }
                GroupSpec::Any { alternatives } => alternatives.iter().any(wants),
                GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
                    wants(group)
                }
                _ => false,
            }
        }
        let ex = request.exclude.as_ref();
        let any = request.vocalized
            || ex.is_some_and(|e| e.vocalized || e.groups.iter().any(wants) || e.phrase_alternatives.iter().flatten().any(wants))
            || request.groups.iter().any(wants)
            || request.phrase_alternatives.iter().flatten().any(wants);
        any
}

// ── Collector: every matching doc with its placement, from fast fields ───

#[derive(Clone)]
pub(crate) struct PlacedCollector {
    /// The index's field handles (placement and scope columns).
    pub(crate) fields: crate::index::lines::LineFields,
    /// Book filter and position ranges (see [`HitScope`]).
    pub(crate) scope: Option<Arc<HitScope>>,
    /// Sections the negative query's section scope dropped.
    pub(crate) drop_sections: Option<Arc<same_section::SectionSet>>,
    /// Keep each hit's doc id (relevance order scores them after the search).
    pub(crate) keep_docs: bool,
    /// Only positions after this one (see `SearchRequest::after_position`).
    pub(crate) after: Option<u64>,
    /// Counts the hits taken (`LineIndex::hits_read`).
    pub(crate) read: Arc<std::sync::atomic::AtomicU64>,
}

pub(crate) struct PlacedSegmentCollector {
    columns: [Column<u64>; 3],
    scope: Option<Arc<HitScope>>,
    drop_sections: Option<(Arc<same_section::SectionSet>, SectionColumns)>,
    /// The kept hits as doc numbers: `collect` reads only what its filters
    /// need; the hits' columns are read in bulk when they are taken.
    kept: Vec<DocId>,
    /// Relevance order only: keep each hit's doc id.
    keep_docs: bool,
    after: Option<u64>,
    read: Arc<std::sync::atomic::AtomicU64>,
}

impl Collector for PlacedCollector {
    type Fruit = Vec<PlacedHit>;
    type Child = PlacedSegmentCollector;

    fn for_segment(
        &self,
        _segment_local_id: SegmentOrdinal,
        segment: &SegmentReader,
    ) -> tantivy::Result<PlacedSegmentCollector> {
        Ok(PlacedSegmentCollector {
            columns: [
                crate::index::lines::fast_u64(segment, self.fields.position)?,
                crate::index::lines::fast_u64(segment, self.fields.line_id)?,
                crate::index::lines::fast_u64(segment, self.fields.book_id)?,
            ],
            scope: self.scope.clone(),
            drop_sections: match &self.drop_sections {
                Some(d) => Some((d.clone(), SectionColumns::open(segment, self.fields.section_id).map_err(|e| match e {
                    Error::Tantivy(t) => t,
                    other => tantivy::TantivyError::InternalError(other.to_string()),
                })?)),
                None => None,
            },
            kept: Vec::new(),
            keep_docs: self.keep_docs,
            after: self.after,
            read: self.read.clone(),
        })
    }

    fn requires_scoring(&self) -> bool {
        false
    }

    fn merge_fruits(&self, fruits: Vec<Vec<PlacedHit>>) -> tantivy::Result<Vec<PlacedHit>> {
        Ok(fruits.into_iter().flatten().collect())
    }
}

impl SegmentCollector for PlacedSegmentCollector {
    type Fruit = Vec<PlacedHit>;

    fn collect(&mut self, doc: DocId, _score: Score) {
        // only the columns a filter reads; the rest in bulk on take
        let get = |c: &Column<u64>| c.first(doc).unwrap_or(0);
        let scope = self.scope.as_deref();
        let position = if self.after.is_some() || scope.is_some_and(HitScope::reads_position) {
            get(&self.columns[0])
        } else {
            0
        };
        if self.after.is_some_and(|a| position <= a) {
            return;
        }
        if let Some(scope) = scope {
            let book_id = if scope.reads_book() { get(&self.columns[2]) } else { 0 };
            if !scope.admits(book_id, position) {
                return;
            }
        }
        if let Some((drop, sections)) = &self.drop_sections {
            if drop.contains(&sections.key(doc)) {
                return;
            }
        }
        self.kept.push(doc);
    }

    fn harvest(mut self) -> Vec<PlacedHit> {
        self.take().0
    }
}

impl PlacedSegmentCollector {
    /// [`collect`](SegmentCollector::collect) without a score.
    pub(crate) fn collect_doc(&mut self, doc: DocId) {
        self.collect(doc, 0.0);
    }

    /// Adds the kept docs to `tally` by book (one bulk read of the book
    /// column) and drops them.
    fn tally_books(&mut self, tally: &mut std::collections::HashMap<u64, u64>) {
        if self.kept.is_empty() {
            return;
        }
        let mut v = vec![None; self.kept.len()];
        self.columns[2].first_vals(&self.kept, &mut v);
        for b in v {
            *tally.entry(b.unwrap_or(0)).or_default() += 1;
        }
        self.kept.clear();
    }

    /// Whether a chunk of `chunk` hits ends before `doc`: never between two lines on one
    /// position (two books' until a repack), which the cross-line pass decides together.
    pub(crate) fn full(&self, chunk: usize, doc: DocId) -> bool {
        self.kept.len() >= chunk
            && self.kept.last().is_none_or(|&last| self.columns[0].first(last) != self.columns[0].first(doc))
    }

    /// The kept hits with their columns, read in bulk (one block read per
    /// column instead of a lookup per hit and column), and their doc ids
    /// (relevance order only, else empty); the collector is left empty.
    fn take(&mut self) -> (Vec<PlacedHit>, Vec<DocId>) {
        let docs = std::mem::take(&mut self.kept);
        self.read.fetch_add(docs.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let read = |c: &Column<u64>| {
            let mut v = vec![None; docs.len()];
            c.first_vals(&docs, &mut v);
            v
        };
        let (positions, lines, books) = (read(&self.columns[0]), read(&self.columns[1]), read(&self.columns[2]));
        let hits = (0..docs.len())
            .map(|i| PlacedHit {
                position: positions[i].unwrap_or(0),
                line_id: lines[i].unwrap_or(0),
                book_id: books[i].unwrap_or(0),
                next_line_id: None,
            })
            .collect();
        (hits, if self.keep_docs { docs } else { Vec::new() })
    }

    /// The hits collected so far and their doc ids (aligned), leaving the
    /// collector empty for the next chunk (`crate::search::searcher::streamed_hits`).
    pub(crate) fn drain(&mut self) -> (Vec<PlacedHit>, Vec<DocId>) {
        self.take()
    }
}

/// One word group's configured query ([`LineIndex::leaf`]), as a query or
/// as a span slot.
enum Leaf {
    Exact(ExactTermsQuery),
    Word(HebrewWalkQuery),
    Wildcard(HebrewWildcardQuery),
    Grammar(crate::HebrewGrammarQuery),
    Fuzzy(HebrewFuzzyQuery),
    Regex(HebrewRegexQuery),
}

impl Leaf {
    fn query(self) -> Box<dyn Query> {
        match self {
            Leaf::Exact(q) => Box::new(q),
            Leaf::Word(q) => Box::new(q),
            Leaf::Wildcard(q) => Box::new(q),
            Leaf::Grammar(q) => Box::new(q),
            Leaf::Fuzzy(q) => Box::new(q),
            Leaf::Regex(q) => Box::new(q),
        }
    }

    fn span_slot(&self, searcher: &tantivy::Searcher) -> Result<Arc<dyn SpanTermSource>> {
        Ok(match self {
            Leaf::Exact(q) => q.span_slot(),
            Leaf::Word(q) => q.span_slot(searcher)?,
            Leaf::Wildcard(q) => q.span_slot(searcher)?,
            Leaf::Grammar(q) => q.span_slot(searcher)?,
            Leaf::Fuzzy(q) => q.span_slot(searcher)?,
            Leaf::Regex(q) => q.span_slot(searcher)?,
        })
    }
}

/// A span slot satisfied by any of several sources (FtsLib `a | b`).
struct AnySource(Vec<Arc<dyn SpanTermSource>>);

impl SpanTermSource for AnySource {
    fn match_term_infos(&self, reader: &SegmentReader) -> tantivy::Result<Vec<tantivy::postings::TermInfo>> {
        let mut all = Vec::new();
        for source in &self.0 {
            all.extend(source.match_term_infos(reader)?);
        }
        // two sources matching the same index term: its postings opened once
        // (issue #55 item 32: a term is known by its postings' place in the segment)
        if self.0.len() > 1 {
            let key = |i: &tantivy::postings::TermInfo| (i.postings_range.start, i.postings_range.end, i.positions_range.start, i.doc_freq);
            all.sort_unstable_by_key(key);
            all.dedup_by_key(|i| key(i));
        }
        Ok(all)
    }
}

/// What every walk of one search shares: the FM sidecar (leading `*`,
/// fuzzy) and the expansion cap (one cap across all segments; 0 =
/// uncapped).
#[derive(Clone, Copy)]
struct Walk<'a> {
    fm: &'a FmSlot<'a>,
    cap: usize,
    /// Checked while an FM expansion verifies its candidates.
    cancel: Option<&'a CancelToken>,
    /// `SearchRequest::decline_over_cap`: an expansion over its cap may stop
    /// reading terms (the search is declined anyway).
    decline: bool,
    /// `SearchRequest::cap_in_scope`: the scope the caps count terms in, and
    /// its doc ranges per segment (for the FM sidecar's candidates).
    scope: Option<&'a (tantivy::query::TermScope, Arc<std::collections::HashMap<tantivy::index::SegmentId, Vec<(DocId, DocId)>>>)>,
}

/// What a search reads (see [`LineIndex::plan`]).
struct Plan {
    /// The index that runs the search when it is not this one.
    lead: Option<Arc<LineIndex>>,
    /// The other indexes of the union.
    peers: Vec<Arc<LineIndex>>,
    request: SearchRequest,
}

/// The search's FM sidecar, looked up on first use (issue #30): a search
/// with no leading-`*` or fuzzy word never touches the sidecar, so it never
/// waits for another search's open of it.
struct FmSlot<'a> {
    /// One part per index the search reads (this index and its attached
    /// peers on a search over both, issue #44): each has its own
    /// segment and sidecar.
    parts: Vec<FmPart<'a>>,
    cancel: Option<&'a CancelToken>,
}

struct FmPart<'a> {
    index: &'a LineIndex,
    /// The index's snapshot (the search's searcher is these, or their union).
    searcher: tantivy::Searcher,
    /// The sidecar, and whether a sidecar file exists but is unusable.
    found: std::sync::OnceLock<(Option<Arc<FmIndex>>, bool)>,
}

impl<'a> FmSlot<'a> {
    fn new(index: &'a LineIndex, peers: &'a [Arc<LineIndex>], cancel: Option<&'a CancelToken>) -> Self {
        let part = |index: &'a LineIndex| FmPart { index, searcher: index.reader.searcher(), found: Default::default() };
        FmSlot { parts: std::iter::once(index).chain(peers.iter().map(|p| p.as_ref())).map(part).collect(), cancel }
    }

    /// The search's searcher: the one index's, or the union of the parts'.
    fn searcher(&self) -> Result<tantivy::Searcher> {
        if let [one] = self.parts.as_slice() {
            return Ok(one.searcher.clone());
        }
        let all: Vec<_> = self.parts.iter().map(|p| p.searcher.clone()).collect();
        Ok(tantivy::Searcher::union(&all)?)
    }

    /// Whether every part has a usable sidecar (looked up once per search).
    fn all_ready(&self) -> Result<bool> {
        for p in &self.parts {
            if p.get(self.cancel)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a lookup (if one ran) met an unusable sidecar file.
    fn unusable(&self) -> bool {
        self.parts.iter().any(|p| p.found.get().is_some_and(|f| f.1))
    }
}

impl FmPart<'_> {
    /// The sidecar (looked up once per search). [`Error::Cancelled`] when
    /// the token was cancelled, e.g. while waiting for another open.
    fn get(&self, cancel: Option<&CancelToken>) -> Result<Option<&FmIndex>> {
        let found = self.found.get_or_init(|| self.index.fm_sidecar_for(&self.searcher, cancel));
        CancelToken::check(cancel)?;
        Ok(found.0.as_deref())
    }
}

impl LineIndex {
    /// The doc ranges (inclusive, sorted, merged) that can hold a hit of
    /// `scope` in the catalog-ordered `segment`. Every in-scope doc is
    /// inside them; the collector still checks each hit.
    pub(crate) fn scope_doc_ranges(&self, searcher: &tantivy::Searcher, segment: &SegmentReader, scope: &HitScope) -> Result<Vec<(DocId, DocId)>> {
        let map = match scope.books {
            Some(_) => Some(self.book_docs(searcher, segment)?),
            None => None,
        };
        self.scope_doc_ranges_in(segment, scope, map.as_deref())
    }

    /// [`Self::scope_doc_ranges`] with the segment's book map (needed when `scope` names books).
    fn scope_doc_ranges_in(&self, segment: &SegmentReader, scope: &HitScope, map: Option<&BookDocs>) -> Result<Vec<(DocId, DocId)>> {
        let max_doc = segment.max_doc();
        let mut out: Vec<(DocId, DocId)> = Vec::new();
        if let (Some(books), Some(map)) = (&scope.books, map) {
            out.extend(books.iter().filter_map(|b| map.get(b).copied()));
        } else {
            out.push((0, max_doc.saturating_sub(1)));
        }
        if let Some(ranges) = &scope.ranges {
            let mut by_position = Vec::with_capacity(ranges.len());
            for &(first, last) in ranges {
                let a = if first == 0 { 0 } else { self.first_doc_after(segment, first - 1)? };
                let b = self.first_doc_after(segment, last)?;
                if a < b {
                    by_position.push((a, b - 1));
                }
            }
            out = intersect_ranges(out, by_position);
        }
        Ok(merge_ranges(out))
    }

    /// The streamed scan of a catalog order (one group: the request's scope) or a generation
    /// order over every segment of `searcher`. Every segment sorts its docs by position (the sort
    /// role, `crate::index::schema`), so each is read as its scorer goes and the segments are
    /// merged by position: nothing is collected ahead. The scorers of all segments are built
    /// here: the walks run in them, and the matched terms are taken before the first hit.
    pub(crate) fn order_scan(
        &self,
        weight: &Arc<dyn tantivy::query::Weight>,
        searcher: &tantivy::Searcher,
        collector: &PlacedCollector,
        request: &SearchRequest,
        cancel: Option<&CancelToken>,
    ) -> Result<streamed_hits::Source> {
        let segments = searcher.segment_readers();
        let mut starts = Vec::with_capacity(segments.len());
        let mut first = Vec::with_capacity(segments.len());
        for segment in segments {
            CancelToken::check(cancel)?;
            starts.push(match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            });
            // on the search pool: a broad walk splits its dictionary walk there
            first.push(Some(pool::search_pool().install(|| weight.scorer(segment, 1.0))?));
        }
        let scope = collector.scope.as_ref();
        let (groups, generations) = if request.order == ResultsOrder::Generation {
            let generations = &request.book_generations;
            (self.generation_groups(searcher, &starts, scope, generations)?, generations.clone())
        } else {
            (OrderGroups::from([self.scope_group(searcher, scope)?]), Vec::new())
        };
        let scan = streamed_hits::Scan { weight: weight.clone(), segments: segments.to_vec(), collector: collector.clone(), starts, first };
        Ok(streamed_hits::Source::groups(scan, groups, generations, None))
    }

    /// The request's whole scope as one group: the catalog order.
    fn scope_group(&self, searcher: &tantivy::Searcher, scope: Option<&Arc<HitScope>>) -> Result<OrderGroup> {
        let ranges = searcher
            .segment_readers()
            .iter()
            .map(|segment| scope.map(|s| self.scope_doc_ranges(searcher, segment, s)).transpose())
            .collect::<Result<SegmentRanges>>()?;
        Ok(OrderGroup { scan: scope.cloned(), books: scope.cloned(), ranges, mixed: false })
    }

    /// A generation order's groups (`generations`: `(book_id, generation_order)`, a later pair
    /// for the same book wins) over `searcher`'s segments, each read from its doc in `starts` on: each
    /// generation's books, lowest first, then the books with none; within a generation the order
    /// is the catalog order. Consecutive generations with few docs share one `mixed` group
    /// ([`FIRST_BAND_DOCS`]).
    fn generation_groups(
        &self,
        searcher: &tantivy::Searcher,
        starts: &[DocId],
        scope: Option<&Arc<HitScope>>,
        generations: &[(u64, u32)],
    ) -> Result<OrderGroups> {
        let rank: std::collections::HashMap<u64, u32> = generations.iter().copied().collect();
        let allowed = scope.and_then(|s| s.books.as_ref());
        let maps = self.book_maps(searcher)?;
        // each generation's books and the docs its scan goes over
        let mut by: std::collections::BTreeMap<u64, (std::collections::HashSet<u64>, u64)> = Default::default();
        for (map, &start) in maps.iter().zip(starts) {
            for (&book, &(first, last)) in map.iter() {
                if last < start || allowed.is_some_and(|a| !a.contains(&book)) {
                    continue;
                }
                let generation = by.entry(rank.get(&book).map_or(u64::MAX, |&g| u64::from(g))).or_default();
                generation.0.insert(book);
                generation.1 += u64::from(last - first.max(start)) + 1;
            }
        }
        let mut bands: Vec<(std::collections::HashSet<u64>, bool)> = Vec::new();
        let (mut target, mut room) = (FIRST_BAND_DOCS, 0u64);
        for (books, docs) in by.into_values() {
            let fits = docs <= room;
            if let Some((band, mixed)) = bands.last_mut().filter(|_| fits) {
                band.extend(books);
                *mixed = true;
                room -= docs;
                continue;
            }
            if !bands.is_empty() {
                target = (target * 4).min(BAND_DOCS_MAX);
            }
            room = target.saturating_sub(docs);
            bands.push((books, false));
        }
        self.book_groups(searcher.segment_readers(), &maps, scope, bands)
    }

    /// Each segment's book map ([`Self::book_docs`]).
    fn book_maps(&self, searcher: &tantivy::Searcher) -> Result<Vec<Arc<BookDocs>>> {
        searcher.segment_readers().iter().map(|s| self.book_docs(searcher, s)).collect()
    }

    /// The base books, then every other book, as [`OrderGroups`] of `searcher` (no base book: one
    /// group, the request's scope).
    pub(crate) fn base_groups(&self, searcher: &tantivy::Searcher, scope: Option<&Arc<HitScope>>, base: &[u64]) -> Result<OrderGroups> {
        if base.is_empty() {
            return Ok(OrderGroups::from([self.scope_group(searcher, scope)?]));
        }
        let base: std::collections::HashSet<u64> = base.iter().copied().collect();
        let maps = self.book_maps(searcher)?;
        let (based, others) = maps.iter().flat_map(|m| m.keys().copied()).partition(|b| base.contains(b));
        self.book_groups(searcher.segment_readers(), &maps, scope, vec![(based, false), (others, false)])
    }

    /// `groups` of books (in order; together every book of the request's scope with a doc to
    /// read) as [`OrderGroups`] within `scope`; `maps`: each segment's book map. The scan of a
    /// group filters by its own books only when the groups' doc ranges overlap (books interleaved
    /// in the catalog order): every book's docs are inside its own range, so ranges that never
    /// overlap hold no other group's line.
    fn book_groups(
        &self,
        segments: &[SegmentReader],
        maps: &[Arc<BookDocs>],
        scope: Option<&Arc<HitScope>>,
        groups: Vec<(std::collections::HashSet<u64>, bool)>,
    ) -> Result<OrderGroups> {
        let mut out = OrderGroups::new();
        for (books, mixed) in groups {
            let books: std::collections::HashSet<u64> = match scope.and_then(|s| s.books.as_ref()) {
                Some(allowed) => books.intersection(allowed).copied().collect(),
                None => books,
            };
            let own = HitScope {
                books: Some(books),
                skip: scope.and_then(|s| s.skip.clone()),
                ranges: scope.and_then(|s| s.ranges.clone()),
            };
            let ranges = segments
                .iter()
                .zip(maps)
                .map(|(segment, map)| self.scope_doc_ranges_in(segment, &own, Some(&**map)).map(Some))
                .collect::<Result<SegmentRanges>>()?;
            if ranges.iter().flatten().any(|r| !r.is_empty()) {
                let own = Some(Arc::new(own));
                out.push_back(OrderGroup { scan: own.clone(), books: own, ranges, mixed });
            }
        }
        let apart = (0..segments.len()).all(|ord| {
            let mut all: Vec<(DocId, DocId)> = out.iter().flat_map(|g| g.ranges[ord].iter().flatten().copied()).collect();
            all.sort_unstable();
            all.windows(2).all(|w| w[0].1 < w[1].0)
        });
        if apart {
            for group in out.iter_mut() {
                group.scan = scope.cloned();
            }
        }
        Ok(out)
    }

    /// Each book's first and last doc in `segment` ([`Self::book_docs`]), for the combined
    /// search's books order.
    pub(crate) fn segment_book_docs(&self, searcher: &tantivy::Searcher, segment: &SegmentReader) -> Result<Arc<BookDocs>> {
        self.book_docs(searcher, segment)
    }

    /// Each book's first and last doc in `searcher`'s `segment`, deleted docs included: read once
    /// per segment and kept ([`crate::index::lines::PerSegment`]). Memory: per book of the segment
    /// 16 bytes, 20 to 40 with the table's free room.
    fn book_docs(&self, searcher: &tantivy::Searcher, segment: &SegmentReader) -> Result<Arc<BookDocs>> {
        self.book_docs.get_or_read(searcher, segment, None, || {
            let column = crate::index::lines::fast_u64(segment, self.fields.book_id)?;
            let mut map: std::collections::HashMap<u64, (DocId, DocId)> = std::collections::HashMap::new();
            // a book's docs are one run in catalog order: the map is touched
            // once per run, and a full column is read in blocks (one doc = one row)
            let mut run: Option<(u64, DocId)> = None;
            let close = |map: &mut std::collections::HashMap<u64, (DocId, DocId)>, book: u64, first: DocId, last: DocId| {
                map.entry(book).and_modify(|r| { r.0 = r.0.min(first); r.1 = r.1.max(last) }).or_insert((first, last));
            };
            let max_doc = segment.max_doc();
            let full = matches!(column.index, tantivy::columnar::ColumnIndex::Full);
            let mut block = vec![0u64; (max_doc as usize).min(65_536)];
            let mut doc: DocId = 0;
            while doc < max_doc {
                let n = (max_doc - doc).min(block.len() as u32) as usize;
                if full {
                    column.values.get_range(doc as u64, &mut block[..n]);
                } else {
                    for (i, v) in block[..n].iter_mut().enumerate() {
                        *v = column.first(doc + i as u32).unwrap_or(0);
                    }
                }
                for (i, &book) in block[..n].iter().enumerate() {
                    let d = doc + i as u32;
                    match run {
                        Some((b, _)) if b == book => {}
                        Some((b, first)) => {
                            close(&mut map, b, first, d - 1);
                            run = Some((book, d));
                        }
                        None => run = Some((book, d)),
                    }
                }
                doc += n as u32;
            }
            if let Some((b, first)) = run {
                close(&mut map, b, first, max_doc - 1);
            }
            Ok(map)
        })
    }

    /// `options` as this index's request: [`SearchOptions::to_request`] with
    /// its `line_ranges` resolved into position ranges (and books) over this
    /// index and its attached peers, as they are now.
    pub(crate) fn request_of(&self, options: &SearchOptions) -> Result<SearchRequest> {
        let mut request = options.to_request(self.options.keep_marks)?;
        if let Some(lines) = &options.line_ranges {
            self.resolve_line_ranges(lines, &mut request)?;
        }
        Ok(request)
    }

    /// `(book, first_line, last_line)` ranges as positions: each book's least live position
    /// (this index first, then each peer: the index that holds it) plus the line numbers. The
    /// result is ANDed with the request's `position_ranges` and its `books`, so the filter is
    /// exact even where two books' positions overlap (until a per-book update's repack).
    fn resolve_line_ranges(&self, lines: &[(u64, u64, u64)], request: &mut SearchRequest) -> Result<()> {
        let snapshot = self.set_snapshot();
        let books: std::collections::HashSet<u64> = lines.iter().map(|l| l.0).collect();
        let all = std::iter::once(self).chain(snapshot.peers.iter().map(|p| p.as_ref()));
        let mut first: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        for (index, searcher) in all.zip(&snapshot.searchers) {
            for (book, position) in index.own_book_first_positions(&books, searcher)? {
                first.entry(book).or_insert(position);
            }
        }
        let ranges: Vec<(u64, u64)> = lines
            .iter()
            .filter(|&&(_, a, b)| a <= b)
            .filter_map(|&(book, a, b)| first.get(&book).map(|&f| (f.saturating_add(a), f.saturating_add(b))))
            .collect();
        request.position_ranges = Some(match request.position_ranges.take() {
            None => ranges,
            Some(old) => intersect_position_ranges(&old, &ranges),
        });
        let mut wanted: Vec<u64> = match request.books.take() {
            None => books.into_iter().collect(),
            Some(old) => old.into_iter().filter(|b| books.contains(b)).collect(),
        };
        wanted.sort_unstable();
        request.books = Some(wanted);
        Ok(())
    }

    /// This index and its attached peers with one searcher each, taken now: the view a search
    /// started now reads ([`SetSnapshot::current`] says whether it still is).
    pub(crate) fn set_snapshot(&self) -> SetSnapshot {
        let peers = self.peers();
        let mut searchers = vec![self.reader.searcher()];
        searchers.extend(peers.iter().map(|p| p.reader.searcher()));
        SetSnapshot { peers, searchers }
    }

    /// Each of `books`' least catalog position among its live lines in THIS index alone (peers
    /// not read), in `searcher` (this index's snapshot); books with no live line are absent. A
    /// segment sorted by position (every line index's sort setting: create and open require it)
    /// holds a book's least position in its first live doc of that book; one that is not is
    /// scanned over the book's doc range. Deleted docs (a per-book update's old copy) and other
    /// books' docs inside the range (positions that overlap until a repack) are skipped.
    pub(crate) fn own_book_first_positions(
        &self,
        books: &std::collections::HashSet<u64>,
        searcher: &tantivy::Searcher,
    ) -> Result<std::collections::HashMap<u64, u64>> {
        let sorted = self.position_sorted();
        let mut out: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        for segment in searcher.segment_readers() {
            let map = self.book_docs(searcher, segment)?;
            let book_col = crate::index::lines::fast_u64(segment, self.fields.book_id)?;
            let position_col = crate::index::lines::fast_u64(segment, self.fields.position)?;
            let alive = segment.alive_bitset();
            for &book in books {
                let Some(&(first, last)) = map.get(&book) else { continue };
                let mut live = (first..=last).filter(|&d| {
                    alive.is_none_or(|a| a.is_alive(d)) && book_col.first(d) == Some(book)
                });
                let least = if sorted {
                    live.next().and_then(|d| position_col.first(d))
                } else {
                    live.filter_map(|d| position_col.first(d)).min()
                };
                if let Some(p) = least {
                    out.entry(book).and_modify(|v| *v = (*v).min(p)).or_insert(p);
                }
            }
        }
        Ok(out)
    }

    /// Tests only: [`Self::books_in_ranges`] on the index's current view.
    #[doc(hidden)]
    pub fn books_in_ranges_now(&self, ranges: &[(u64, u64)]) -> Result<std::collections::HashSet<u64>> {
        self.books_in_ranges(ranges, &self.reader.searcher())
    }

    /// The books of THIS index (in `searcher`) with a live line whose position falls in one of
    /// `ranges` (inclusive). Each segment is sorted by position: a range's docs are found by
    /// binary search on the position column ([`LineIndex::first_doc_after`]) and only their
    /// book ids are read. On an index not sorted by position every doc is read.
    pub(crate) fn books_in_ranges(
        &self,
        ranges: &[(u64, u64)],
        searcher: &tantivy::Searcher,
    ) -> Result<std::collections::HashSet<u64>> {
        let sorted = self.position_sorted();
        let mut out = std::collections::HashSet::new();
        for segment in searcher.segment_readers() {
            let book_col = crate::index::lines::fast_u64(segment, self.fields.book_id)?;
            let position_col = crate::index::lines::fast_u64(segment, self.fields.position)?;
            let alive = segment.alive_bitset();
            let spans: Vec<(DocId, DocId)> = if sorted {
                let mut spans = Vec::with_capacity(ranges.len());
                for &(first, last) in ranges {
                    let a = if first == 0 { 0 } else { self.first_doc_after(segment, first - 1)? };
                    let b = self.first_doc_after(segment, last)?;
                    if a < b {
                        spans.push((a, b));
                    }
                }
                spans
            } else {
                vec![(0, segment.max_doc())]
            };
            let full = matches!(book_col.index, tantivy::columnar::ColumnIndex::Full);
            let mut block = vec![0u64; 65_536];
            for (a, b) in spans {
                let mut doc = a;
                while doc < b {
                    // the book ids in blocks (one doc = one row), as `book_docs` reads them
                    let n = (b - doc).min(block.len() as u32) as usize;
                    if full {
                        book_col.values.get_range(doc as u64, &mut block[..n]);
                    }
                    let mut last = None;
                    for (i, &value) in block[..n].iter().enumerate() {
                        let d = doc + i as u32;
                        if alive.is_some_and(|al| !al.is_alive(d)) {
                            continue;
                        }
                        let book = if full { Some(value) } else { book_col.first(d) };
                        // a run of one book's docs is inserted once
                        if book.is_none() || book == last {
                            continue;
                        }
                        let in_range = sorted
                            || position_col.first(d).is_some_and(|p| ranges.iter().any(|&(x, y)| x <= p && p <= y));
                        if in_range {
                            out.extend(book);
                            last = book;
                        }
                    }
                    doc += n as u32;
                }
            }
        }
        Ok(out)
    }

    /// For each `(line_id, book_id, position)` hit of a search that read `snapshot` (this index
    /// and its peers): its book's least live position in the index of the set that holds the
    /// line (the only one holding the book, else the first holding a live line with that id,
    /// book and position; positions are never compared across indexes), or None when no index
    /// holds it.
    pub(crate) fn hit_book_starts(&self, hits: &[(u64, u64, u64)], snapshot: &SetSnapshot) -> Result<Vec<Option<u64>>> {
        let all: Vec<&LineIndex> = std::iter::once(self).chain(snapshot.peers.iter().map(|p| p.as_ref())).collect();
        let searchers = &snapshot.searchers;
        let books: std::collections::HashSet<u64> = hits.iter().map(|&(_, b, _)| b).collect();
        // Each index's least live position of every book it holds among the hits'.
        let starts: Vec<std::collections::HashMap<u64, u64>> = all
            .iter()
            .zip(searchers)
            .map(|(index, searcher)| index.own_book_first_positions(&books, searcher))
            .collect::<Result<_>>()?;
        let mut out = Vec::with_capacity(hits.len());
        for &(line_id, book, position) in hits {
            let mut holding = (0..all.len()).filter(|&i| starts[i].contains_key(&book));
            let (first, second) = (holding.next(), holding.next());
            let holder = match (first, second) {
                (None, _) => None,
                // One index holds the book: the line is there.
                (Some(i), None) => Some(i),
                // Several do: the one with a live line of that id, book and position.
                _ => {
                    let mut found = None;
                    'index: for (i, index) in all.iter().enumerate() {
                        let segments = searchers[i].segment_readers();
                        for (ord, doc) in crate::index::lines::live_docs_of(&searchers[i], index.fields.line_id, line_id)? {
                            let segment = &segments[ord];
                            let book_col = crate::index::lines::fast_u64(segment, index.fields.book_id)?;
                            let position_col = crate::index::lines::fast_u64(segment, index.fields.position)?;
                            if book_col.first(doc) == Some(book) && position_col.first(doc) == Some(position) {
                                found = Some(i);
                                break 'index;
                            }
                        }
                    }
                    found
                }
            };
            out.push(holder.and_then(|i| starts[i].get(&book).copied()));
        }
        Ok(out)
    }

    /// The span slot for one group, reporting into `sink`. None when the
    /// group cannot search.
    fn group_slot(
        &self,
        group: &GroupSpec,
        sink: &MatchedTermsSink,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<Option<Arc<dyn SpanTermSource>>> {
        Ok(match group {
            GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } => {
                self.group_slot(group, sink, searcher, walk)?
            }
            GroupSpec::Capped { group, cap } => self.group_slot(group, sink, searcher, Walk { cap: *cap, ..walk })?,
            GroupSpec::Any { alternatives } => {
                let mut sources = Vec::new();
                for a in alternatives {
                    if let Some(s) = self.group_slot(a, sink, searcher, walk)? {
                        sources.push(s);
                    }
                }
                match sources.len() {
                    0 => None,
                    1 => sources.pop(),
                    _ => Some(Arc::new(AnySource(sources))),
                }
            }
            _ => match self.leaf(group, sink, searcher, walk)? {
                Some(leaf) => Some(leaf.span_slot(searcher)?),
                None => None,
            },
        })
    }

    /// One word group's query (FM sidecar terms, or its walk / wildcard /
    /// grammar / fuzzy / regex query) with the search's sink, cap, cancel
    /// and term scope: the one place [`group_query`](Self::group_query) and
    /// [`group_slot`](Self::group_slot) build it (issue #55 item 55). None
    /// when the group cannot search; a combining group (`Any`, `Capped`,
    /// `Unmarked`, `Lexical`) is the caller's.
    fn leaf(&self, group: &GroupSpec, sink: &MatchedTermsSink, searcher: &tantivy::Searcher, walk: Walk<'_>) -> Result<Option<Leaf>> {
        let field = self.fields.text;
        if let Some((terms, truncated)) = self.fm_terms(walk, searcher, group)? {
            if truncated {
                sink.mark_truncated();
            }
            let mut q = ExactTermsQuery::new(field, terms);
            q.set_matched_terms_sink(sink.clone());
            return Ok(Some(Leaf::Exact(q)));
        }
        macro_rules! walked {
            ($q:expr) => {{
                let mut q = $q;
                q.set_matched_terms_sink(sink.clone());
                q.set_max_expansions(walk.cap);
                q.set_cancel(walk.cancel);
                if let Some((scope, _)) = walk.scope {
                    q.set_term_scope(scope.clone());
                }
                q
            }};
        }
        Ok(match group {
            GroupSpec::Word { word, .. } | GroupSpec::Grammar { word, .. } | GroupSpec::Fuzzy { word, .. } if word.is_empty() => None,
            GroupSpec::Word { word, options } => {
                Some(Leaf::Word(walked!(HebrewWalkQuery::new(field, word.clone(), self.walk_options(options)))))
            }
            GroupSpec::Wildcard { pattern, ignore_quotes } => {
                let q = if *ignore_quotes {
                    HebrewWildcardQuery::new_ignoring_quotes(field, pattern)
                } else {
                    HebrewWildcardQuery::new(field, pattern)
                };
                let Ok(mut q) = q else { return Ok(None) };
                q.set_marked_terms(self.options.keep_marks);
                Some(Leaf::Wildcard(walked!(q)))
            }
            GroupSpec::Grammar { word, prefixes, suffixes, ignore_quotes } => {
                let mut q = crate::HebrewGrammarQuery::new(field, word.clone(), *prefixes, *suffixes);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_marked_terms(self.options.keep_marks);
                Some(Leaf::Grammar(walked!(q)))
            }
            GroupSpec::Fuzzy { word, distance, ignore_quotes, exact_quotes } => {
                let mut q = HebrewFuzzyQuery::new(field, word.clone(), *distance);
                q.set_ignore_quotes(*ignore_quotes);
                q.set_quote_free_terms(!*exact_quotes);
                q.set_marked_terms(self.options.keep_marks);
                Some(Leaf::Fuzzy(walked!(q)))
            }
            GroupSpec::Regex { pattern, compiled } => {
                let mut q = HebrewRegexQuery::of(field, pattern, compiled.as_ref()).map_err(|e| Error::Unsupported(e.to_string()))?;
                q.set_marked_terms(self.options.keep_marks);
                Some(Leaf::Regex(walked!(q)))
            }
            GroupSpec::Unindexed { .. } | GroupSpec::Substring { .. } => None,
            GroupSpec::Unmarked { .. } | GroupSpec::Lexical { .. } | GroupSpec::Capped { .. } | GroupSpec::Any { .. } => None,
        })
    }

    /// The span query over `groups` with per-pair `gaps` (`ordered` or
    /// pairwise either order), or, with `window`, all groups in any order
    /// inside one window of that many positions (gaps then unused). Every
    /// group must be searchable (a skipped group would shift the gaps);
    /// None when one is not.
    fn span_query(
        &self,
        groups: &[GroupSpec],
        gaps: &[u32],
        ordered: bool,
        window: Option<u32>,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
        sinks: &mut Vec<MatchedTermsSink>,
    ) -> Result<Option<SpanQuery>> {
        if !self.options.positions {
            return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(
                "per-pair word spacing needs an index built with positions".into(),
            )));
        }
        if window.is_none() && gaps.len() + 1 != groups.len() {
            return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                "gaps must have one entry per consecutive pair: {} groups, {} gaps",
                groups.len(),
                gaps.len()
            ))));
        }
        let mut span: Option<SpanQuery> = None;
        let first_sink = sinks.len();
        for (i, group) in groups.iter().enumerate() {
            let sink = MatchedTermsSink::new();
            let Some(slot) = self.group_slot(group, &sink, searcher, walk)? else {
                // no partial matcher over the groups before this one
                sinks.truncate(first_sink);
                return Ok(None);
            };
            sinks.push(sink);
            span = Some(match span {
                None => SpanQuery::new(self.fields.text, slot),
                Some(s) => s.then_within(gaps.get(i - 1).copied().unwrap_or(0), slot),
            });
        }
        let mut span = span.expect("at least one group");
        span.set_ordered(ordered);
        span.set_window(window);
        Ok(Some(span))
    }

    /// The query for one slot, reporting into `sink`; None when the slot
    /// cannot search (skipped).
    fn group_query(
        &self,
        group: &GroupSpec,
        sink: &MatchedTermsSink,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<Option<Box<dyn Query>>> {
        Ok(match group {
            GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } => {
                self.group_query(group, sink, searcher, walk)?
            }
            GroupSpec::Capped { group, cap } => self.group_query(group, sink, searcher, Walk { cap: *cap, ..walk })?,
            GroupSpec::Any { alternatives } => {
                let mut parts: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                for a in alternatives {
                    if let Some(q) = self.group_query(a, sink, searcher, walk)? {
                        parts.push((Occur::Should, q));
                    }
                }
                match parts.len() {
                    0 => None,
                    1 => parts.into_iter().next().map(|(_, q)| q),
                    _ => Some(Box::new(BooleanQuery::new(parts))),
                }
            }
            _ => self.leaf(group, sink, searcher, walk)?.map(Leaf::query),
        })
    }

    /// The terms matched by the [`GroupSpec::Unmarked`] members of the main
    /// query and not by any marked member of it or of its phrase
    /// alternatives (Otzaria paints the union of the marked terms). The
    /// members are walked again on their own, only when a search has one.
    fn unmarked_terms(
        &self,
        request: &SearchRequest,
        searcher: &tantivy::Searcher,
        walk: Walk<'_>,
    ) -> Result<std::collections::HashSet<String>> {
        fn split<'g>(g: &'g GroupSpec, under: bool, u: &mut Vec<&'g GroupSpec>, m: &mut Vec<&'g GroupSpec>) {
            match g {
                GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| split(a, under, u, m)),
                GroupSpec::Unmarked { group } => split(group, true, u, m),
                GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => split(group, under, u, m),
                _ if under => u.push(g),
                _ => m.push(g),
            }
        }
        let (mut u, mut m) = (Vec::new(), Vec::new());
        for g in request.groups.iter().chain(request.phrase_alternatives.iter().flatten()) {
            split(g, false, &mut u, &mut m);
        }
        let terms_of = |members: &[&GroupSpec]| -> Result<std::collections::HashSet<String>> {
            let sink = MatchedTermsSink::new();
            for g in members {
                if let Some(q) = self.group_query(g, &sink, searcher, walk)? {
                    let w = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(searcher))?;
                    // the terms only: no scorer, no postings opened
                    for segment in searcher.segment_readers() {
                        w.collect_matched_terms(segment)?;
                    }
                }
            }
            Ok(sink.take_strings().into_iter().collect())
        };
        let unmarked = terms_of(&u)?;
        if unmarked.is_empty() {
            return Ok(unmarked);
        }
        let marked = terms_of(&m)?;
        Ok(unmarked.into_iter().filter(|t| !marked.contains(t)).collect())
    }

    /// `query` restricted to the lines that carry an attached mark (the
    /// `marked` flag of a `keep_marks` index).
    fn marked_lines_only(&self, query: Box<dyn Query>) -> Result<Box<dyn Query>> {
        let field = self.marked_field()?;
        let marked = tantivy::query::TermQuery::new(
            tantivy::Term::from_field_u64(field, crate::index::lines::MARKED_LINE),
            tantivy::schema::IndexRecordOption::Basic,
        );
        Ok(Box::new(BooleanQuery::new(vec![(Occur::Must, query), (Occur::Must, Box::new(marked))])))
    }

    /// The `marked` line flag, or the error a vocalized search gets on an
    /// index that cannot serve it.
    pub(crate) fn marked_field(&self) -> Result<tantivy::schema::Field> {
        if !self.options.keep_marks {
            return Err(Error::Unsupported(
                "nikud / te'amim matching (match_nikud, match_teamim) needs an index built with keep_marks".into(),
            ));
        }
        self.fields.marked.ok_or_else(|| {
            Error::Unsupported("this keep_marks index predates the vocalized line flag: rebuild it".into())
        })
    }

    /// Errors when `request` asks for vocalized matching the index cannot serve.
    fn check_vocalized(&self, request: &SearchRequest) -> Result<()> {
        if is_vocalized(request) {
            self.marked_field()?;
        }
        Ok(())
    }

    /// A word's walk options, with the index's mark layout.
    fn walk_options(&self, spec: &WalkOptionsSpec) -> WalkOptions {
        WalkOptions { marked_terms: self.options.keep_marks, ..(*spec).into() }
    }

    /// The FM-index sidecar to expand with, if the index has one for its
    /// current single segment, and whether a sidecar file exists but is
    /// unusable (the search then runs walks and carries
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`](crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE)).
    pub(crate) fn fm_sidecar_for(&self, searcher: &tantivy::Searcher, cancel: Option<&CancelToken>) -> (Option<Arc<FmIndex>>, bool) {
        if !self.search_paths().fm_sidecar {
            return (None, false);
        }
        let found = match self.fm.lookup_cancellable(&self.dir, searcher, self.fields.text, cancel) {
            // a cancelled wait for another open says nothing about the file
            _ if cancel.is_some_and(|t| t.is_cancelled()) => return (None, false),
            crate::index::fm_index::file::FmLookup::Ready(fm) => return (Some(fm), false),
            crate::index::fm_index::file::FmLookup::Missing => (None, false),
            crate::index::fm_index::file::FmLookup::Unusable(_) => (None, true),
        };
        // no usable sidecar: the engine mends it in the background (once per
        // problem, never while a writer is open); this search walks
        self.fm_repair.maybe_start(&self.fm, searcher, self.fields.text, &self.dir, &self.threads);
        found
    }

    /// The exact terms for a group the sidecar can expand (a leading-`*`
    /// wildcard of FtsLib's FM shape, an open-letter word, a substring),
    /// verified and capped
    /// like the walk, and whether the cap left terms out. None: the group
    /// runs as a walk.
    fn fm_terms(
        &self,
        walk: Walk<'_>,
        _searcher: &tantivy::Searcher,
        group: &GroupSpec,
    ) -> Result<Option<(Vec<Vec<u8>>, bool)>> {
        // 0 = uncapped (the FM expansion takes a count).
        let cap = if walk.cap == 0 { usize::MAX } else { walk.cap };
        let field = self.fields.text;
        // NE-013: a candidate counts only with a line in the scope (part i = the
        // search's i-th index, one segment each)
        let scope_check = |part: usize, term: &[u8]| -> Result<bool> {
            let Some((_, ranges)) = walk.scope else { return Ok(true) };
            let Some(p) = walk.fm.parts.get(part) else { return Ok(true) };
            let segment = &p.searcher.segment_readers()[0];
            let Some(ranges) = ranges.get(&segment.segment_id()) else { return Ok(true) };
            let inverted = segment.inverted_index(field)?;
            let Some(info) = inverted.terms().get(term)? else { return Ok(false) };
            Ok(tantivy::query::term_in_doc_ranges(&inverted, &info, ranges)?)
        };
        let in_scope: Option<expansion::InScope<'_>> = if walk.scope.is_some() { Some(&scope_check) } else { None };
        // Every index the search reads (this index and its attached peers on
        // a search over both, issue #44) expands through its own sidecar over
        // its own dictionary; one cap ranks them together (doc counts summed).
        // None: a part has no usable sidecar, so the group walks.
        let sidecars = || -> Result<Option<Vec<(&FmIndex, Arc<tantivy::InvertedIndexReader>)>>> {
            let mut out = Vec::new();
            for part in &walk.fm.parts {
                let Some(fm) = part.get(walk.cancel)? else { return Ok(None) };
                let inverted = part.searcher.segment_readers()[0].inverted_index(field)?;
                out.push((fm, inverted));
            }
            Ok(Some(out))
        };
        match group {
            GroupSpec::Wildcard { pattern, ignore_quotes } => {
                let Some((core, suffix_only)) = expansion::fm_wildcard_shape(pattern, *ignore_quotes) else {
                    return Ok(None);
                };
                let parsed = if *ignore_quotes {
                    HebrewWildcardQuery::new_ignoring_quotes(field, pattern)
                } else {
                    HebrewWildcardQuery::new(field, pattern)
                };
                // A rejected pattern is rejected on both paths (the slot is skipped).
                let Ok(q) = parsed else { return Ok(None) };
                let Some(sidecars) = sidecars()? else { return Ok(None) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                let terms = expansion::expand_wildcard(
                    &parts,
                    &q.automaton(),
                    &core,
                    suffix_only,
                    cap,
                    self.options.keep_marks,
                    walk.cancel,
                    in_scope,
                )?;
                Ok(Some(terms))
            }
            GroupSpec::Substring { fragment } => {
                // checked by `substring_declined` before any slot is built
                let Some(sidecars) = sidecars()? else { return Ok(Some((Vec::new(), true))) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                Ok(Some(expansion::expand_substring(
                    &parts,
                    fragment,
                    cap,
                    self.options.keep_marks,
                    walk.decline,
                    walk.cancel,
                )?))
            }
            GroupSpec::Word { word, options } => {
                if word.is_empty() {
                    return Ok(None);
                }
                let q = HebrewWalkQuery::new(field, word.clone(), self.walk_options(options));
                let Some(cores) = q.substring_cores() else { return Ok(None) };
                let Some(sidecars) = sidecars()? else { return Ok(None) };
                let parts: Vec<_> = sidecars.iter().map(|(fm, inv)| (*fm, &**inv)).collect();
                let pinned = crate::search::term_expansion::ignore_nikud::exact_forms(word);
                let accepts = q.acceptor();
                let rank = q.expansion_rank();
                expansion::expand_cores(
                    &parts,
                    &*accepts,
                    &cores,
                    cap,
                    self.options.keep_marks,
                    &pinned,
                    rank.as_deref().map(|r| r as &dyn Fn(&[u8]) -> u32),
                    walk.cancel,
                    in_scope,
                )
            }
            _ => Ok(None),
        }
    }

    /// True when a substring slot of `request` cannot be answered from the
    /// index (FtsLib's null): a word with no indexable fragment, or no
    /// usable FM sidecar.
    fn substring_declined(&self, request: &SearchRequest, fm: &FmSlot<'_>) -> Result<bool> {
        fn walk(g: &GroupSpec, out: &mut Vec<String>) {
            match g {
                GroupSpec::Substring { fragment } => out.push(fragment.clone()),
                GroupSpec::Any { alternatives } => alternatives.iter().for_each(|a| walk(a, out)),
                GroupSpec::Unmarked { group } | GroupSpec::Lexical { group } | GroupSpec::Capped { group, .. } => {
                    walk(group, out)
                }
                _ => {}
            }
        }
        let mut fragments = Vec::new();
        request.groups.iter().for_each(|g| walk(g, &mut fragments));
        if fragments.is_empty() {
            return Ok(false);
        }
        if fragments.iter().any(|f| crate::index::fm_index::file::text_form(f).is_empty()) {
            return Ok(true);
        }
        Ok(!fm.all_ready()?)
    }

    /// Runs a search given as [`SearchOptions`] (the public API): the query
    /// string is parsed by FtsLib's rules and each word becomes one walk with
    /// its options (global, overridden per word).
    pub fn search_options(&self, options: &SearchOptions) -> Result<SearchResult> {
        self.search(&self.request_of(options)?)
    }

    /// Runs `request`. Every matching line comes back in `request.order`
    /// (catalog order by default);
    /// the host fetches texts (in its own batches) and locates snippets
    /// through the returned session, which applies the word-distance and
    /// order filters.
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResult> {
        self.search_cancellable(request, None)
    }

    /// [`search_options`](Self::search_options) with a cancel token: the
    /// search, and the returned session's locate / count calls, stop with
    /// [`Error::Cancelled`] once `cancel` is cancelled.
    pub fn search_options_cancellable(
        &self,
        options: &SearchOptions,
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        self.search_cancellable(&self.request_of(options)?, cancel)
    }

    /// [`search`](Self::search) with a cancel token (see
    /// [`search_options_cancellable`](Self::search_options_cancellable)).
    pub fn search_cancellable(&self, request: &SearchRequest, cancel: Option<CancelToken>) -> Result<SearchResult> {
        let plan = self.plan(request)?;
        if let Some(lead) = &plan.lead {
            return lead.search_in(&plan.request, &plan.peers, cancel);
        }
        self.search_in(&plan.request, &plan.peers, cancel)
    }

    fn search_in(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        // Resume guard (issue #12): positions are only comparable within
        // one order identity. (A commit landing between this stamp and the
        // search's own snapshot is caught by the next page's check.)
        let (stamp, _pins) = self.order_stamp_for(peers)?;
        if request.after_position.is_some() && request.resume_stamp.as_ref().is_some_and(|s| *s != stamp) {
            return Err(Error::StaleResume);
        }
        let token = cancel.clone();
        let mut result = self.search_unstamped(request, peers, cancel)?;
        result.order_stamp = stamp;
        result.set_max_hits(request.max_hits);
        // a streamed search (an index with positions) is complete on return
        result.pull(usize::MAX, None)?;
        // a walk the cancel ended early found fewer terms: never a result
        CancelToken::check(token.as_ref())?;
        Ok(result)
    }

    /// [`search_cancellable`](Self::search_cancellable) that returns as soon
    /// as the first hits are decided (issue #21): on an index with positions
    /// the rest stream in, in the search's order, while the host reads them;
    /// take them in with [`SearchResult::pull`] (the hit list, its counts
    /// and the snippet session work on the hits taken in so far; the counts
    /// are exact once [`SearchResult::is_complete`]). Cancelling `cancel`
    /// stops the stream (the next pull returns [`Error::Cancelled`]). On an
    /// index without positions a catalog or generation order streams its
    /// candidates the same way, as the scan reads them (the host checks each
    /// fetched line's text, as FtsLib's FTS5 stream); with cross-line matching
    /// (no positions) or relevance order the result is complete at once, as
    /// from [`search`](Self::search).
    pub fn search_streaming(&self, request: &SearchRequest, cancel: Option<CancelToken>) -> Result<SearchResult> {
        let plan = self.plan(request)?;
        if let Some(lead) = &plan.lead {
            return lead.stream_in(&plan.request, &plan.peers, cancel);
        }
        self.stream_in(&plan.request, &plan.peers, cancel)
    }

    fn stream_in(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        let (stamp, _pins) = self.order_stamp_for(peers)?;
        if request.after_position.is_some() && request.resume_stamp.as_ref().is_some_and(|s| *s != stamp) {
            return Err(Error::StaleResume);
        }
        let token = cancel.clone();
        let mut result = self.search_unstamped(request, peers, cancel)?;
        result.order_stamp = stamp;
        result.set_max_hits(request.max_hits);
        result.pull(1, None)?;
        // a walk the cancel ended early found fewer terms: never a result
        CancelToken::check(token.as_ref())?;
        Ok(result)
    }

    /// [`search_streaming`](Self::search_streaming) for [`SearchOptions`].
    pub fn search_options_streaming(
        &self,
        options: &SearchOptions,
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        self.search_streaming(&self.request_of(options)?, cancel)
    }

    /// The totals of `request` (every line passing every filter, in all and
    /// per book) without its hits (NE-023): the order, scores and word
    /// windows asked for are ignored (they do not change the totals). When
    /// the query alone decides every hit (no distance / order / phrase /
    /// negative rule left to the texts or positions, no cross-line pass) the
    /// scorer's docs are counted per book as they come, nothing collected;
    /// otherwise the search runs in catalog order to its end and its counts
    /// are returned. On an index without positions a rule the texts decide
    /// leaves the count inexact (see [`SearchCount::total`]).
    ///
    /// A poor feature, kept for Otzaria's API only: counting is the same work
    /// as producing the hits, so a count beside a search repeats the search's
    /// work. A host that runs the search takes the totals from it
    /// ([`SearchResult::counts`]: progressive, exact once complete).
    pub fn count(&self, request: &SearchRequest, cancel: Option<CancelToken>) -> Result<SearchCount> {
        let mut r = request.clone();
        r.order = ResultsOrder::Catalog;
        r.with_scores = false;
        r.word_windows = false;
        r.by_score = None;
        // `max_hits` cuts the hits: they are collected, not only counted
        r.count_only = r.max_hits.is_none();
        let result = self.search_cancellable(&r, cancel)?;
        let info = result.info();
        if info.declined {
            return Ok(SearchCount { declined: true, truncated: info.truncated, notices: info.notices, ..Default::default() });
        }
        let c = result.counts();
        if c.exact {
            return Ok(SearchCount { total: c.total, books: c.books, exact: true, truncated: info.truncated, declined: false, notices: info.notices });
        }
        // the texts decide: every candidate, an upper bound
        let mut books = std::collections::BTreeMap::<u64, u64>::new();
        for h in &result.hits {
            *books.entry(h.book_id).or_default() += 1;
        }
        Ok(SearchCount {
            total: result.hits.len() as u64,
            books: books.into_iter().collect(),
            exact: false,
            truncated: info.truncated,
            declined: false,
            notices: info.notices,
        })
    }

    /// [`count`](Self::count) for [`SearchOptions`].
    pub fn count_options(&self, options: &SearchOptions, cancel: Option<CancelToken>) -> Result<SearchCount> {
        self.count(&self.request_of(options)?, cancel)
    }

    /// The index's current order identity (see [`SearchInfo::order_stamp`]):
    /// a hash of the searchable segments' ids and delete opstamps, read from
    /// the index meta (no reader is opened).
    pub fn order_stamp(&self) -> Result<String> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for segment in self.index.searchable_segment_metas()? {
            eat(segment.id().uuid_string().as_bytes());
            eat(&segment.delete_opstamp().map_or(u64::MAX, |o| o).to_le_bytes());
        }
        Ok(format!("{h:016x}"))
    }

    /// The indexes a request reads and the request to run on them
    /// (issue #44): the set is this index plus its attached peers, one union.
    /// `Own` reads this index alone, `Peers` the peers (this index too when
    /// its rules make it one): without that, the first peer leads and the
    /// rest are its peers.
    fn plan(&self, request: &SearchRequest) -> Result<Plan> {
        use crate::index::lines::Sources;
        let attached = self.peers();
        let (lead, peers) = match request.sources {
            Sources::Own => (None, Vec::new()),
            Sources::All => (None, attached),
            Sources::Peers if self.rules().peer => (None, attached),
            Sources::Peers => {
                let mut it = attached.into_iter();
                let first = it.next().ok_or_else(|| Error::Unsupported("no peer index is attached".into()))?;
                (Some(first), it.collect())
            }
        };
        let mut request = request.clone();
        request.sources = Sources::Own;
        Ok(Plan { lead, peers, request })
    }

    /// The searcher of a search over this index and `peers`: one index's,
    /// or the union of their segments.
    pub(crate) fn request_searcher(&self, peers: &[Arc<LineIndex>]) -> Result<tantivy::Searcher> {
        let own = self.reader.searcher();
        if peers.is_empty() {
            return Ok(own);
        }
        let all: Vec<_> = std::iter::once(own).chain(peers.iter().map(|p| p.reader.searcher())).collect();
        Ok(tantivy::Searcher::union(&all)?)
    }

    /// [`Self::order_stamp`] of this index and `peers`.
    /// The order identity of the snapshots a search reads (this index's,
    /// then each peer's), pinned on the calling thread until the returned
    /// pins drop, so the search reads exactly the snapshots the stamp names
    /// (not the last commit on disk, which another handle may have moved).
    fn order_stamp_for(&self, peers: &[Arc<LineIndex>]) -> Result<(String, Vec<crate::index::lines::Pin>)> {
        let mut pins = Vec::with_capacity(peers.len() + 1);
        let mut stamp = String::new();
        for (k, ix) in std::iter::once(self).chain(peers.iter().map(|p| p.as_ref())).enumerate() {
            let searcher = ix.reader.searcher();
            let own = ix.snapshot_stamp(&searcher);
            stamp = if k == 0 { own } else { format!("{stamp}+{own}") };
            pins.push(ix.reader.pin(searcher));
        }
        Ok((stamp, pins))
    }

    /// [`Self::order_stamp`] of `searcher`, a snapshot of this index: the
    /// same hash of the same commit.
    fn snapshot_stamp(&self, searcher: &tantivy::Searcher) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for segment in searcher.segment_readers() {
            eat(segment.segment_id().uuid_string().as_bytes());
            eat(&segment.delete_opstamp().map_or(u64::MAX, |o| o).to_le_bytes());
        }
        format!("{h:016x}")
    }

    fn search_unstamped(&self, request: &SearchRequest, peers: &[Arc<LineIndex>], cancel: Option<CancelToken>) -> Result<SearchResult> {
        CancelToken::check(cancel.as_ref())?;
        if let Some(pattern) = &request.line_regex {
            // Otzaria's line kind: candidates the host's texts decide (`_regex::line::library`)
            return self.line_regex_search(pattern, request, peers, cancel);
        }
        self.check_vocalized(request)?;
        // Otzaria's word options know whether the word stands alone (its
        // single-word vs phrase budgets): mark the words of a multi-word query.
        // The negative query is built the same way (Otzaria builds it with
        // the positive's builder): its words are phrase words when it has several.
        let phrase;
        let negative_phrase = request.exclude.as_ref().is_some_and(|e| e.groups.len() > 1);
        let request = if request.groups.len() > 1 || negative_phrase {
            let mut r = request.clone();
            if r.groups.len() > 1 {
                r.groups.iter_mut().for_each(mark_phrase_word);
            }
            if let Some(e) = r.exclude.as_mut().filter(|e| e.groups.len() > 1) {
                e.groups.iter_mut().for_each(mark_phrase_word);
            }
            phrase = r;
            &phrase
        } else {
            request
        };
        let keep_marks = self.options.keep_marks;
        let locator = if keep_marks {
            SnippetWindowLocator::keeping_marks(request.context_words)
        } else {
            SnippetWindowLocator::new(request.context_words)
        }
        .reading_parts(self.fields.text_parts);
        // Partial matching: at least `min` of the searchable groups. Clamped
        // to 1..n like Otzaria's WordMatch::min_words; n or more = all. (n
        // counts the request's groups; Otzaria counts distinct materialized
        // words, which differs only for duplicate words or rejected wildcards.)
        let partial_min = request
            .min_groups
            .filter(|&k| k < request.groups.len())
            .map(|k| k.max(1));
        let partial = partial_min.is_some();
        // Otzaria's proximity (partial matching wins over it).
        // The same-section scope: no distance, order or proximity (Otzaria).
        let section = request.same_section;
        let proximity = match (&request.proximity, partial || section) {
            (Some(p), false) if !request.groups.is_empty() => Some(p.resolve(request.groups.len())?),
            _ => None,
        };
        // Cross-line: per-pair gaps cross the break in order only.
        let cross = request.cross_line && !section && request.required_phrases.is_empty();
        if cross && request.gaps.is_some() && !partial && proximity.is_none() && !request.require_ordered {
            return Err(Error::Unsupported(
                "cross-line matching with per-pair gaps needs the words in order (require_ordered)".into(),
            ));
        }
        let mut session = SnippetSession {
            matchers: Vec::new(),
            original_group_count: request.groups.len(),
            require_ordered: request.require_ordered && !partial,
            max_word_distance: if partial { usize::MAX } else { request.max_word_distance.unwrap_or(usize::MAX) },
            context_words: request.context_words,
            keep_marks,
            min_groups: 0,
            negative: Vec::new(),
            terms: TermTable::default(),
            locator,
            pool: Vec::new(),
            count_needs_text: false,
            cancel: cancel.clone(),
            cross_line: cross,
            positions: None,
            force_positions: false,
            unmarked: Default::default(),
            group_terms: vec![Vec::new(); request.groups.len()],
            match_mode: crate::MatchMode::BestWindow,
            word_span: self.options.positions,
            word_windows: request.word_windows && self.options.positions,
            line: None,
        };
        session.locator.set_word_span(session.word_span);
        if section {
            session.require_ordered = false;
            session.max_word_distance = usize::MAX;
        }

        let fm = FmSlot::new(self, peers, cancel.as_ref());
        let searcher = fm.searcher()?;
        // NE-013: the caps count only terms with a line in the book filter / position ranges
        let cap_scope = match HitScope::of(request) {
            Some(scope) if request.cap_in_scope => {
                let mut ranges = std::collections::HashMap::new();
                for segment in searcher.segment_readers() {
                    ranges.insert(segment.segment_id(), self.scope_doc_ranges(&searcher, segment, &scope)?);
                }
                let ranges = Arc::new(ranges);
                let of = ranges.clone();
                let term_scope = tantivy::query::TermScope(Arc::new(move |segment: &SegmentReader| {
                    Ok(Some(of.get(&segment.segment_id()).cloned().unwrap_or_default()))
                }));
                Some((term_scope, ranges))
            }
            _ => None,
        };
        let walk = Walk {
            fm: &fm,
            cap: request.max_expanded_terms,
            cancel: cancel.as_ref(),
            decline: request.decline_over_cap,
            scope: cap_scope.as_ref(),
        };
        if self.substring_declined(request, &fm)? {
            let notices = if fm.unusable() {
                vec![crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE.to_string()]
            } else {
                Vec::new()
            };
            return Ok(SearchResult::declined_with(session, notices));
        }
        let mut sinks = Vec::new();
        let mut relevance = request.order == ResultsOrder::Relevance;
        if request.with_scores && relevance {
            return Err(Error::Unsupported("with_scores is BM25; order \"relevance\" has its own scores: use one".into()));
        }
        let bm25_scoring = request.with_scores;
        // The request groups the main sinks belong to, when not all of them
        // (the plain AND skips the slots that cannot search).
        let mut main_slot_ids: Option<Vec<usize>> = None;

        // The docs a section scope (the query's or the negative's) reads, per segment.
        let section_ranges = if section || request.exclude.as_ref().is_some_and(|e| e.same_section) {
            same_section::require(self)?;
            self.section_ranges(&searcher, HitScope::of(request).as_deref())?
        } else {
            Vec::new()
        };
        let section_walk = |keep_docs: bool| same_section::SectionWalk {
            searcher: &searcher,
            field: self.fields.section_id,
            ranges: &section_ranges,
            keep_docs,
            reads: &self.section_docs_read,
            cancel: cancel.as_ref(),
        };

        let main_query: Option<Box<dyn Query>> = if section {
            // Same-section scope: the hits are the lines holding a word in the
            // sections that hold all (or `min`) of the words.
            let mut queries: Vec<Box<dyn Query>> = Vec::new();
            let mut searched = Vec::new();
            for (gi, group) in request.groups.iter().enumerate() {
                let sink = MatchedTermsSink::new();
                if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                    // a vocalized search: a word counts only on a marked line
                    queries.push(if request.vocalized { self.marked_lines_only(q)? } else { q });
                    sinks.push(sink);
                    searched.push(gi);
                }
            }
            main_slot_ids = Some(searched);
            let min = partial_min.map_or(queries.len(), |m| m.min(queries.len()));
            if queries.is_empty() {
                None
            } else if min == 1 {
                // the sections decide nothing: every line holding a word
                Some(Box::new(BooleanQuery::new(queries.into_iter().map(|q| (Occur::Should, q)).collect())))
            } else {
                let scoring = tantivy::query::EnableScoring::disabled_from_searcher(&searcher);
                let weights = queries.iter().map(|q| q.weight(scoring)).collect::<tantivy::Result<Vec<_>>>()?;
                let docs = section_walk(true).find(&weights, min)?.docs();
                Some(Box::new(DocSetQuery::new(&searcher, docs)))
            }
        } else if let Some(prox) = &proximity {
            if self.options.positions && request.groups.len() > 1 {
                // One span query: the rule checked on each candidate's positions.
                let (gaps, window) = match prox {
                    Proximity::Ordered { gaps } => (gaps.clone(), None),
                    Proximity::AnyOrder { max_span } => (Vec::new(), Some(*max_span)),
                };
                self.span_query(&request.groups, &gaps, true, window, &searcher, walk, &mut sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                // Without positions: every group present; the locator
                // validates the rule on the text. All groups must search.
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in &request.groups {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                if !complete {
                    sinks.clear();
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            }
        } else if let (Some(gaps), false) = (&request.gaps, partial) {
            // Per-pair spacing: a span query, one slot per group, each gap its own limit.
            self.span_query(&request.groups, gaps, request.require_ordered, None, &searcher, walk, &mut sinks)?
                .map(|q| Box::new(q) as Box<dyn Query>)
        } else {
            // One query + one sink per searchable slot. Rejected wildcards skip
            // their slot (it still counts in original_group_count).
            let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
            let mut searched = Vec::new();
            for (gi, group) in request.groups.iter().enumerate() {
                let sink = MatchedTermsSink::new();
                if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                    clauses.push((Occur::Must, q));
                    sinks.push(sink);
                    searched.push(gi);
                }
            }
            main_slot_ids = Some(searched);
            if clauses.is_empty() {
                None
            } else {
                Some(match partial_min {
                    Some(min) if min < clauses.len() => {
                        let should: Vec<(Occur, Box<dyn Query>)> =
                            clauses.into_iter().map(|(_, q)| (Occur::Should, q)).collect();
                        Box::new(BooleanQuery::with_minimum_required_clauses(should, min))
                            as Box<dyn Query>
                    }
                    _ => Box::new(BooleanQuery::new(clauses)),
                })
            }
        };

        // Every sink of this search (main query, phrase alternatives, negative
        // query): the result is truncated when any walk hit its cap.
        let mut watched: Vec<MatchedTermsSink> = sinks.clone();
        // Decline over the cap (issue G-K1): an expansion answered while the
        // slots were built (the FM sidecar's) declines before any doc is read.
        if request.decline_over_cap && watched.iter().any(|s| s.is_truncated()) {
            return Ok(SearchResult::declined_with(session, Vec::new()));
        }
        // Phrase alternatives (Otzaria's acronym expansions): each an
        // adjacent, ordered, all-words phrase, ORed with the main query.
        let mut alternatives: Vec<(Vec<MatchedTermsSink>, Box<dyn Query>)> = Vec::new();
        let mut alternative_groups: Vec<&[GroupSpec]> = Vec::new();
        // each phrase's gaps (`SearchRequest::phrase_alternative_gaps`; None: adjacent)
        let mut alternative_gaps: Vec<Option<Vec<u32>>> = Vec::new();
        for (n, phrase) in request.phrase_alternatives.iter().enumerate() {
            if phrase.is_empty() {
                continue;
            }
            let own_gaps = match request.phrase_alternative_gaps.get(n) {
                Some(g) if !g.is_empty() => {
                    if g.len() + 1 != phrase.len() {
                        return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                            "phrase alternative gaps must have one entry per consecutive pair: {} slots, {} gaps",
                            phrase.len(),
                            g.len()
                        ))));
                    }
                    Some(g.clone())
                }
                _ => None,
            };
            let mut alt_sinks = Vec::new();
            let q: Option<Box<dyn Query>> = if self.options.positions && phrase.len() > 1 {
                let gaps = own_gaps.clone().unwrap_or_else(|| vec![0; phrase.len() - 1]);
                self.span_query(phrase, &gaps, true, None, &searcher, walk, &mut alt_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            alt_sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            if let Some(q) = q {
                watched.extend(alt_sinks.iter().cloned());
                alternatives.push((alt_sinks, q));
                alternative_groups.push(phrase.as_slice());
                alternative_gaps.push(own_gaps);
            }
        }
        // Only a way of two slots or more can cross a line, a word on each side (`_cross_line`
        // skips the others): with none the search is the in-line one, streamed and counted as
        // such. An index without the per-line data keeps the pass, which reports it.
        let crosses = (sinks.len() > 1 && partial_min != Some(1)) || alternative_groups.iter().any(|p| p.len() > 1);
        let cross = cross && (crosses || cross_line::CrossIndex::of(self).is_err());
        session.cross_line = cross;
        // Relevance order: the main query's slots, the shape of its score,
        // and a copy of it to tell its hits from the phrases' (the score adds
        // the main query's part only to its own hits).
        let main_slots: Vec<&GroupSpec> = match &main_slot_ids {
            Some(ids) => ids.iter().map(|&i| &request.groups[i]).collect(),
            None => request.groups.iter().collect(),
        };
        let shape = order::Shape::of(
            main_slots.len(),
            partial || section,
            proximity.as_ref(),
            request.gaps.as_deref(),
            request.require_ordered,
        );
        // A relevance score that needs positions the index lacks: the hits
        // come back in catalog order, with a notice (not an error).
        let mut notices: Vec<String> = Vec::new();
        // The sidecar is looked up on first use, possibly by an exclude or
        // cross-line query built further down: its notice is added on return.
        let with_fm_notice = |mut notices: Vec<String>| {
            if fm.unusable() {
                notices.insert(0, crate::index::fm_index::file::NOTICE_FM_SIDECAR_UNUSABLE.to_string());
            }
            notices
        };
        if relevance
            && order::lacks_positions(
                self.options.positions,
                !request.vocalized,
                main_query.is_some().then_some((shape, main_slots.as_slice())),
                &alternative_groups,
                request.fuzzy_phrase_from_texts,
            )
        {
            relevance = false;
            notices.push(order::NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string());
        }
        let main_membership: Option<Box<dyn Query>> = if relevance && !alternatives.is_empty() {
            main_query.as_ref().map(|q| q.box_clone())
        } else {
            None
        };
        let query: Box<dyn Query> = match (main_query, alternatives.is_empty()) {
            (None, true) => return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices))),
            (Some(q), true) => q,
            (main, false) => {
                let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                if let Some(q) = main {
                    should.push((Occur::Should, q));
                }
                for (_, q) in &alternatives {
                    should.push((Occur::Should, q.box_clone()));
                }
                Box::new(BooleanQuery::new(should))
            }
        };

        // Otzaria's vocalized mode: only the lines that carry a mark.
        let query = if request.vocalized { self.marked_lines_only(query)? } else { query };

        // The negative query (see ExcludeSpec) and its phrase alternatives:
        // each excluded in the query itself, or on the text at locate time.
        // Text-level parts: their sinks and limits (distance, order, proximity).
        let mut text_negatives: Vec<(Vec<MatchedTermsSink>, usize, bool, Option<Proximity>)> = Vec::new();
        // A vocalized negative (and its phrases) sees only lines that carry a mark.
        let negative_vocalized = request.exclude.as_ref().is_some_and(|e| e.vocalized);
        let mut query_negatives: Vec<Box<dyn Query>> = Vec::new();
        // Fills the sinks so the walks report the excluded forms of a
        // text-level part: the terms only, no scorer and no postings opened
        // (the docs are not needed; issue #55 item 50).
        let fill_sinks = |q: &dyn Query| -> Result<()> {
            let w = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?;
            for segment in searcher.segment_readers() {
                w.collect_matched_terms(segment)?;
            }
            Ok(())
        };
        let mut drop_sections: Option<Arc<same_section::SectionSet>> = None;
        if let Some(ex) = request.exclude.as_ref().filter(|e| e.same_section) {
            // Otzaria's SameSection negative scope: every line of a section
            // holding every negative word (or a phrase alternative's words)
            // is dropped.
            let section_sinks = std::cell::RefCell::new(Vec::new());
            // NE-009: a phrase counts only where its words are adjacent, in order
            if ex.same_section_adjacent && !self.options.positions {
                return Err(Error::Unsupported("same_section_adjacent needs an index built with positions".into()));
            }
            // each of `groups` anywhere in the section, and each of `phrases` adjacent and in order
            let sections_all = |groups: &[GroupSpec], phrases: &[&[GroupSpec]]| -> Result<same_section::SectionSet> {
                let mut weights = Vec::new();
                for group in groups {
                    let sink = MatchedTermsSink::new();
                    if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                        section_sinks.borrow_mut().push(sink.clone());
                        let q = if ex.vocalized { self.marked_lines_only(q)? } else { q };
                        weights.push(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?);
                    }
                }
                for phrase in phrases {
                    let mut sinks = Vec::new();
                    // a phrase with a word that matches no term is never present: no section has it
                    let Some(q) = self.span_query(phrase, &vec![0; phrase.len() - 1], true, None, &searcher, walk, &mut sinks)? else {
                        section_sinks.borrow_mut().extend(sinks);
                        return Ok(Default::default());
                    };
                    section_sinks.borrow_mut().extend(sinks);
                    let q: Box<dyn Query> = Box::new(q);
                    let q = if ex.vocalized { self.marked_lines_only(q)? } else { q };
                    let weight = q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?;
                    // the span stops at a word with no term: the caps of the words after it
                    if phrase.iter().any(|g| is_capped(g, request.max_expanded_terms)) {
                        let segments = searcher.segment_readers();
                        crate::search::searcher::pool::search_pool()
                            .install(|| segments.iter().try_for_each(|segment| weight.collect_matched_terms(segment)))?;
                    }
                    weights.push(weight);
                }
                Ok(section_walk(false).find(&weights, weights.len())?.sections())
            };
            let own: Vec<&[GroupSpec]> = ex.section_phrases.iter().filter(|p| p.len() > 1).map(|p| p.as_slice()).collect();
            let mut blocked = sections_all(&ex.groups, if ex.same_section_adjacent { &own } else { &[] })?;
            for phrase in &ex.phrase_alternatives {
                blocked.extend(if ex.same_section_adjacent && phrase.len() > 1 {
                    sections_all(&[], &[phrase.as_slice()])?
                } else {
                    sections_all(phrase, &[])?
                });
            }
            watched.extend(section_sinks.into_inner());
            if !blocked.is_empty() {
                drop_sections = Some(Arc::new(blocked));
            }
        }
        if let Some(ex) = request.exclude.as_ref().filter(|e| !e.same_section) {
            let mut negative_sinks: Vec<MatchedTermsSink> = Vec::new();
            let ex_proximity = match &ex.proximity {
                Some(p) if ex.groups.len() > 1 => Some(p.resolve(ex.groups.len())?),
                _ => None,
            };
            let negative: Option<Box<dyn Query>> = if let (Some(prox), true) = (&ex_proximity, self.options.positions) {
                let (gaps, window) = match prox {
                    Proximity::Ordered { gaps } => (gaps.clone(), None),
                    Proximity::AnyOrder { max_span } => (Vec::new(), Some(*max_span)),
                };
                self.span_query(&ex.groups, &gaps, true, window, &searcher, walk, &mut negative_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else if let (Some(gaps), None) = (&ex.gaps, &ex.proximity) {
                self.span_query(&ex.groups, gaps, ex.require_ordered, None, &searcher, walk, &mut negative_sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                for group in &ex.groups {
                    let sink = MatchedTermsSink::new();
                    if let Some(q) = self.group_query(group, &sink, &searcher, walk)? {
                        clauses.push((Occur::Must, q));
                        negative_sinks.push(sink);
                    }
                }
                (!clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            if let Some(negative) = negative {
                watched.extend(negative_sinks.iter().cloned());
                let needs_text = if ex_proximity.is_some() {
                    // without positions the rule is checked on the text; a
                    // skipped word would shift the pairs: no exclusion then
                    !self.options.positions && negative_sinks.len() == ex.groups.len()
                } else {
                    let bound = ex.max_word_distance.is_some() || ex.require_ordered;
                    ex.gaps.is_none() && negative_sinks.len() > 1 && bound
                };
                let skip = ex_proximity.is_some() && !self.options.positions && !needs_text;
                if needs_text {
                    fill_sinks(negative.as_ref())?;
                    text_negatives.push((
                        negative_sinks,
                        ex.max_word_distance.unwrap_or(usize::MAX),
                        ex.require_ordered,
                        ex_proximity.clone(),
                    ));
                } else if !skip {
                    query_negatives.push(negative);
                }
            }
            // Phrase alternatives of the negative query, built as the
            // positive's: a span query with positions; without, an AND
            // checked on the text (ordered, distance 0). A phrase with a
            // word that matches no term can never be present: it excludes
            // nothing.
            for phrase in &ex.phrase_alternatives {
                if phrase.is_empty() {
                    continue;
                }
                let mut sinks = Vec::new();
                if self.options.positions && phrase.len() > 1 {
                    if let Some(q) =
                        self.span_query(phrase, &vec![0; phrase.len() - 1], true, None, &searcher, walk, &mut sinks)?
                    {
                        query_negatives.push(Box::new(q));
                    }
                    watched.extend(sinks.iter().cloned());
                    continue;
                }
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                if !complete || clauses.is_empty() {
                    continue;
                }
                let q: Box<dyn Query> = Box::new(BooleanQuery::new(clauses));
                watched.extend(sinks.iter().cloned());
                if phrase.len() > 1 {
                    fill_sinks(q.as_ref())?;
                    text_negatives.push((sinks, 0, true, None));
                } else {
                    query_negatives.push(q);
                }
            }
        }
        if negative_vocalized {
            query_negatives = query_negatives.into_iter().map(|q| self.marked_lines_only(q)).collect::<Result<_>>()?;
        }
        // The query-level negatives, for the cross-line pass (applied to its
        // line L): the weights the searched query holds, so a word it walked is
        // not walked again.
        let mut cross_negative: Option<Box<dyn tantivy::query::Weight>> = None;
        if cross && !query_negatives.is_empty() {
            let scoring = tantivy::query::EnableScoring::disabled_from_searcher(&searcher);
            let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();
            for q in &mut query_negatives {
                let shared = SharedWeight(Arc::from(q.weight(scoring)?));
                should.push((Occur::Should, Box::new(shared.clone())));
                *q = Box::new(shared);
            }
            cross_negative = Some(BooleanQuery::new(should).weight(scoring)?);
        }
        // Required quoted phrases: a Must clause each; without positions
        // their adjacency is checked on the text.
        let mut required_text: Vec<(Vec<MatchedTermsSink>, Vec<u32>)> = Vec::new();
        let mut required_queries: Vec<Box<dyn Query>> = Vec::new();
        // with relevance in lexical fuzzy mode, each phrase's slots and sinks
        let mut required_scored: Vec<(&[GroupSpec], Vec<MatchedTermsSink>)> = Vec::new();
        for (n, phrase) in request.required_phrases.iter().enumerate() {
            if phrase.len() < 2 {
                continue;
            }
            let gaps: Vec<u32> = match request.required_phrase_gaps.get(n) {
                Some(g) if !g.is_empty() => {
                    if g.len() + 1 != phrase.len() {
                        return Err(Error::Tantivy(tantivy::TantivyError::InvalidArgument(format!(
                            "required phrase gaps must have one entry per consecutive pair: {} slots, {} gaps",
                            phrase.len(),
                            g.len()
                        ))));
                    }
                    g.clone()
                }
                _ => vec![0; phrase.len() - 1],
            };
            let mut sinks = Vec::new();
            let q: Option<Box<dyn Query>> = if self.options.positions {
                self.span_query(phrase, &gaps, true, None, &searcher, walk, &mut sinks)?
                    .map(|q| Box::new(q) as Box<dyn Query>)
            } else {
                let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
                let mut complete = true;
                for group in phrase {
                    let sink = MatchedTermsSink::new();
                    match self.group_query(group, &sink, &searcher, walk)? {
                        Some(q) => {
                            clauses.push((Occur::Must, q));
                            sinks.push(sink);
                        }
                        None => complete = false,
                    }
                }
                (complete && !clauses.is_empty()).then(|| Box::new(BooleanQuery::new(clauses)) as Box<dyn Query>)
            };
            // a phrase that cannot match: no hit can carry it
            let Some(q) = q else {
                let truncated = watched.iter().chain(&sinks).any(|s| s.is_truncated());
                if request.decline_over_cap && truncated {
                    return Ok(SearchResult::declined_with(session, with_fm_notice(notices)));
                }
                return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
            };
            watched.extend(sinks.iter().cloned());
            if !self.options.positions {
                fill_sinks(q.as_ref())?;
                required_text.push((sinks, gaps));
            } else if relevance && request.lexical_fuzzy {
                required_scored.push((phrase.as_slice(), sinks));
            }
            required_queries.push(q);
        }
        let query: Box<dyn Query> = if required_queries.is_empty() {
            query
        } else {
            let mut clauses = vec![(Occur::Must, query)];
            clauses.extend(required_queries.into_iter().map(|q| (Occur::Must, q)));
            Box::new(BooleanQuery::new(clauses))
        };
        let query: Box<dyn Query> = if query_negatives.is_empty() {
            query
        } else {
            let mut clauses = vec![(Occur::Must, query)];
            clauses.extend(query_negatives.into_iter().map(|q| (Occur::MustNot, q)));
            Box::new(BooleanQuery::new(clauses))
        };

        let timing = crate::engine_timing();
        let t = std::time::Instant::now();
        CancelToken::check(cancel.as_ref())?;
        let weight: Arc<dyn tantivy::query::Weight> =
            Arc::from(query.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?);
        if timing {
            eprintln!("  [timing] weight (walks + caps): {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = std::time::Instant::now();
        let mut hits = Vec::new();
        // Relevance order only: each hit's (segment, doc), aligned with `hits`.
        let mut keys: Vec<(u32, DocId)> = Vec::new();
        let books: Option<Arc<HitScope>> = HitScope::of(request);
        let collector = PlacedCollector {
            fields: self.fields,
            scope: books.clone(),
            drop_sections: drop_sections.clone(),
            // relevance scores the docs; positions locate the snippets from them
            keep_docs: relevance || bm25_scoring || self.options.positions,
            after: request.after_position,
            read: self.hits_read.clone(),
        };
        // Totals only (`LineIndex::count`): when the query alone decides every
        // hit, its docs are counted per book as the scorer yields them.
        if request.count_only {
            let rule_left = request.groups.len() > 1
                && !section
                && match &proximity {
                    Some(_) => !self.options.positions,
                    None => !partial && (request.max_word_distance.is_some() || (request.require_ordered && request.gaps.is_none())),
                };
            let phrase_left = !self.options.positions && request.phrase_alternatives.iter().any(|p| p.len() > 1);
            if !cross && !rule_left && !phrase_left && text_negatives.is_empty() && required_text.is_empty() {
                let counted = self.count_docs(weight.as_ref(), &searcher, &collector, request.after_position, cancel.as_ref())?;
                if timing {
                    eprintln!("  [timing] count {} hits: {:.1} ms", counted.total, t.elapsed().as_secs_f64() * 1000.0);
                }
                let truncated = watched.iter().any(|s| s.is_truncated());
                if request.decline_over_cap && truncated {
                    return Ok(SearchResult::declined_with(session, with_fm_notice(notices)));
                }
                let mut result = SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
                result.counted = Some(counted);
                return Ok(result);
            }
        }
        // An index with positions decides every hit from its positions and
        // streams them (issue #21, `crate::search::searcher::streamed_hits`); a catalog or
        // generation order streams straight from the scorers.
        let paths = self.search_paths();
        let stream = self.options.positions && paths.decide_by_positions;
        let mut scan: Option<crate::search::searcher::streamed_hits::Source> = None;
        // (a cross-line search decides its pairs chunk by chunk, see below)
        // An index without positions streams the same way (FtsLib's FTS5 stream): the
        // scan hands out the candidates as they are read, with no decision step (the
        // host checks each fetched line's text). Cross-line pairs without positions
        // keep the collected path.
        let may_scan = (stream || !cross) && paths.stream;
        if may_scan && !relevance && !bm25_scoring {
            let t_scorer = std::time::Instant::now();
            scan = Some(self.order_scan(&weight, &searcher, &collector, request, cancel.as_ref())?);
            if timing {
                // the walks run here (dictionary walk, caps) and open their
                // postings, before the scan starts
                eprintln!("  [timing] scorers (postings read): {:.1} ms", t_scorer.elapsed().as_secs_f64() * 1000.0);
            }
        }
        // A relevance order on the catalog-ordered index: its hits are collected only when its
        // scores need them all (see the relevance order below). The walks run here.
        let mut ahead: Option<Box<dyn tantivy::query::Scorer>> = None;
        if stream
            && relevance
            && !bm25_scoring
            && !cross
            && alternatives.is_empty()
            && request.required_phrases.is_empty()
            && self.catalog_ordered(&searcher)
            && self.search_paths().bounded_scan
        {
            let segment = &searcher.segment_readers()[0];
            ahead = Some(crate::search::searcher::pool::search_pool().install(|| weight.scorer(segment, 1.0))?);
        }
        for (ord, segment) in searcher.segment_readers().iter().enumerate().filter(|_| scan.is_none() && ahead.is_none()) {
            CancelToken::check(cancel.as_ref())?;
            // A resume on a position-sorted segment starts at the first doc
            // past the bound (the collector filters the rest either way).
            let start = match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            if start >= segment.max_doc() && start > 0 {
                continue;
            }
            // a large segment: its doc ranges collected in parallel, each with
            // its own scorer and collector, joined in doc order
            let threads = crate::search::searcher::pool::search_pool().current_num_threads();
            if threads > 1 && (segment.max_doc() - start) as usize >= PARALLEL_COLLECT_MIN_DOCS {
                let (got, docs) = collect_segment(weight.as_ref(), segment, ord as SegmentOrdinal, &collector, start, cancel.as_ref(), None)?;
                keys.extend(docs.into_iter().map(|doc| (ord as u32, doc)));
                hits.extend(got);
                continue;
            }
            let mut child = collector.for_segment(ord as SegmentOrdinal, segment)?;
            if cancel.is_some() || start > 0 {
                // Cancellable or resumed: walk the scorer (checking the
                // token every 4096 docs), seeking to `start`.
                let mut scorer = crate::search::searcher::pool::search_pool().install(|| weight.scorer(segment, 1.0))?;
                if scorer.doc() < start {
                    scorer.seek(start);
                }
                drain_alive(scorer.as_mut(), segment.alive_bitset(), cancel.as_ref(), |doc, alive| {
                    if alive {
                        child.collect(doc, 0.0);
                    }
                    std::ops::ControlFlow::Continue(())
                })?;
                let (got, docs) = child.drain();
                keys.extend(docs.into_iter().map(|doc| (ord as u32, doc)));
                hits.extend(got);
                continue;
            }
            // `for_each_no_score` does NOT skip deleted docs (tantivy's own
            // collectors check the alive bitset themselves). Without this an
            // updated line (delete + add) came back in its OLD version too,
            // whenever its segment kept other live docs.
            match segment.alive_bitset() {
                Some(alive) => weight.for_each_no_score(segment, &mut |docs| {
                    for &doc in docs {
                        if alive.is_alive(doc) {
                            child.collect(doc, 0.0);
                        }
                    }
                })?,
                None => weight.for_each_no_score(segment, &mut |docs| {
                    for &doc in docs {
                        child.collect(doc, 0.0);
                    }
                })?,
            }
            let (got, docs) = child.drain();
            keys.extend(docs.into_iter().map(|doc| (ord as u32, doc)));
            hits.extend(got);
        }
        if timing {
            eprintln!("  [timing] collect {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
        let t_terms = std::time::Instant::now();
        // A slot reports a term only where its scorer walked it, and a scorer
        // skips slots: an AND and a span stop at an earlier slot with no term in
        // the segment, and an AND also when its first words share no line from
        // some line on. Two uses need each slot's terms from every segment:
        // - Cross-line: a pair's lines may sit in different segments (a per-book
        //   update, or a build's writer threads) or share no slot with one
        //   another (issue #55 item 48, issue #53).
        // - Scores: a word counts in the lines a phrase alternative found, and
        //   its document frequency is the whole index's. Relevance scores a word
        //   only in lines the main query matched, so on one segment, where such
        //   a line had every slot walked, it needs nothing more.
        // The same weight, so its walks do not run again: a word reads the
        // dictionary at most, no postings (the vocalized flag opens its own).
        // Before the caps are read: a word may be walked here for the first time.
        // On the search pool: a broad walk splits its dictionary walk there.
        let pool = crate::search::searcher::pool::search_pool();
        let segments = searcher.segment_readers();
        if cross || (!hits.is_empty() && (bm25_scoring || (relevance && segments.len() > 1))) {
            pool.install(|| segments.iter().try_for_each(|segment| weight.collect_matched_terms(segment)))?;
        }
        let mut truncated = watched.iter().any(|s| s.is_truncated());
        // The searched weight skips its excluded words in a segment with no
        // in-line match: walked here only when their caps can still change what
        // is reported, else when the cross-line pass first has pairs to check.
        if let Some(negative) = cross_negative.as_ref().filter(|_| !truncated) {
            let capped = request.exclude.as_ref().is_some_and(|e| {
                let mut words = e.groups.iter().chain(e.phrase_alternatives.iter().flatten());
                words.any(|g| is_capped(g, request.max_expanded_terms))
            });
            if capped {
                pool.install(|| segments.iter().try_for_each(|segment| negative.collect_matched_terms(segment)))?;
                truncated = watched.iter().any(|s| s.is_truncated());
            }
        }
        if request.decline_over_cap && truncated {
            return Ok(SearchResult::declined_with(session, with_fm_notice(notices)));
        }
        for (sinks, max_word_distance, require_ordered, proximity) in text_negatives {
            let negative_terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
            // a word with no indexed form can never be present: no exclusion
            if negative_terms.iter().all(|g| !g.is_empty()) {
                session.negative.push(NegativeFilter {
                    prepared: PreparedQueryGroups::from_groups(&negative_terms),
                    max_word_distance,
                    require_ordered,
                    proximity,
                    vocalized: negative_vocalized,
                    required: false,
                });
            }
        }

        for (sinks, gaps) in required_text {
            let terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
            if terms.iter().any(|g| g.is_empty()) {
                return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            session.negative.push(NegativeFilter {
                prepared: PreparedQueryGroups::from_groups(&terms),
                max_word_distance: 0,
                require_ordered: true,
                proximity: Some(Proximity::Ordered { gaps }),
                vocalized: false,
                required: true,
            });
        }

        // Terms only unmarked members matched (see GroupSpec::Unmarked).
        if request.groups.iter().chain(request.phrase_alternatives.iter().flatten()).any(has_unmarked) {
            session.unmarked = self.unmarked_terms(request, &searcher, walk)?;
        }

        // The main query's matcher, if it can match at all.
        let mut group_terms: Vec<Vec<String>> = sinks.iter().map(|s| s.take_strings()).collect();
        // every slot's terms, empty ones included (aligned with `main_slots`)
        let main_terms = (relevance || bm25_scoring).then(|| group_terms.clone());
        session.group_terms = vec![Vec::new(); request.groups.len()];
        for (k, terms) in group_terms.iter().enumerate() {
            let at = main_slot_ids.as_ref().map_or(k, |ids| ids[k]);
            if let Some(slot) = session.group_terms.get_mut(at) {
                *slot = terms.clone();
            }
        }
        // each slot's words as typed (they choose among equally tight windows)
        let mut typed: Vec<Vec<String>> = (0..group_terms.len())
            .map(|k| request.groups.get(main_slot_ids.as_ref().map_or(k, |ids| ids[k])).map_or_else(Vec::new, GroupSpec::typed_words))
            .collect();
        if partial || section {
            // the groups dropped below
            let mut terms = group_terms.iter();
            typed.retain(|_| !terms.next().unwrap().is_empty());
        }
        let main_ok = if group_terms.is_empty() {
            false
        } else if let Some(min) = partial_min {
            // a group that matched no indexed word simply cannot be one of
            // the `min`; the others still can
            group_terms.retain(|g| !g.is_empty());
            session.min_groups = if section { 1 } else { min };
            group_terms.len() >= min
        } else if section {
            // a line holding any word of a surviving section is a hit
            group_terms.retain(|g| !g.is_empty());
            session.min_groups = 1;
            !group_terms.is_empty()
        } else {
            // a group that matched no indexed word: the main query cannot match
            group_terms.iter().all(|g| !g.is_empty())
        };
        if main_ok {
            session.matchers.push(Matcher {
                prepared: PreparedQueryGroups::from_groups(&group_terms).with_typed(&typed),
                original_group_count: session.original_group_count,
                require_ordered: session.require_ordered,
                max_word_distance: session.max_word_distance,
                min_groups: session.min_groups,
                proximity: proximity.clone(),
                cross_proximity: match (&proximity, &request.gaps) {
                    (Some(p), _) => Some(p.clone()),
                    (None, Some(gaps)) if !partial => Some(Proximity::Ordered { gaps: gaps.clone() }),
                    _ => None,
                },
            });
        }
        let mut phrase_plans: Vec<(&[GroupSpec], Vec<Vec<String>>)> = Vec::new();
        // each phrase matcher's slot terms (cross-line pass)
        let mut phrase_terms: Vec<Vec<Vec<String>>> = Vec::new();
        // each phrase matcher's gaps (cross-line pass)
        let mut phrase_gaps: Vec<Vec<u32>> = Vec::new();
        for (((alt_sinks, _), groups), own_gaps) in alternatives.iter().zip(&alternative_groups).zip(&alternative_gaps) {
            let terms: Vec<Vec<String>> = alt_sinks.iter().map(|s| s.take_strings()).collect();
            if terms.iter().all(|g| !g.is_empty()) {
                if relevance {
                    phrase_plans.push((groups, terms.clone()));
                }
                let gaps = own_gaps.clone().unwrap_or_else(|| vec![0; terms.len().saturating_sub(1)]);
                session.matchers.push(Matcher {
                    original_group_count: terms.len(),
                    prepared: PreparedQueryGroups::from_groups(&terms)
                        .with_typed(&groups.iter().map(GroupSpec::typed_words).collect::<Vec<_>>()),
                    require_ordered: true,
                    max_word_distance: 0,
                    min_groups: 0,
                    // a phrase with its own gaps: that rule; else FtsLib's distance 0 in order
                    proximity: own_gaps.clone().map(|gaps| Proximity::Ordered { gaps }),
                    cross_proximity: Some(Proximity::Ordered { gaps: gaps.clone() }),
                });
                phrase_terms.push(terms);
                phrase_gaps.push(gaps);
            }
        }
        // Which hits the locator can still reject (see `count_needs_text`).
        // One group: no distance or order to check.
        let main_needs_text = main_ok
            && !section
            && request.groups.len() > 1
            && match &proximity {
                    // the span query already checked the rule on the positions
                    Some(_) => !self.options.positions,
                    None => {
                        !partial
                            && (request.max_word_distance.is_some()
                                || (request.require_ordered && request.gaps.is_none()))
                    }
                };
        let phrase_needs_text =
            !self.options.positions && request.phrase_alternatives.iter().any(|p| p.len() > 1);
        session.count_needs_text = main_needs_text || phrase_needs_text || !session.negative.is_empty();
        if timing {
            eprintln!("  [timing] matched terms -> matchers: {:.1} ms", t_terms.elapsed().as_secs_f64() * 1000.0);
        }
        if self.options.positions && !session.matchers.is_empty() {
            session.positions = Some(crate::search::snippets::from_positions::PositionSource::new(
                searcher.clone(),
                self.fields.text,
                self.fields.line_id,
                session.matchers.iter().map(|m| &m.prepared),
                session.negative.iter().map(|n| &n.prepared),
            ));
        }
        if session.matchers.is_empty() {
            return Ok(SearchResult::new(Vec::new(), session).with_notices(with_fm_notice(notices)).with_truncated(truncated));
        }

        // Cross-line matching (see `cross_line`): after the in-line hits.
        let mut cross_keys: Vec<(u32, DocId)> = Vec::new();
        // the main way's rule across a line break, streamed or not
        let main_rule = if let Some(p) = &proximity {
            CrossRule::Proximity(p.clone())
        } else if let Some(min) = partial_min {
            CrossRule::Cover { min }
        } else if let Some(gaps) = &request.gaps {
            CrossRule::Proximity(Proximity::Ordered { gaps: gaps.clone() })
        } else if request.max_word_distance.is_none() && !request.require_ordered {
            CrossRule::Cover { min: usize::MAX }
        } else {
            CrossRule::Text { ordered: request.require_ordered }
        };
        if let (true, Some(crate::search::searcher::streamed_hits::Source::Groups { cross: slot, .. })) = (cross, scan.as_mut()) {
            // streamed: the cross-line pass runs per chunk of the scan, on
            // the chunk's lines (issue #21)
            let mut ways = Vec::new();
            let mut m_index = 0;
            if main_ok {
                ways.push((group_terms.clone(), session.matchers[0].clone(), main_rule));
                m_index = 1;
            }
            for (i, terms) in phrase_terms.iter().enumerate() {
                ways.push((
                    terms.clone(),
                    session.matchers[m_index + i].clone(),
                    CrossRule::Proximity(Proximity::Ordered { gaps: phrase_gaps[i].clone() }),
                ));
            }
            let ix = cross_line::CrossIndex::of(self)?;
            *slot = Some(crate::search::searcher::streamed_hits::CrossRun {
                columns: cross_line::CrossColumns::open(&ix, &searcher, drop_sections.is_some())?,
                ix,
                searcher: searcher.clone(),
                ways,
                books: None,
                ranges: Vec::new(),
                negative: cross_negative.take(),
                drop_sections: drop_sections.clone(),
                marked: if request.vocalized { Some(self.marked_field()?) } else { None },
                inline_exact: !session.count_needs_text,
                from: request.after_position.map_or(0, |a| a + 1),
                lo: 0,
            });
        } else if cross {
            let t = std::time::Instant::now();
            let mut matchers = Vec::new();
            let mut m_index = 0;
            if main_ok {
                matchers.push(CrossMatcher {
                    terms: &group_terms,
                    prepared: &session.matchers[0].prepared,
                    rule: main_rule,
                    matcher: &session.matchers[0],
                });
                m_index = 1;
            }
            for (i, terms) in phrase_terms.iter().enumerate() {
                matchers.push(CrossMatcher {
                    terms,
                    prepared: &session.matchers[m_index + i].prepared,
                    matcher: &session.matchers[m_index + i],
                    rule: CrossRule::Proximity(Proximity::Ordered { gaps: phrase_gaps[i].clone() }),
                });
            }
            let out = cross_line::find(
                &cross_line::CrossIndex::of(self)?,
                &searcher,
                &CrossInput {
                    matchers,
                    inline: &hits,
                    inline_exact: !session.count_needs_text,
                    books: books.as_deref(),
                    negative: cross_negative.as_deref(),
                    drop_sections: drop_sections.as_deref(),
                    marked: if request.vocalized {
                        Some(self.marked_field()?)
                    } else {
                        None
                    },
                    cancel: cancel.as_ref(),
                    range: None,
                    docs: None,
                },
                None,
            )?;
            for h in &mut hits {
                if let Some(&next) = out.inline_next.get(&(h.position, h.line_id)) {
                    h.next_line_id = Some(next);
                }
            }
            session.count_needs_text |= out.needs_text;
            for (hit, key) in out.hits {
                if request.after_position.is_some_and(|a| hit.position <= a) {
                    continue;
                }
                hits.push(hit);
                cross_keys.push(key);
            }
            if timing {
                eprintln!("  [timing] cross-line: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        // Scores without a reorder: the hits are scored in the collection
        // order (aligned with `keys`), then sorted with their scores.
        if bm25_scoring {
            // only the main query's words are scored (not phrase alternatives)
            let terms = main_terms.as_deref().filter(|t| main_ok && t.len() == main_slots.len()).unwrap_or(&[]);
            let all_keys: Vec<(u32, DocId)> = keys.iter().chain(&cross_keys).copied().collect();
            // a cross-line hit (a pair of lines) is scored on its first line; the
            // keys must be asked in ascending order, then go back to hit order
            // (the in-line hits alone come ascending already: no sort)
            let ascending = all_keys.windows(2).all(|w| w[0] < w[1]);
            let mut by_key: Vec<usize> = (0..all_keys.len()).collect();
            if !ascending {
                by_key.sort_unstable_by_key(|&i| all_keys[i]);
            }
            let sorted_keys;
            let sorted: &[(u32, DocId)] = if ascending {
                &all_keys
            } else {
                sorted_keys = by_key.iter().map(|&i| all_keys[i]).collect::<Vec<_>>();
                &sorted_keys
            };
            let t_bm25 = std::time::Instant::now();
            let got = order::bm25_scores(&searcher, self.fields.text, terms, sorted, request.otzaria_scores(), cancel.as_ref())?;
            if timing {
                eprintln!(
                    "  [timing] bm25 scores of {} hits: {:.1} ms",
                    sorted.len(),
                    t_bm25.elapsed().as_secs_f64() * 1000.0
                );
            }
            let t_sort = std::time::Instant::now();
            let aligned = all_keys.len() == hits.len();
            debug_assert!(aligned, "every collected hit keeps its doc");
            let mut scores = vec![0.0; hits.len()];
            for (&i, g) in by_key.iter().zip(got).filter(|_| aligned) {
                if let Some(slot) = scores.get_mut(i) {
                    *slot = g;
                }
            }
            if let (Some(limit), true) = (request.by_score, aligned) {
                // The combined search's full-text side: the lines the semantic key can name,
                // best score first, ties in the requested order; at most `limit` held.
                let mut keys = order::score_keys(&hits, &scores, request.order, &request.book_generations);
                let streamed = stream && self.options.positions;
                // the positions still decide the hits (a phrase, a distance): the producer
                // keeps the first `limit` that pass; otherwise only the best `limit` are kept
                let decided = streamed && self.decides_in_stream(&session);
                // lines the semantic key cannot name sort after every other (then are dropped)
                let mut out_of_key = 0;
                for (k, h) in keys.iter_mut().zip(&hits) {
                    if h.book_id > u64::from(u32::MAX) {
                        k.0 = u64::MAX;
                        out_of_key += 1;
                    }
                }
                // every line matched, those out of the key included (decided: not known yet)
                let total = (!decided).then_some(hits.len());
                // Not decided: the best `limit`, sorted now (in parallel), the rest freed. Decided:
                // every line in the key, ordered as far as the producer reads (it stops at `limit`).
                let mut lazy = None;
                let chosen: Vec<u32> = if decided {
                    let chosen: Vec<u32> =
                        (0..hits.len() as u32).filter(|&i| hits[i as usize].book_id <= u64::from(u32::MAX)).collect();
                    let sub = chosen.iter().map(|&i| keys[i as usize]).collect();
                    lazy = Some(order::LazyOrder::new(sub, crate::search::searcher::streamed_hits::FIRST_CHUNK));
                    chosen
                } else {
                    let first = limit.min(hits.len() - out_of_key);
                    let mut chosen = order::LazyOrder::new(keys, first).into_first_places();
                    chosen.truncate(first);
                    chosen
                };
                let scores: Vec<Score> = chosen.iter().map(|&i| scores[i as usize]).collect();
                let docs: Vec<(u64, u32, DocId)> =
                    chosen.iter().map(|&i| (hits[i as usize].line_id, all_keys[i as usize].0, all_keys[i as usize].1)).collect();
                let hits: Vec<PlacedHit> = chosen.iter().map(|&i| hits[i as usize]).collect();
                drop(chosen);
                if timing {
                    eprintln!("  [timing] score order, best {} places: {:.1} ms", hits.len(), t_sort.elapsed().as_secs_f64() * 1000.0);
                }
                if streamed {
                    let source =
                        crate::search::searcher::streamed_hits::Source::Hits { hits, docs, scores: Some(scores), at: 0, order: lazy };
                    let mut result = self.stream_result_limited(session, source, limit)?;
                    result.scored_total = total;
                    result.out_of_key = out_of_key;
                    return Ok(result.with_notices(with_fm_notice(notices)).with_truncated(truncated));
                }
                let mut result = SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
                result.scores = Some(scores);
                result.scored_total = total;
                return Ok(result);
            }
            let mut scored: Vec<(PlacedHit, Option<(u32, DocId)>, Score)> = hits
                .into_iter()
                .enumerate()
                .map(|(i, h)| (h, aligned.then(|| all_keys[i]), scores[i]))
                .collect();
            order::sort_hits(&mut scored, |t| &t.0, request.order, &request.book_generations);
            let mut hits = Vec::with_capacity(scored.len());
            let mut docs = Vec::new();
            let mut scores = Vec::with_capacity(scored.len());
            for (h, d, s) in scored {
                hits.push(h);
                docs.extend(d);
                scores.push(s);
            }
            if self.options.positions && docs.len() == hits.len() {
                session.set_hit_docs(&hits, docs);
            }
            if timing {
                eprintln!("  [timing] scored hits sorted: {:.1} ms", t_sort.elapsed().as_secs_f64() * 1000.0);
            }
            if stream {
                let source = self.sorted_source(&mut session, hits, Some(scores));
                return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            let mut result = SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
            result.scores = Some(scores);
            return Ok(result);
        }
        // Relevance keeps the collection order (aligned with `keys`) until
        // the hits are scored, below.
        if !relevance && scan.is_none() {
            // (relevance turned off for want of positions sorts by catalog order)
            let order = if request.order == ResultsOrder::Relevance { ResultsOrder::Catalog } else { request.order };
            // A catalog-ordered index (sorted by position, one segment) yields
            // the in-line hits already in catalog order: no sort. Cross-line
            // hits are appended after them, so they still need it.
            let presorted =
                order == ResultsOrder::Catalog && cross_keys.is_empty() && self.catalog_ordered(&searcher);
            debug_assert!(!presorted || hits.windows(2).all(|w| w[0].position <= w[1].position));
            if presorted {
                if self.options.positions && keys.len() == hits.len() {
                    session.set_hit_docs(&hits, std::mem::take(&mut keys));
                }
            } else if self.options.positions && keys.len() + cross_keys.len() == hits.len() {
                // the hits' docs follow them (positioned snippet location)
                let mut pairs: Vec<(PlacedHit, (u32, DocId))> =
                    hits.into_iter().zip(keys.iter().chain(&cross_keys).copied()).collect();
                order::sort_hits(&mut pairs, |p| &p.0, order, &request.book_generations);
                let docs;
                (hits, docs) = pairs.into_iter().unzip();
                session.set_hit_docs(&hits, docs);
            } else {
                order::sort_hits(&mut hits, |h| h, order, &request.book_generations);
            }
        }
        // the plain BM25 relevance (`bm25_relevance`, Otzaria's own): no base-books-first rule
        let base_books: &[u64] = if request.bm25_relevance { &[] } else { &request.base_books };
        if let Some(main_terms) = main_terms {
            CancelToken::check(cancel.as_ref())?;
            let t = std::time::Instant::now();
            let main_slots_len = main_slots.len();
            let plan = order::ScorePlan {
                field: self.fields.text,
                vocalized: request.vocalized,
                marked_terms: keep_marks,
                lexical_fuzzy: request.lexical_fuzzy,
                phrase_from_texts: request.fuzzy_phrase_from_texts && !self.options.positions,
                main: (main_ok && main_terms.len() == main_slots.len()).then(|| order::MainPlan {
                    shape,
                    slots: main_slots,
                    terms: main_terms,
                }),
                main_membership: match &main_membership {
                    Some(q) => Some(q.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher))?),
                    None => None,
                },
                phrases_as_count: order::phrases_as_count(shape, main_slots_len),
                phrases: phrase_plans,
                required: required_scored
                    .iter()
                    .map(|(groups, sinks)| (*groups, sinks.iter().map(|s| s.take_strings()).collect()))
                    .collect(),
                boosts: order::Boosts { otzaria: request.bm25_relevance, ..request.relevance_params.resolve() },
            };
            // The hits not collected yet (`ahead`): every hit scores alike, or the first places
            // come from a bounded scan ahead of the collect, or every hit is collected now.
            let mut scanned_ahead = false;
            if let Some(first_scorer) = ahead.take() {
                use crate::search::searcher::streamed_hits;
                let segment = searcher.segment_reader(0).clone();
                let start = match request.after_position {
                    Some(after) => self.first_doc_after(&segment, after)?,
                    None => 0,
                };
                let groups = self.base_groups(&searcher, books.as_ref(), base_books)?;
                if let Some(score) = order::uniform_score(&plan) {
                    // the base books' hits, then the others', each group in catalog order,
                    // streamed as the scan reads them: no collect, no sort
                    if timing {
                        eprintln!("  [timing] relevance by groups, every hit {score}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                    }
                    let scan = streamed_hits::Scan {
                        weight: weight.clone(),
                        segments: vec![segment],
                        collector: collector.clone(),
                        starts: vec![start],
                        first: vec![Some(first_scorer)],
                    };
                    let source = streamed_hits::Source::groups(scan, groups, Vec::new(), Some(score));
                    return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
                }
                let mut first_scorer = Some(first_scorer);
                let main = order::main_weights(&searcher, &plan)?;
                if let Some((main, bound)) = main.and_then(|w| order::score_bound(&plan, &w).map(|b| (w, b))) {
                    // the first places by a bounded scan of each group's first hits in catalog
                    // order; every hit collected and scored when a reader goes past them
                    scanned_ahead = true;
                    let mut scanned: Vec<(Vec<PlacedHit>, Vec<(u64, u32, DocId)>)> = Vec::new();
                    let mut next_group = groups.iter();
                    let found = order::bounded_first_places(
                        &searcher,
                        &plan,
                        &main,
                        |budget| {
                            let Some(group) = next_group.next() else { return Ok(None) };
                            let child = PlacedCollector { scope: group.scan.clone(), ..collector.clone() }.for_segment(0, &segment)?;
                            let scorer = match first_scorer.take() {
                                Some(s) => s,
                                None => crate::search::searcher::pool::search_pool().install(|| weight.scorer(&segment, 1.0))?,
                            };
                            let mut source = streamed_hits::Source::scan(child, scorer, &segment, 0, start, group.ranges[0].clone());
                            let (batch, whole) = source.next(budget, cancel.as_ref())?;
                            let keys = batch.docs.iter().map(|&(_, s, d)| (s, d)).collect();
                            scanned.push((batch.hits, batch.docs));
                            Ok(Some((keys, whole)))
                        },
                        bound,
                        streamed_hits::FIRST_CHUNK,
                        BOUNDED_SCAN_LIMIT,
                        cancel.as_ref(),
                    )?;
                    if let Some((places, totals)) = found {
                        let first = streamed_hits::Batch {
                            hits: places.iter().map(|&(g, i)| scanned[g].0[i]).collect(),
                            docs: places.iter().map(|&(g, i)| scanned[g].1[i]).collect(),
                            scores: Some(totals),
                            windows: None,
                        };
                        let skip = places.len();
                        let pending = order::PendingScores {
                            searcher: searcher.clone(),
                            plan: plan.owned(),
                            main,
                            keys: Vec::new(),
                            cross: 0,
                            base_books: base_books.to_vec(),
                            cancel: None,
                        };
                        let (weight, collector) = (weight.clone(), collector.clone());
                        let rest = move |cancel: Option<&CancelToken>| -> Result<streamed_hits::Source> {
                            let (hits, docs) = collect_segment(weight.as_ref(), &segment, 0, &collector, start, cancel, None)?;
                            let keys: Vec<(u32, DocId)> = docs.into_iter().map(|d| (0, d)).collect();
                            let docs = hits.iter().zip(&keys).map(|(h, &(s, d))| (h.line_id, s, d)).collect();
                            let (ranks, scores) = order::PendingScores { keys, cancel: cancel.cloned(), ..pending }.run(&hits)?;
                            let order = Some(order::LazyOrder::new(ranks, 0));
                            Ok(streamed_hits::Source::Hits { hits, docs, scores: Some(scores), at: skip, order })
                        };
                        if timing {
                            eprintln!("  [timing] relevance first places (bounded scan ahead): {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                        }
                        let source = streamed_hits::Source::Deferred { first: Some(first), rest: Some(Box::new(rest)), inner: None };
                        return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
                    }
                }
                let (got, docs) = collect_segment(weight.as_ref(), &segment, 0, &collector, start, cancel.as_ref(), first_scorer)?;
                keys = docs.into_iter().map(|doc| (0, doc)).collect();
                hits = got;
                if timing {
                    eprintln!("  [timing] collect {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            // streamed plain words (anywhere / any order): the first places
            // by a bounded scan of the first hits in catalog order, every
            // other hit scored when a reader goes past them
            let bounded = !scanned_ahead
                && stream
                && self.options.positions
                && keys.len() + cross_keys.len() == hits.len()
                && keys.len() > BOUNDED_SCAN_LIMIT
                && self.search_paths().bounded_scan
                && hits[..keys.len()].windows(2).all(|w| w[0].position <= w[1].position);
            let main = if bounded { order::main_weights(&searcher, &plan)? } else { None };
            if let Some((main, bound)) = main.and_then(|w| order::score_bound(&plan, &w).map(|b| (w, b))) {
                let first = crate::search::searcher::streamed_hits::FIRST_CHUNK;
                {
                    // the base books' hits first, then the others
                    let base: rustc_hash::FxHashSet<u64> = base_books.iter().copied().collect();
                    let (based, others): (Vec<u32>, Vec<u32>) =
                        (0..keys.len() as u32).partition(|&i| base.contains(&hits[i as usize].book_id));
                    let groups: Vec<Vec<u32>> = [based, others].into_iter().filter(|g| !g.is_empty()).collect();
                    let mut next_group = groups.iter();
                    let found = order::bounded_first_places(
                        &searcher,
                        &plan,
                        &main,
                        |budget| Ok(next_group.next().map(|g| (g.iter().take(budget).map(|&i| keys[i as usize]).collect(), g.len() <= budget))),
                        bound,
                        first,
                        BOUNDED_SCAN_LIMIT,
                        cancel.as_ref(),
                    )?;
                    if let Some((places, totals)) = found {
                        let places: Vec<u32> = places.iter().map(|&(g, i)| groups[g][i]).collect();
                        let docs = hits.iter().zip(keys.iter().chain(&cross_keys)).map(|(h, &(s, d))| (h.line_id, s, d)).collect();
                        let pending = order::PendingScores {
                            searcher: searcher.clone(),
                            plan: plan.owned(),
                            main,
                            keys: std::mem::take(&mut keys),
                            cross: cross_keys.len(),
                            base_books: base_books.to_vec(),
                            cancel: cancel.clone(),
                        };
                        let lazy = order::LazyOrder::pending(places, totals, hits.len(), pending);
                        if timing {
                            eprintln!("  [timing] relevance first places of {} (bounded scan): {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
                        }
                        let source =
                            crate::search::searcher::streamed_hits::Source::Hits { hits, docs, scores: None, at: 0, order: Some(lazy) };
                        return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
                    }
                }
            }
            let (mut scores, text_phrase) = order::scores(&searcher, &plan, &keys, cancel.as_ref())?;
            // cross-line hits rank after every in-line hit (score 0)
            scores.extend(cross_keys.iter().map(|_| order::RankScore { cross_line: true, ..Default::default() }));
            if timing {
                eprintln!("  [timing] relevance scores of {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
            }
            if stream && self.options.positions && keys.len() + cross_keys.len() == hits.len() {
                // streamed: the first places sorted now, the rest when read (no full sort
                // before the first page)
                let docs = hits.iter().zip(keys.iter().chain(&cross_keys)).map(|(h, &(s, d))| (h.line_id, s, d)).collect();
                let lazy = order::LazyOrder::new(
                    order::rank_keys(&hits, |h| h, &scores, base_books),
                    crate::search::searcher::streamed_hits::FIRST_CHUNK,
                );
                let totals: Vec<Score> = scores.iter().map(|s| s.total()).collect();
                if timing {
                    eprintln!("  [timing] relevance first places of {}: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
                }
                let source =
                    crate::search::searcher::streamed_hits::Source::Hits { hits, docs, scores: Some(totals), at: 0, order: Some(lazy) };
                return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            let (hits, scores) = if self.options.positions && keys.len() + cross_keys.len() == hits.len() {
                let pairs: Vec<(PlacedHit, (u32, DocId))> =
                    hits.into_iter().zip(keys.iter().chain(&cross_keys).copied()).collect();
                let (pairs, scores) = order::sort_by_score(pairs, scores, |p| &p.0, base_books);
                let (hits, docs): (Vec<PlacedHit>, Vec<(u32, DocId)>) = pairs.into_iter().unzip();
                session.set_hit_docs(&hits, docs);
                (hits, scores)
            } else {
                order::sort_by_score(hits, scores, |h| h, base_books)
            };
            if timing {
                eprintln!("  [timing] relevance {} hits: {:.1} ms", hits.len(), t.elapsed().as_secs_f64() * 1000.0);
            }
            if stream {
                let source = self.sorted_source(&mut session, hits, Some(scores));
                return Ok(self.stream_result(session, source, true)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
            }
            let mut result = SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated);
            result.scores = Some(scores);
            result.text_phrase = text_phrase;
            return Ok(result);
        }
        if stream || scan.is_some() {
            if timing {
                eprintln!("  [timing] session ready: {:.1} ms after collect", t_terms.elapsed().as_secs_f64() * 1000.0);
            }
            let source = match scan {
                Some(source) => source,
                None => self.sorted_source(&mut session, hits, None),
            };
            return Ok(self.stream_result(session, source, false)?.with_notices(with_fm_notice(notices)).with_truncated(truncated));
        }
        Ok(SearchResult::new(hits, session).with_notices(with_fm_notice(notices)).with_truncated(truncated))
    }

    /// Sorted hits (and their docs, set on the session) as a stream source.
    /// Counts the docs `weight` yields that `collector`'s filters keep (scope,
    /// dropped sections, resume bound; deleted docs skipped), per book, without
    /// collecting them: a large segment's doc ranges in parallel.
    fn count_docs(
        &self,
        weight: &dyn tantivy::query::Weight,
        searcher: &tantivy::Searcher,
        collector: &PlacedCollector,
        after: Option<u64>,
        cancel: Option<&CancelToken>,
    ) -> Result<HitCounts> {
        let mut books = std::collections::HashMap::<u64, u64>::new();
        let pool = crate::search::searcher::pool::search_pool();
        for (ord, segment) in searcher.segment_readers().iter().enumerate() {
            CancelToken::check(cancel)?;
            let start = match after {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            if start >= segment.max_doc() {
                continue;
            }
            let ranges = parallel_ranges(start, segment.max_doc());
            // the first scorer built before the fan-out: a capped walk's term set is computed once
            let first = std::sync::Mutex::new(Some(pool.install(|| weight.scorer(segment, 1.0))?));
            let count_range = |i: usize, lo: DocId, hi: DocId| -> Result<std::collections::HashMap<u64, u64>> {
                let mut child = collector.for_segment(ord as SegmentOrdinal, segment)?;
                let built = if i == 0 { first.lock().unwrap_or_else(|e| e.into_inner()).take() } else { None };
                let mut scorer = match built {
                    Some(scorer) => scorer,
                    None => weight.scorer(segment, 1.0)?,
                };
                if scorer.doc() < lo {
                    scorer.seek(lo);
                }
                let mut tally = std::collections::HashMap::<u64, u64>::new();
                drain_alive(scorer.as_mut(), segment.alive_bitset(), cancel, |doc, alive| {
                    if doc >= hi {
                        return std::ops::ControlFlow::Break(());
                    }
                    if alive {
                        child.collect(doc, 0.0);
                        if child.kept.len() >= 4096 {
                            child.tally_books(&mut tally);
                        }
                    }
                    std::ops::ControlFlow::Continue(())
                })?;
                child.tally_books(&mut tally);
                Ok(tally)
            };
            let parts: Vec<Result<std::collections::HashMap<u64, u64>>> = if ranges.len() > 1 {
                use rayon::prelude::*;
                pool.install(|| ranges.par_iter().enumerate().map(|(i, &(lo, hi))| count_range(i, lo, hi)).collect())
            } else {
                vec![count_range(0, ranges[0].0, ranges[0].1)]
            };
            for part in parts {
                for (book, n) in part? {
                    *books.entry(book).or_default() += n;
                }
            }
        }
        let mut books: Vec<(u64, u64)> = books.into_iter().collect();
        books.sort_unstable();
        let total = books.iter().map(|b| b.1).sum();
        Ok(HitCounts { total, validated: total, books, exact: true })
    }

    fn sorted_source(
        &self,
        session: &mut SnippetSession,
        hits: Vec<PlacedHit>,
        scores: Option<Vec<Score>>,
    ) -> crate::search::searcher::streamed_hits::Source {
        let docs = session.positions.as_mut().map(|p| std::mem::take(&mut p.hit_docs)).unwrap_or_default();
        debug_assert_eq!(docs.len(), hits.len());
        crate::search::searcher::streamed_hits::Source::Hits { hits, docs, scores, at: 0, order: None }
    }

    /// The streamed result (issue #21): the hits are decided from their
    /// positions when the locator could still reject some
    /// (`count_needs_text`), else every hit passes as it comes.
    fn stream_result(
        &self,
        session: SnippetSession,
        source: crate::search::searcher::streamed_hits::Source,
        relevance: bool,
    ) -> Result<SearchResult> {
        let filter = self.stream_filter(&session);
        let pending = self.pending_windows(&session);
        let mut r = SearchResult::streamed(&self.threads, session, source, filter, relevance)?;
        r.pending_windows = pending;
        Ok(r)
    }

    /// True when a streamed search reads every hit's positions as it runs:
    /// a rule of it needs them to decide the hits (distance, order, phrase,
    /// text-level negative: `count_needs_text`), or word windows are asked
    /// and not read on demand. Otherwise the hits pass as the query's
    /// doc-only postings yield them, and positions are read only for the
    /// hits whose snippets, marks or windows the host asks.
    fn decides_in_stream(&self, session: &SnippetSession) -> bool {
        session.positions.is_some()
            && (session.count_needs_text || (session.word_windows && !self.search_paths().windows_on_demand))
    }

    /// The decision of each hit from its positions, as a filter.
    fn positions_filter(&self, session: &SnippetSession) -> Option<crate::search::searcher::streamed_hits::HitFilter> {
        let positions = session.positions.as_ref()?;
        let mut locator = SnippetWindowLocator::new(0);
        locator.set_word_span(true);
        locator.set_window_terms(session.word_windows);
        Some(crate::search::searcher::streamed_hits::HitFilter {
            matchers: session.matchers.clone(),
            negative: session.negative.clone(),
            source: positions.clone(),
            marked: if session.negative.iter().any(|n| n.vocalized) { self.fields.marked } else { None },
            locator,
            windows: session.word_windows,
        })
    }

    /// The positions' decision of a streamed search's hits (None: every hit passes).
    fn stream_filter(&self, session: &SnippetSession) -> Option<crate::search::searcher::streamed_hits::HitFilter> {
        if self.decides_in_stream(session) {
            self.positions_filter(session)
        } else {
            None
        }
    }

    /// Word windows read on demand (see [`SearchResult::word_windows`]):
    /// asked, and not decided during the search.
    fn pending_windows(&self, session: &SnippetSession) -> Option<crate::search::searcher::streamed_hits::HitFilter> {
        if session.word_windows && !self.decides_in_stream(session) {
            self.positions_filter(session)
        } else {
            None
        }
    }

    /// [`stream_result`](Self::stream_result) of a relevance-scored source for a host that
    /// reads at most `limit` hits (`SearchRequest::by_score`): the producer runs on to `limit`
    /// passed hits (no pause for the host: what it holds is bounded by `limit`), then ends and
    /// frees its source.
    fn stream_result_limited(
        &self,
        session: SnippetSession,
        source: crate::search::searcher::streamed_hits::Source,
        limit: usize,
    ) -> Result<SearchResult> {
        let filter = self.stream_filter(&session);
        let pending = self.pending_windows(&session);
        let mut r = SearchResult::streamed_shaped(&self.threads, session, source, filter, true, crate::search::searcher::streamed_hits::Shape { bounded: false, pause: false, limit: Some(limit) })?;
        r.pending_windows = pending;
        Ok(r)
    }
}

pub(crate) mod streamed_hits {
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
//! are decided (the first one small, for a fast first page): a catalog or
//! generation order streams straight from the query's scorers, one per
//! segment, merged by position ([`Source::Groups`]); a relevance order that
//! must score every hit collects first, then streams the decision. The
//! search's cancel token stops the producer at its next chunk.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};

/// The producer's end of the stream: free (runs ahead of the host) or
/// bounded (waits for the host to take the hits in).
#[derive(Clone)]
pub(crate) enum Tx {
    Free(Sender<Result<Batch>>),
    /// with the host's signal that it took a batch in ([`HitStream`])
    Bounded(SyncSender<Result<Batch>>, Arc<Wake>),
}

/// The host's signal to its waiting producer (a bounded stream's take, a
/// paused producer's demand): the host took a batch in (a poke), asked for
/// hits (`wanted`, the most asked for so far), dropped the search (`closed`),
/// or the search was cancelled (a poke, [`CancelToken::wake_on_cancel`]). Each bumps `events`;
/// the producer sleeps on the condvar until it changes: no polling.
#[derive(Default)]
pub(crate) struct Wake {
    state: std::sync::Mutex<WakeState>,
    cv: std::sync::Condvar,
}

#[derive(Default, Clone, Copy)]
struct WakeState {
    wanted: usize,
    events: u64,
    closed: bool,
}

impl Wake {
    fn state(&self) -> WakeState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, f: impl FnOnce(&mut WakeState)) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g);
        g.events += 1;
        drop(g);
        self.cv.notify_all();
    }

    /// The host asks for `hits` hits in all.
    fn ask(&self, hits: usize) {
        self.change(|s| s.wanted = s.wanted.max(hits));
    }

    /// Wakes the producer to look again: the host took a batch in, or the
    /// search was cancelled.
    pub(crate) fn poke(&self) {
        self.change(|_| {});
    }

    /// The host dropped the search: nobody takes or asks any more.
    fn close(&self) {
        self.change(|s| s.closed = true);
    }

    /// Sleeps until anything happened after the state whose `events` was `seen`.
    fn wait(&self, seen: u64) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while g.events == seen {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Tx {
    /// False once the receiving end is gone (the search dropped), or, for a
    /// bounded stream waiting for the host, once `cancel` is cancelled (a
    /// cancelled search the host still holds must not pin the producer and
    /// its index snapshot).
    pub(crate) fn send(&self, item: Result<Batch>, cancel: Option<&CancelToken>) -> bool {
        match self {
            Tx::Free(tx) => tx.send(item).is_ok(),
            Tx::Bounded(tx, wake) => {
                let mut item = item;
                loop {
                    let seen = wake.state();
                    match tx.try_send(item) {
                        Ok(()) => return true,
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return false,
                        Err(std::sync::mpsc::TrySendError::Full(back)) => {
                            if seen.closed || cancel.is_some_and(|t| t.is_cancelled()) {
                                return false;
                            }
                            item = back;
                            // woken when the host takes the batch in, drops the
                            // search or cancels it
                            wake.wait(seen.events);
                        }
                    }
                }
            }
        }
    }
}
use std::time::{Duration, Instant};

use crate::SnippetWindowLocator;
use tantivy::fastfield::AliveBitSet;
use tantivy::query::Scorer;
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED};

use std::sync::Arc;

use crate::search::_cross_line::{CrossIndex, CrossInput, CrossMatcher, CrossRule};
use crate::search::snippets::from_positions::{DocKey, PositionSource};
use crate::search::searcher::{CancelToken, OrderGroup, PlacedHit, PlacedSegmentCollector};
use crate::search::snippets::session::{decide_tokenized, HitWindows, Matcher, NegativeFilter, TermMaps};
use crate::{Error, Result};

/// Hits in the first chunk of a list already collected (its first places are
/// found together, `crate::search::order::LazyOrder`), doubling per chunk up to
/// [`LAST_CHUNK`].
pub(crate) const FIRST_CHUNK: usize = 1024;
/// A scan whose chunks cost nothing beside their candidates ([`Source::reads_in_parts`])
/// reads its first [`FIRST_CHUNK`] candidates in parts, this many first, then
/// doubling: a rare result reads most of the library for a thousand of them,
/// and the first page needs a few dozen.
const FIRST_PART: usize = 64;
/// A cross-line pass opens the postings of its ways' terms again in every
/// chunk: up to this many terms it still reads in parts (the terms one thread
/// takes, `PositionSource::occurrences`).
const PARTS_MAX_TERMS: usize = 64;
const LAST_CHUNK: usize = 65_536;

/// How a stream runs: `bounded` (the producer at most one batch ahead of the
/// host's takes: a source that may hold every line), `pause` (nothing more
/// while the host holds the hits it asked for, until it asks again past a met
/// request and the first [`FIRST_CHUNK`] candidates), `limit`
/// (it ends after this many hits: the host reads no more).
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub bounded: bool,
    pub pause: bool,
    pub limit: Option<usize>,
}

impl Default for Shape {
    fn default() -> Shape {
        Shape { bounded: false, pause: true, limit: None }
    }
}

/// One batch of decided hits: the hits, each one's `(line id, segment,
/// doc)`, and their relevance scores (relevance order only).
pub(crate) struct Batch {
    pub hits: Vec<PlacedHit>,
    pub docs: Vec<(u64, u32, DocId)>,
    pub scores: Option<Vec<Score>>,
    /// Each hit's word-level descriptor and its words
    /// (`SearchRequest::word_windows`), aligned with `hits`; None: not asked.
    pub windows: Option<HitWindows>,
}

impl Batch {
    fn truncate(&mut self, n: usize) {
        self.hits.truncate(n);
        self.docs.truncate(n);
        if let Some(s) = self.scores.as_mut() {
            s.truncate(n);
        }
        if let Some(w) = self.windows.as_mut() {
            w.truncate(n);
        }
    }
}

/// Where the producer takes its candidate hits from.
pub(crate) enum Source {
    /// A catalog-order scan of one segment (`ord`, its place in the
    /// searcher; its docs are sorted by position): the query's scorer, and the
    /// collector's filters (books, sections, resume bound).
    Scorer {
        child: PlacedSegmentCollector,
        scorer: Box<dyn Scorer>,
        alive: Option<AliveBitSet>,
        max_doc: DocId,
        ord: u32,
    },
    /// Several segments' scans merged into catalog order (by position; two
    /// lines on one position in the segments' order), each read a chunk at a
    /// time: nothing is collected ahead.
    Merge { parts: Vec<MergePart> },
    /// Hits already collected, in the requested order, or in any order with
    /// that order as a permutation sorted as far as it is read
    /// (`crate::search::order::LazyOrder`).
    Hits {
        hits: Vec<PlacedHit>,
        docs: Vec<(u64, u32, DocId)>,
        scores: Option<Vec<Score>>,
        at: usize,
        order: Option<crate::search::order::LazyOrder>,
    },
    /// An order made of whole groups of books, each group in catalog order (a catalog order: one
    /// group; a generation order: one generation's books, or a `mixed` band of small ones; a
    /// relevance order whose hits all score `score`: the base books, then the others): each group
    /// one scan of its doc ranges in every segment, the next group's scan built when the last one
    /// is spent.
    Groups {
        scan: Scan,
        groups: crate::search::searcher::OrderGroups,
        /// The generation order's ranks (`SearchRequest::book_generations`), sorting a mixed band.
        generations: Vec<(u64, u32)>,
        current: Option<Box<Source>>,
        /// `current` is a mixed band's sorted hits, its cross-line pairs among them.
        sorted: bool,
        score: Option<Score>,
        /// Cross-line matching: each chunk's cross-line pairs, decided with it.
        cross: Option<CrossRun>,
    },
    /// A first batch found ahead (a relevance order's first places, by a bounded scan), then
    /// the rest from a source built (`rest`) the first time a reader goes past it; that
    /// source starts past the first batch's places.
    Deferred {
        first: Option<Batch>,
        #[allow(clippy::type_complexity)]
        rest: Option<Box<dyn FnOnce(Option<&CancelToken>) -> Result<Source> + Send>>,
        inner: Option<Box<Source>>,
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

/// One segment's scan in a [`Source::Merge`].
pub(crate) struct MergePart {
    source: Source,
    buffered: std::collections::VecDeque<(PlacedHit, (u64, u32, DocId))>,
    spent: bool,
}

/// What the scans of a [`Source::Groups`] share, per segment of the search.
pub(crate) struct Scan {
    pub weight: Arc<dyn tantivy::query::Weight>,
    pub segments: Vec<SegmentReader>,
    pub collector: crate::search::searcher::PlacedCollector,
    /// The first doc read of each segment (a resumed search).
    pub starts: Vec<DocId>,
    /// The scorer the walks ran in, for the first group that reads the segment.
    pub first: Vec<Option<Box<dyn Scorer>>>,
}

impl Scan {
    /// The group's scan, in catalog order; a segment it has no doc in is not opened.
    fn group(&mut self, group: &OrderGroup) -> Result<Source> {
        let collector = crate::search::searcher::PlacedCollector { scope: group.scan.clone(), ..self.collector.clone() };
        let mut parts = Vec::new();
        for (ord, segment) in self.segments.iter().enumerate() {
            let ranges = group.ranges[ord].clone();
            if ranges.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            let child = tantivy::collector::Collector::for_segment(&collector, ord as u32, segment)?;
            let scorer = match self.first[ord].take() {
                Some(scorer) => scorer,
                None => crate::search::searcher::pool::search_pool().install(|| self.weight.scorer(segment, 1.0))?,
            };
            parts.push(Source::scan(child, scorer, segment, ord as u32, self.starts[ord], ranges));
        }
        if parts.len() == 1 {
            return Ok(parts.swap_remove(0));
        }
        let parts = parts.into_iter().map(|source| MergePart { source, buffered: Default::default(), spent: false }).collect();
        Ok(Source::Merge { parts })
    }
}

/// A mixed band read whole (`source`, its scan) and sorted by generation, then position.
fn sorted_band(mut source: Source, mut cross: Option<&mut CrossRun>, generations: &[(u64, u32)], cancel: Option<&CancelToken>) -> Result<Source> {
    let mut all: Vec<(PlacedHit, (u64, u32, DocId))> = Vec::new();
    loop {
        let (mut batch, spent) = source.next(LAST_CHUNK, cancel)?;
        if let Some(run) = cross.as_deref_mut() {
            batch = run.chunk(batch, spent, cancel)?;
        }
        all.extend(batch.hits.into_iter().zip(batch.docs));
        if spent {
            break;
        }
    }
    crate::search::order::sort_hits(&mut all, |h| &h.0, crate::ResultsOrder::Generation, generations);
    let (hits, docs) = all.into_iter().unzip();
    Ok(Source::Hits { hits, docs, scores: None, at: 0, order: None })
}

impl Source {
    pub(crate) fn scan(
        child: PlacedSegmentCollector,
        mut scorer: Box<dyn Scorer>,
        segment: &SegmentReader,
        ord: u32,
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
        Source::Scorer { child, scorer, alive, max_doc: if start >= max_doc && start > 0 { 0 } else { max_doc }, ord }
    }

    /// A [`Source::Groups`] over `groups`; `generations` ranks the books of the mixed ones, every
    /// hit scores `score` when given.
    pub(crate) fn groups(scan: Scan, groups: crate::search::searcher::OrderGroups, generations: Vec<(u64, u32)>, score: Option<Score>) -> Source {
        Source::Groups { scan, groups, generations, current: None, sorted: false, score, cross: None }
    }

    /// Whether the first chunk is worth reading in parts ([`FIRST_PART`]): a scan (a list
    /// already collected has nothing left to read) with no costly pass over each chunk.
    fn reads_in_parts(&self) -> bool {
        match self {
            Source::Groups { cross, .. } => cross.as_ref().is_none_or(CrossRun::reads_in_parts),
            Source::Scorer { .. } | Source::Merge { .. } => true,
            Source::Hits { .. } | Source::Deferred { .. } => false,
        }
    }

    /// Up to `chunk` candidates (whole), and whether the source is spent.
    pub(crate) fn next(&mut self, chunk: usize, cancel: Option<&CancelToken>) -> Result<(Batch, bool)> {
        match self {
            Source::Groups { scan, groups, generations, current, sorted, score, cross } => loop {
                if current.is_none() {
                    let Some(group) = groups.pop_front() else {
                        let scores = score.map(|_| Vec::new());
                        return Ok((Batch { hits: Vec::new(), docs: Vec::new(), scores, windows: None }, true));
                    };
                    let mut source = scan.group(&group)?;
                    if let Some(run) = cross.as_mut() {
                        run.enter(&group);
                    }
                    if group.mixed {
                        source = sorted_band(source, cross.as_mut(), generations, cancel)?;
                    }
                    *sorted = group.mixed;
                    *current = Some(Box::new(source));
                }
                let Some(source) = current.as_mut() else { continue };
                let (mut batch, spent) = source.next(chunk, cancel)?;
                if let Some(run) = cross.as_mut().filter(|_| !*sorted) {
                    batch = run.chunk(batch, spent, cancel)?;
                }
                if spent {
                    *current = None;
                }
                let done = spent && groups.is_empty();
                if let Some(s) = *score {
                    batch.scores = Some(vec![s; batch.hits.len()]);
                }
                if !batch.hits.is_empty() || done {
                    return Ok((batch, done));
                }
            },
            Source::Deferred { first, rest, inner } => {
                if let Some(batch) = first.take() {
                    return Ok((batch, false));
                }
                if inner.is_none() {
                    let Some(rest) = rest.take() else {
                        return Ok((Batch { hits: Vec::new(), docs: Vec::new(), scores: Some(Vec::new()), windows: None }, true));
                    };
                    *inner = Some(Box::new(rest(cancel)?));
                }
                match inner.as_mut() {
                    Some(source) => source.next(chunk, cancel),
                    None => Ok((Batch { hits: Vec::new(), docs: Vec::new(), scores: Some(Vec::new()), windows: None }, true)),
                }
            }
            Source::Scorer { child, scorer, alive, max_doc, ord } => {
                let doc = if *max_doc == 0 {
                    TERMINATED
                } else {
                    crate::search::searcher::drain_alive(scorer.as_mut(), alive.as_ref(), cancel, |doc, alive| {
                        if child.full(chunk, doc) {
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
                let (hits, docs) = child.drain();
                // docs are kept only when asked (positions, scores): none otherwise
                let docs: Vec<(u64, u32, DocId)> = if docs.len() == hits.len() {
                    hits.iter().zip(docs).map(|(h, d)| (h.line_id, *ord, d)).collect()
                } else {
                    hits.iter().map(|h| (h.line_id, *ord, 0)).collect()
                };
                Ok((Batch { hits, docs, scores: None, windows: None }, doc == TERMINATED))
            }
            Source::Merge { parts } => {
                let mut hits: Vec<PlacedHit> = Vec::new();
                let mut docs = Vec::new();
                loop {
                    // every part not spent has a hit at hand: the smallest
                    // position goes next
                    for part in parts.iter_mut() {
                        while part.buffered.is_empty() && !part.spent {
                            let (batch, done) = part.source.next(chunk, cancel)?;
                            part.spent = done;
                            part.buffered.extend(batch.hits.into_iter().zip(batch.docs));
                        }
                    }
                    let head = |(i, p): (usize, &MergePart)| p.buffered.front().map(|(h, _)| (h.position, i));
                    let Some((_, i)) = parts.iter().enumerate().filter_map(head).min() else { break };
                    // its hits up to the next part's go together
                    let bound = parts.iter().enumerate().filter(|&(j, _)| j != i).filter_map(head).min();
                    let part = &mut parts[i];
                    // (lines on one position stay in one chunk: the cross-line pass
                    // decides a chunk's positions together)
                    let full = |hits: &[PlacedHit], next: &PlacedHit| {
                        hits.len() >= chunk && hits.last().is_some_and(|h| h.position != next.position)
                    };
                    if part.buffered.front().is_some_and(|(h, _)| full(&hits, h)) {
                        break;
                    }
                    while part.buffered.front().is_some_and(|(h, _)| bound.is_none_or(|b| (h.position, i) < b) && !full(&hits, h)) {
                        let Some((hit, doc)) = part.buffered.pop_front() else { break };
                        hits.push(hit);
                        docs.push(doc);
                    }
                }
                let done = parts.iter().all(|p| p.spent && p.buffered.is_empty());
                Ok((Batch { hits, docs, scores: None, windows: None }, done))
            }
            Source::Hits { hits, docs, scores, at, order } => {
                let end = (*at + chunk).min(hits.len());
                let batch = match order {
                    None => Batch {
                        hits: hits[*at..end].to_vec(),
                        docs: docs[*at..end].to_vec(),
                        scores: scores.as_ref().map(|s| s[*at..end].to_vec()),
                        windows: None,
                    },
                    Some(order) => {
                        debug_assert_eq!(order.len(), hits.len());
                        let places = order.places(*at, end, hits)?;
                        let batch_scores = match scores.as_ref() {
                            Some(s) => Some(places.iter().map(|&i| s[i as usize]).collect()),
                            None => None,
                        };
                        let batch = Batch {
                            hits: places.iter().map(|&i| hits[i as usize].clone()).collect(),
                            docs: places.iter().map(|&i| docs[i as usize]).collect(),
                            scores: batch_scores,
                            windows: None,
                        };
                        Batch { scores: batch.scores.or_else(|| order.scores(*at, end)), ..batch }
                    }
                };
                *at = end;
                let spent = end == hits.len();
                // in the order collected: the half handed over is let go, so a
                // result read whole is not held twice (here and in the
                // receiving result; issue #55 item 54); a moved half costs its
                // copy once, n / 2 + n / 4 + ... in all
                if order.is_none() && !spent && *at >= RELEASE_MIN_HITS && *at * 2 >= hits.len() {
                    *hits = hits.split_off(*at);
                    *docs = docs.split_off(*at);
                    if let Some(s) = scores.as_mut() {
                        *s = s.split_off(*at);
                    }
                    *at = 0;
                }
                Ok((batch, spent))
            }
        }
    }
}

/// A collected list lets its handed-over half go once that half holds at
/// least this many hits (see `Source::Hits`).
const RELEASE_MIN_HITS: usize = 64 * 1024;

/// A streamed cross-line search's pass (see `crate::search::_cross_line`): the
/// lines `L` of each chunk, from the one before (`lo`) to the chunk's last
/// in-line hit, are decided with the chunk; `L + 1` may be the next chunk's
/// first line (read from the index, not from the chunk).
pub(crate) struct CrossRun {
    pub ix: CrossIndex,
    pub searcher: tantivy::Searcher,
    /// Each way of matching: its slots' terms, its matcher, its rule.
    pub ways: Vec<(Vec<Vec<String>>, Matcher, CrossRule)>,
    /// The books (within the request's scope) and doc ranges of the group read now
    /// ([`CrossRun::enter`]).
    pub books: Option<Arc<crate::search::searcher::HitScope>>,
    pub ranges: crate::search::searcher::SegmentRanges,
    pub negative: Option<Box<dyn tantivy::query::Weight>>,
    pub drop_sections: Option<Arc<crate::search::_same_section::SectionSet>>,
    pub marked: Option<tantivy::schema::Field>,
    pub inline_exact: bool,
    pub columns: crate::search::_cross_line::CrossColumns,
    /// The first line `L` of the search (after the resume position).
    pub from: u64,
    /// The first line `L` of the group not decided yet.
    pub lo: u64,
}

impl CrossRun {
    /// Starts a group of the search's order: its lines from the first on.
    fn enter(&mut self, group: &OrderGroup) {
        self.lo = self.from;
        self.books = group.books.clone();
        self.ranges = group.ranges.clone();
        self.columns.restart();
    }

    /// Whether the pass opens few postings per chunk ([`PARTS_MAX_TERMS`]; a negative
    /// query's scorer, built again for every chunk, may open any number).
    fn reads_in_parts(&self) -> bool {
        let terms: usize = self.ways.iter().flat_map(|(slots, _, _)| slots).map(Vec::len).sum();
        self.negative.is_none() && terms <= PARTS_MAX_TERMS
    }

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
        let out = crate::search::_cross_line::find(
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
                docs: Some(&self.ranges),
            },
            Some(&mut self.columns),
        )?;
        if crate::engine_timing() {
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
            if let Some(&next) = out.inline_next.get(&(h.position, h.line_id)) {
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
        Ok(Batch { hits, docs, scores: None, windows: None })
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
    /// Whether each of `docs` passes, from its positions alone, and (with
    /// `windows`) each one's word-level descriptor and words, from the same
    /// read (none for a cross-line pair or a doc that does not pass).
    pub(crate) fn passes(&mut self, docs: &[(u64, u32, DocId)], crossing: &[bool]) -> Result<(Vec<bool>, HitWindows)> {
        // a cross-line pair's positions are read only for a text-level
        // negative (the cross-line pass applied the query-level ones)
        let cross_negatives = self.negative.iter().any(|n| !n.required);
        let keys: Vec<Option<DocKey>> =
            docs.iter().zip(crossing).map(|(&(_, s, d), &c)| (!c || cross_negatives).then_some((s, d))).collect();
        let occurrences = self.source.occurrences(&keys)?;
        let marked = match self.marked {
            Some(field) => Some(self.source.marked_docs(field, &keys)?),
            None => None,
        };
        let maps = TermMaps { matchers: &self.source.matcher_maps, negatives: &self.source.negative_maps };
        let mut out = Vec::with_capacity(docs.len());
        let mut kept = HitWindows::default();
        for (i, o) in occurrences.iter().enumerate() {
            if crossing[i] {
                kept.push_none(usize::from(self.windows));
                // a cross-line pair the cross-line pass already decided on
                // the joined positions (`next_line_id`): it passes across,
                // unless a text-level negative (a distance / order rule
                // checked on the words) drops its line
                if cross_negatives {
                    self.locator.tokenize_occurrences(o);
                    let line_marked = marked.as_ref().is_none_or(|m| m[i]);
                    if crate::search::snippets::session::excluded_tokenized(&self.negative, &mut self.locator, line_marked, maps) {
                        out.push(false);
                        continue;
                    }
                }
                out.push(true);
                continue;
            }
            self.locator.tokenize_occurrences(o);
            let line_marked = marked.as_ref().is_none_or(|m| m[i]);
            let decided = decide_tokenized(&self.matchers, &self.negative, &mut self.locator, line_marked, maps);
            out.push(decided.is_some());
            if self.windows {
                match decided {
                    Some(w) if w.is_some() => kept.push(w, self.locator.last_window_terms()),
                    _ => kept.push_none(1),
                }
            }
        }
        Ok((out, kept))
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
    tx: Tx,
    demand: &Wake,
    shape: Shape,
) {
    let timing = crate::engine_timing();
    let t = Instant::now();
    // a filter opens every matched term's postings for each chunk: one first chunk then
    let mut chunk = if filter.is_none() && source.reads_in_parts() { FIRST_PART } else { FIRST_CHUNK };
    // the candidates asked of the source so far
    let mut asked = 0usize;
    let (mut candidates, mut kept) = (0usize, 0usize);
    let mut pausing = shape.pause;
    loop {
        let step = (|| -> Result<(Batch, bool)> {
            CancelToken::check(cancel.as_ref())?;
            let (mut batch, done) = source.next(chunk, cancel.as_ref())?;
            candidates += batch.hits.len();
            if let Some(f) = filter.as_mut().filter(|_| !batch.hits.is_empty()) {
                let crossing: Vec<bool> = batch.hits.iter().map(|h| h.next_line_id.is_some()).collect();
                let (pass, windows) = f.passes(&batch.docs, &crossing)?;
                let mut keep = pass.iter();
                batch.hits.retain(|_| *keep.next().unwrap());
                let mut keep = pass.iter();
                batch.docs.retain(|_| *keep.next().unwrap());
                if let Some(s) = batch.scores.as_mut() {
                    let mut keep = pass.iter();
                    s.retain(|_| *keep.next().unwrap());
                }
                if f.windows {
                    let all = pass.iter().all(|&p| p);
                    batch.windows = Some(if all { windows } else { windows.pick((0..pass.len()).filter(|&i| pass[i])) });
                }
            }
            let mut done = done;
            if let Some(limit) = shape.limit {
                // the host reads no more than `limit`: the rest are not decided
                let room = limit.saturating_sub(kept);
                if batch.hits.len() >= room {
                    batch.truncate(room);
                    done = true;
                }
            }
            kept += batch.hits.len();
            Ok((batch, done))
        })();
        match step {
            Ok((batch, done)) => {
                if !tx.send(Ok(batch), cancel.as_ref()) || done {
                    break;
                }
                // the host holds the hits it asked for: nothing more until it
                // asks for more, so its page (texts, snippets, locate on the
                // search pool) does not share the cores with the next chunks
                // (a relevance order's full sort). Past the first chunk's
                // candidates, an ask after one that was met reads the rest
                // without a pause (the ask for one hit is the search's own,
                // `LineIndex::search_streaming`, not the host's page)
                asked += chunk;
                let wanted = demand.state().wanted;
                if pausing && kept >= wanted {
                    if !wait_for_demand(demand, kept, cancel.as_ref()) {
                        break;
                    }
                    pausing = asked < FIRST_CHUNK || wanted <= 1;
                }
            }
            Err(e) => {
                // a cancelled producer that cannot deliver its error just ends:
                // the host's pull reads the cancel from the token
                tx.send(Err(e), cancel.as_ref());
                break;
            }
        }
        chunk = if asked >= FIRST_CHUNK {
            (chunk.max(FIRST_CHUNK) * 2).min(LAST_CHUNK)
        } else if asked + chunk * 4 > FIRST_CHUNK {
            FIRST_CHUNK - asked // the last part takes the rest
        } else {
            chunk * 2
        };
    }
    if timing {
        eprintln!(
            "  [timing] stream: {candidates} candidates, {kept} hits, {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
}

/// Waits until the host asks for more than the `kept` hits it was sent: false
/// when the search is cancelled or dropped meanwhile (the producer ends).
fn wait_for_demand(demand: &Wake, kept: usize, cancel: Option<&CancelToken>) -> bool {
    loop {
        let st = demand.state();
        if st.closed || cancel.is_some_and(|c| c.is_cancelled()) {
            return false;
        }
        if st.wanted > kept {
            return true;
        }
        demand.wait(st.events);
    }
}

/// The receiving end, held by the search result.
pub(crate) struct HitStream {
    pub rx: Receiver<Result<Batch>>,
    /// bounded: tells the producer a batch was taken
    pub wake: Option<Arc<Wake>>,
    /// tells the producer how many hits the host asked for (a blocking receive):
    /// it pauses while the host holds them ([`Shape`])
    pub demand: Arc<Wake>,
    /// the producer's token (cancelled by the search's token or the index's
    /// `close_wait`): a stream that ends without its error reads as cancelled
    pub stop: crate::search::searcher::CancelToken,
    /// Pulls for no hits that found nothing new since the last batch was taken
    /// ([`HitStream::found_nothing`]).
    pub idle: u32,
}

impl Drop for HitStream {
    fn drop(&mut self) {
        // a producer waiting for this host ends now
        if let Some(w) = &self.wake {
            w.close();
        }
        self.demand.close();
    }
}

impl HitStream {
    fn took(&mut self) {
        self.idle = 0;
        if let Some(w) = &self.wake {
            w.poke();
        }
    }

    /// A batch already arrived, if any (the producer is told it was taken).
    pub(crate) fn try_recv(&mut self) -> std::result::Result<Result<Batch>, std::sync::mpsc::TryRecvError> {
        let got = self.rx.try_recv();
        if got.is_ok() {
            self.took();
        }
        got
    }

    /// A pull that asked for no hits (`pull(0, 0)`) found nothing new. The second
    /// in a row is a host polling until the search completes: it asks for every
    /// hit (one is a binding's own call, right after the search or after a
    /// count). A pull for hits already in is a page being read: not counted.
    pub(crate) fn found_nothing(&mut self) {
        self.idle += 1;
        if self.idle == 2 {
            self.demand.ask(usize::MAX);
        }
    }

    /// The next batch, the host asking for `min_hits` in all: Ok(Some) a batch,
    /// Ok(None) the stream is complete, Err(None) the wait timed out.
    pub(crate) fn recv(&mut self, min_hits: usize, deadline: Option<Instant>) -> std::result::Result<Option<Batch>, Option<Error>> {
        self.demand.ask(min_hits);
        let got = match deadline {
            None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(d) => self.rx.recv_timeout(d.saturating_duration_since(Instant::now()).max(Duration::ZERO)),
        };
        if got.is_ok() {
            self.took();
        }
        match got {
            Ok(Ok(batch)) => Ok(Some(batch)),
            Ok(Err(e)) => Err(Some(e)),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(RecvTimeoutError::Timeout) => Err(None),
        }
    }
}
}

pub mod pool {
//! The search's worker threads: one pool, one thread per core at normal priority, built lazily
//! on first use, for a search batch's text work (snippet locating and count validation, positions
//! reads). A batch goes parallel only when its texts reach [`PARALLEL_MIN_BYTES`]; below that it
//! runs on the caller's thread (issue #24).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
/// The host's thread limit ([`set_search_threads`]); 0 = one per core.
static LIMIT: AtomicUsize = AtomicUsize::new(0);

fn pool_threads(limit: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if limit == 0 { cores } else { limit.min(cores) }
}

/// Limits the search pool to `threads` threads (0 = one per core, the
/// default; more than the cores = the cores), e.g. on a phone. Process-wide;
/// the pool is built at the first search, so the limit must be set before
/// it: once built, true only when it already has that many threads.
pub fn set_search_threads(threads: usize) -> bool {
    LIMIT.store(threads, Ordering::SeqCst);
    POOL.get().is_none_or(|p| p.current_num_threads() == pool_threads(threads))
}

/// The normal-priority pool for a search batch's parallel text work: the
/// threads stay alive between calls, so a batch pays no thread spawn.
pub fn search_pool() -> &'static rayon::ThreadPool {
    POOL.get_or_init(|| {
        let threads = pool_threads(LIMIT.load(Ordering::SeqCst));
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("seforim-search-{i}"))
            .build()
            .expect("the search pool's threads could not be spawned")
    })
}

/// A locate / count batch (snippet window, distance and count validation)
/// whose texts hold fewer bytes than this runs sequentially on the caller's
/// thread; from here on it is split across [`search_pool`].
///
/// Measured (issue #24, `dev/micro-benchmarks/search_pool.rs`, 8 cores, best of 2x10
/// alternated, sequential vs pool): the pool loses below ~12 KB (16 short
/// lines, 1.5 KB: 0.026 vs 0.119 ms; 6 KB: 0.070 vs 0.131 ms; 12 KB: 0.129
/// vs 0.150 ms), wins from ~24 KB (0.259 vs 0.192 ms) and clearly from ~35 KB
/// (long lines: 0.255 vs 0.183 ms; 47 KB: 0.478 vs 0.301 ms), ~3x on big
/// batches (4,096 long lines: 32.6 vs 11.0 ms).
pub const PARALLEL_MIN_BYTES: usize = 32 * 1024;

/// True when a batch of `bytes` text bytes is worth the pool (`min`: the
/// path's cut-off).
pub(crate) fn parallel(bytes: usize, min: usize) -> bool {
    bytes >= min && search_pool().current_num_threads() > 1
}
}

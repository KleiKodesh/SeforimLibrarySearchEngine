//! Cross-line matching (Otzaria's `cross_line.rs`, issue #1703): a match
//! that starts at the end of line `L` and ends at the start of line `L + 1`
//! of the same book. An engine option (`cross_line`) for every search type
//! (ordered and any order, FtsLib's distance, words anywhere, partial
//! matching, phrase alternatives, several user-regex words); at most one line
//! break; a hit is reported on `L` with the next line's id attached.
//!
//! The two lines are one virtual line of their CONTENT words (Otzaria's
//! `content_range`: a leading enumerator such as `(x)` of `L + 1` and a
//! trailing one such as `{x}` or `(49)` of `L` are skipped): `L`'s positions
//! up to its last content word, then `L + 1`'s from its first content word,
//! right after it (`line_first` / `line_last`, small fast fields written at
//! indexing by the scanner that numbers the positions). The rule of the
//! search must hold on the joined positions with a matched word on each line.
//! Lines carrying the host's no-cross flag (headings, Otzaria's rule) take
//! part in no cross-line match, into or out of them.
//!
//! How (per way of matching: the main query, each phrase alternative):
//!
//! 1. Candidates as an ordinary intersection, per segment: line `L + 1` is
//!    doc `d + 1` of `L`'s segment (docs are written in line order), so a
//!    pair is a doc `d` holding the `L` side's slots while doc `d + 1`
//!    holds the `L + 1` side's. Each slot's postings (the terms its walk
//!    already matched, as a [`DocUnion`]) are a tantivy docset on `L`, and
//!    shifted one doc down on `L + 1`; tantivy's intersection
//!    (`intersect_scorers`: leapfrog, driven by the rarest) runs over them:
//!    in order slot 0 on `L`, the last slot on `L + 1`, every other slot on
//!    either; in any order every slot on either. At least `min` of `k`
//!    slots: the union of the `k - min + 1` rarest slots (one of them is in
//!    every pair), the others asked at each candidate. A common word beside
//!    a rare one is only sought where the rare one is, as in an in-line
//!    phrase.
//! 2. At each candidate the slots' postings sit on `d` and `d + 1`: `d + 1`
//!    must be alive at the next position; each slot counts on `L` / on
//!    `L + 1` (when the pairs are decided on positions and the rule bounds
//!    a crossing match's span, only with a word that near the break: the
//!    postings' positions), then the rule: in order a split `s` with slots
//!    `0..s` on `L` and `s..` on `L + 1`; in any order every slot (or
//!    `min`) on either line with a slot on each. A line whose next line is
//!    not its next doc (a deleted next doc, a segment's last doc, lines of
//!    one book in several segments) is a boundary line: its next line is
//!    found by position and its pair decided the same way. A streamed
//!    search keeps the docsets from chunk to chunk.
//! 3. Line checks: `L + 1` alive in the same book, no flag on either line,
//!    the book filter and the negative query on `L` (Otzaria applies its
//!    filters to the attributed line).
//! 4. The in-line hit wins: a line already found in-line is not a
//!    cross-line hit (when the in-line hits are exact; otherwise the host's
//!    text check tries the line alone first).
//! 5. Exact check: words anywhere (and partial matching) are exact from the
//!    slots' lines when no edge enumerator sits at the break. On an index with
//!    positions every other pair (Otzaria's proximity, per-pair gaps,
//!    phrases, FtsLib's distance / order, a cover across an enumerator) is
//!    decided on the postings' positions of both lines by the way of
//!    matching's own matcher (issue #21); without positions the host's
//!    texts are checked by the locator over the joined text (like the
//!    in-line rule).
//!
//! One pass: steps 1-5 above. A test checks its pairs against a
//! brute-force text reference (every line pair located on its texts), on
//! one to five segments, an updated line and a build on three threads.

use std::collections::{HashMap, HashSet};
use std::sync::{atomic::AtomicU64, Arc};

use crate::{MatchedTerm, PreparedQueryGroups, Proximity, SlotTerms, SnippetWindowLocator};
use tantivy::columnar::Column;
use tantivy::query::Weight;
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, Searcher, SegmentReader, TERMINATED};

use crate::index::lines::{LineIndex, PerSegment, LINE_FLAG_LEADING_MARKER, LINE_FLAG_NO_CROSS, LINE_FLAG_TRAILING_MARKER};
use crate::search::snippets::from_positions::{marked_postings, DocKey, PositionSource, NONE};
use crate::search::searcher::{CancelToken, PlacedHit};
use crate::search::_doc_union::DocUnion;
use crate::search::_same_section::SectionColumns;
use crate::{Error, Result};

/// The rule a way of matching applies across the break.
#[derive(Debug, Clone)]
pub(crate) enum CrossRule {
    /// Otzaria's proximity (ordered gaps, or an any-order window): exact on
    /// positions, checked on the texts without them.
    Proximity(Proximity),
    /// Words anywhere in the two lines, `min` of the slots (all of them, or
    /// partial matching): exact from the slots' lines.
    Cover { min: usize },
    /// FtsLib's word distance / order: checked on the texts.
    Text { ordered: bool },
}

/// One way of matching: its slots' matched terms, the prepared map built
/// from them (marks and ordinals) and its rule.
pub(crate) struct CrossMatcher<'a> {
    pub terms: &'a [SlotTerms],
    pub prepared: &'a PreparedQueryGroups,
    pub rule: CrossRule,
    /// The session's matcher for this way of matching: on an index with
    /// positions it decides each pair on the joined positions, with the
    /// same rules the locator applies to the joined texts.
    pub matcher: &'a crate::search::snippets::session::Matcher,
}

/// What the cross-line pass needs from the search.
pub(crate) struct CrossInput<'a> {
    pub matchers: Vec<CrossMatcher<'a>>,
    /// The in-line hits, and whether every one of them is exact (no text
    /// check left).
    pub inline: &'a [PlacedHit],
    pub inline_exact: bool,
    pub books: Option<&'a crate::search::searcher::HitScope>,
    /// The query-level negative query (lines it finds are dropped).
    pub negative: Option<&'a dyn Weight>,
    /// Sections the negative query's section scope dropped.
    pub drop_sections: Option<&'a crate::search::_same_section::SectionSet>,
    /// A vocalized search: only lines carrying the `marked` flag take part.
    pub marked: Option<tantivy::schema::Field>,
    pub cancel: Option<&'a CancelToken>,
    /// Only the lines `L` in `[lo, hi)` (a streamed search's chunk: every
    /// segment's doc order is the position order); None: every line.
    pub range: Option<(u64, u64)>,
    /// Per segment the doc ranges holding every line `L` that `books` admits
    /// (sorted, disjoint): the candidates outside them are jumped over. None:
    /// not known, every line is checked.
    pub docs: Option<&'a crate::search::searcher::SegmentRanges>,
}

/// What the cross-line pass needs from the index (owned, so a streaming
/// producer can carry it).
pub(crate) struct CrossIndex {
    pub text: tantivy::schema::Field,
    pub line_id: tantivy::schema::Field,
    /// Every field handle of the index (placement and scope columns).
    pub fields: crate::index::lines::LineFields,
    pub first: tantivy::schema::Field,
    pub last: tantivy::schema::Field,
    pub flags: tantivy::schema::Field,
    pub positions: bool,
    /// Every pair decided on the positions (see `find`).
    pub decide: bool,
    /// The index's kept boundary docs.
    pub boundary: Arc<BoundaryDocs>,
}

impl CrossIndex {
    pub(crate) fn of(index: &LineIndex) -> Result<CrossIndex> {
        let (Some(first), Some(last), Some(flags)) =
            (index.fields.line_first, index.fields.line_last, index.fields.line_flags)
        else {
            return Err(Error::Unsupported(
                "cross-line matching needs an index built with per-line data (content edges, line flags): rebuild the index"
                    .into(),
            ));
        };
        // An index with positions decides every pair on the joined positions
        // (issue #21): FtsLib's distance / order and a cover across an edge
        // enumerator too, not only Otzaria's proximity.
        let paths = index.search_paths();
        let decide = index.options.positions && paths.decide_by_positions;
        Ok(CrossIndex {
            text: index.fields.text,
            line_id: index.fields.line_id,
            fields: index.fields,
            first,
            last,
            flags,
            positions: index.options.positions,
            decide,
            boundary: index.boundary_docs.clone(),
        })
    }
}

/// The cross-line pass's result.
#[derive(Default)]
pub(crate) struct CrossOutput {
    /// New hits (lines not found in-line), each with its next line's id,
    /// and its (segment ordinal, doc).
    pub hits: Vec<(PlacedHit, (u32, DocId))>,
    /// In-line hits still to be checked on the text that may also continue
    /// onto the next line: (position, line id) -> next line id.
    pub inline_next: HashMap<(u64, u64), u64>,
    /// Some cross-line hits are candidates the texts must confirm.
    pub needs_text: bool,
}

/// One segment's per-line columns.
struct LineColumns {
    position: Column<u64>,
    line_id: Column<u64>,
    book_id: Column<u64>,
    /// Position + 1 of the first / last content word (0: none).
    first: Column<u64>,
    last: Column<u64>,
    flags: Column<u64>,
    sections: Option<SectionColumns>,
}

/// A candidate pair: `L` and `L + 1` as (position, segment, doc).
#[derive(Clone, Copy)]
struct Pair {
    position: u64,
    left: (u32, DocId),
    right: (u32, DocId),
}

/// Every segment's per-line columns, opened once per search (opening them
/// costs 10-20 ms on the full library: a streamed search keeps them for
/// all its chunks).
pub(crate) struct CrossColumns {
    columns: Vec<LineColumns>,
    max_position: u64,
    /// Each way of matching's state, kept from one chunk of a streamed
    /// search to the next ([`Way`]).
    ways: Vec<Option<Way>>,
    /// The lines whose next line is not their segment's next doc
    /// ([`boundary_lines`]), found at the first pass that needs them.
    boundary: Option<Boundary>,
}

impl CrossColumns {
    /// `sections`: the negative query's section scope needs them.
    pub(crate) fn open(ix: &CrossIndex, searcher: &Searcher, sections: bool) -> Result<CrossColumns> {
        let field_name = |f| searcher.schema().get_field_name(f).to_string();
        let (first_name, last_name, flags_name) = (field_name(ix.first), field_name(ix.last), field_name(ix.flags));
        let segments = searcher.segment_readers();
        let mut columns = Vec::with_capacity(segments.len());
        let mut max_position = 0u64;
        for segment in segments {
            let ff = segment.fast_fields();
            let position = crate::index::lines::fast_u64(segment, ix.fields.position)?;
            max_position = max_position.max(position.max_value());
            columns.push(LineColumns {
                position,
                line_id: crate::index::lines::fast_u64(segment, ix.fields.line_id)?,
                book_id: crate::index::lines::fast_u64(segment, ix.fields.book_id)?,
                first: ff.u64(&first_name)?,
                last: ff.u64(&last_name)?,
                flags: ff.u64(&flags_name)?,
                sections: if sections { Some(SectionColumns::open(segment, ix.fields.section_id)?) } else { None },
            });
        }
        Ok(CrossColumns { columns, max_position, ways: Vec::new(), boundary: None })
    }

    /// The last position of the index.
    pub(crate) fn max_position(&self) -> u64 {
        self.max_position
    }

    /// The next pass may go back to an earlier line: the docsets, which only
    /// move forward, are opened again (the position readers are kept).
    pub(crate) fn restart(&mut self) {
        for way in self.ways.iter_mut().flatten() {
            way.end = u64::MAX;
        }
    }
}

/// The cross-line pass (see the module docs). `opened`: the columns
/// already opened for this searcher (None: opened here).
pub(crate) fn find(
    ix: &CrossIndex,
    searcher: &Searcher,
    input: &CrossInput<'_>,
    opened: Option<&mut CrossColumns>,
) -> Result<CrossOutput> {
    let mut own;
    let cols = match opened {
        Some(c) => c,
        None => {
            own = CrossColumns::open(ix, searcher, input.drop_sections.is_some())?;
            &mut own
        }
    };
    let CrossColumns { columns, max_position, ways, boundary } = cols;
    let (columns, max_position) = (&columns[..], *max_position);
    // bits over the positions base..=end (the lines L and L + 1 in range)
    let (base, end) = match input.range {
        Some((lo, hi)) => (lo, hi),
        None => (0, max_position + 1),
    };
    // (two books' lines may share a position until a repack: the id tells them apart)
    let inline: HashSet<(u64, u64)> = input.inline.iter().map(|h| (h.position, h.line_id)).collect();
    let pass = Pass { ix, searcher, columns, base, end, inline: &inline, input };
    let found = slots_found(&pass, ways, boundary)?;

    let mut out = CrossOutput::default();
    for (exact, pair) in found.into_values() {
        let position = pair.position;
        let left = &columns[pair.left.0 as usize];
        let line_id = left.line_id.first(pair.left.1).unwrap_or(0);
        let next_line = columns[pair.right.0 as usize].line_id.first(pair.right.1).unwrap_or(0);
        if inline.contains(&(position, line_id)) {
            // the text check tries the line alone first (in-line wins)
            out.inline_next.insert((position, line_id), next_line);
            continue;
        }
        out.needs_text |= !exact;
        out.hits.push((
            PlacedHit {
                position,
                line_id,
                book_id: left.book_id.first(pair.left.1).unwrap_or(0),
                next_line_id: Some(next_line),
            },
            pair.left,
        ));
    }
    out.hits.sort_unstable_by_key(|(hit, key)| (hit.position, *key));
    Ok(out)
}

/// One cross-line pass's shared inputs.
struct Pass<'a, 'b> {
    ix: &'a CrossIndex,
    searcher: &'a Searcher,
    columns: &'a [LineColumns],
    /// The positions `base..=end` (the lines L and L + 1 in range).
    base: u64,
    end: u64,
    /// The in-line hits: (position, line id).
    inline: &'a HashSet<(u64, u64)>,
    input: &'a CrossInput<'b>,
}

/// Per line L (its segment, doc): (exact, the pair), over every way of matching.
type Found = HashMap<(u32, DocId), (bool, Pair)>;

/// Applies a way of matching's rule to its candidate pairs:
/// `verify` decides pairs on their joined positions.
fn apply_rule(
    found: &mut Found,
    m: &CrossMatcher<'_>,
    pairs: Vec<Pair>,
    ix: &CrossIndex,
    columns: &[LineColumns],
    mut verify: impl FnMut(&[Pair]) -> Result<Vec<Pair>>,
) -> Result<()> {
    match &m.rule {
        // exact from the slots' lines unless an edge enumerator sits at the
        // break: its word may be the slot's only occurrence there
        CrossRule::Cover { .. } if ix.decide => {
            let (plain, edged): (Vec<Pair>, Vec<Pair>) = pairs.into_iter().partition(|p| plain_break(columns, p));
            mark(found, plain.into_iter().map(|p| (p, true)));
            let passed = verify(&edged)?;
            mark(found, passed.into_iter().map(|p| (p, true)));
        }
        CrossRule::Cover { .. } => mark(found, pairs.into_iter().map(|p| (p, plain_break(columns, &p)))),
        CrossRule::Proximity(_) if ix.positions => {
            let passed = verify(&pairs)?;
            mark(found, passed.into_iter().map(|p| (p, true)));
        }
        CrossRule::Text { .. } if ix.decide => {
            let passed = verify(&pairs)?;
            mark(found, passed.into_iter().map(|p| (p, true)));
        }
        _ => mark(found, pairs.into_iter().map(|p| (p, false))),
    }
    Ok(())
}

/// The cross-line pass proper: per way of matching, per segment, tantivy's
/// intersection over each slot's postings on `L` and its postings on
/// `L + 1` shifted one doc down ([`Way`]), the lines whose next line is
/// not the next doc checked on their own ([`boundary_pairs`]), then the
/// pairs' positions read again.
fn slots_found(pass: &Pass<'_, '_>, ways: &mut Vec<Option<Way>>, boundary: &mut Option<Boundary>) -> Result<Found> {
    let (ix, searcher, columns, input) = (pass.ix, pass.searcher, pass.columns, pass.input);
    let mut locator = SnippetWindowLocator::new(0);
    locator.set_word_span(true);
    locator.set_window_terms(false);
    let mut found = Found::new();
    if ways.len() < input.matchers.len() {
        ways.resize_with(input.matchers.len(), || None);
    }
    for (i, m) in input.matchers.iter().enumerate() {
        let k = m.terms.len();
        if k < 2 {
            continue; // one slot never crosses a line
        }
        let ordered = matches!(m.rule, CrossRule::Proximity(Proximity::Ordered { .. }) | CrossRule::Text { ordered: true });
        let min = match &m.rule {
            CrossRule::Cover { min } => (*min).min(k),
            _ => k,
        };
        if min < 2 {
            continue; // one word is always on one line: in-line or nothing
        }
        check(input.cancel)?;
        let shape = Shape { k, ordered, min, span: span_limit(m, ix) };
        // a streamed search's next chunk goes on where the last one ended
        // (its docsets only move forward)
        let goes_on = input.range.is_some() && ways[i].as_ref().is_some_and(|w| w.end == pass.base);
        if !goes_on {
            let source = ways[i].take().and_then(|w| w.source);
            ways[i] = Some(Way { source, ..Way::open(pass, m.terms, shape)? });
        }
        let Some(way) = ways[i].as_mut() else { continue };
        let mut pairs = way.pairs(pass)?;
        way.end = pass.end;
        if boundary.is_none() {
            *boundary = Some(boundary_lines(pass)?);
        }
        if let Some(b) = boundary.as_ref() {
            pairs.extend(boundary_pairs(pass, b, m.terms, shape)?);
        }
        let pairs = drop_negative(pairs, searcher, input)?;
        check(input.cancel)?;
        let source = &mut way.source;
        apply_rule(&mut found, m, pairs, ix, columns, |p| {
            verify_positions(ix, searcher, columns, m, p, source, &mut locator, input.cancel)
        })?;
    }
    Ok(found)
}

/// The first doc in `0..n` for which `pred` is false (`pred` true then false).
fn partition(n: DocId, pred: impl Fn(DocId) -> bool) -> DocId {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if pred(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// The first doc at or after `from` whose position is at least `target`,
/// on a segment sorted by position: a galloping search from `from`.
fn first_at_or_after(position: &Column<u64>, from: DocId, max_doc: DocId, target: u64) -> DocId {
    let pos = |d: DocId| position.first(d).unwrap_or(0);
    if from >= max_doc || pos(from) >= target {
        return from;
    }
    // pos(lo) < target <= pos(hi) (hi = max_doc: past the end)
    let (mut lo, mut step) = (from, 1u32);
    let mut hi = loop {
        let probe = lo.saturating_add(step);
        if probe >= max_doc {
            break max_doc;
        }
        if pos(probe) >= target {
            break probe;
        }
        lo = probe;
        step = step.saturating_mul(2);
    };
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if pos(mid) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

fn check(cancel: Option<&CancelToken>) -> Result<()> {
    if cancel.is_some_and(|t| t.is_cancelled()) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// Records pairs; a line passed exactly by one way stays exact.
fn mark(found: &mut Found, pairs: impl Iterator<Item = (Pair, bool)>) {
    for (pair, exact) in pairs {
        let e = found.entry(pair.left).or_insert((exact, pair));
        e.0 |= exact;
    }
}

/// The most positions a crossing match of `m` spans (its last matched
/// word's position minus its first, on the two lines joined), when every
/// pair of the way is decided on the positions (see [`apply_rule`]); None:
/// no limit, or the pairs are not decided on the positions.
fn span_limit(m: &CrossMatcher<'_>, ix: &CrossIndex) -> Option<usize> {
    let on_positions = match &m.rule {
        CrossRule::Cover { .. } => false,
        CrossRule::Proximity(_) => ix.positions,
        CrossRule::Text { .. } => ix.decide,
    };
    if on_positions {
        m.matcher.cross_span()
    } else {
        None
    }
}

/// One way of matching's shape: `k` slots, in order or not, at least `min`
/// of them (all: `k`), and the span limit ([`span_limit`]).
#[derive(Clone, Copy)]
struct Shape {
    k: usize,
    ordered: bool,
    min: usize,
    span: Option<usize>,
}

impl Shape {
    /// Whether slots on `L` / on `L + 1` make a pair: in order, a split `s`
    /// with slots `0..s` on `L` and `s..` on `L + 1`; in any order, at
    /// least `min` slots on either line and a slot on each.
    fn passes(&self, on_left: &[bool], on_right: &[bool]) -> bool {
        let k = self.k;
        if self.ordered {
            // the split within both the leading run on L and the trailing
            // run on L + 1
            let lead = on_left.iter().take_while(|&&x| x).count();
            let trail_from = k - on_right.iter().rev().take_while(|&&x| x).count();
            trail_from.max(1) <= lead.min(k - 1)
        } else {
            let either = (0..k).filter(|&s| on_left[s] || on_right[s]).count();
            either >= self.min && on_left.contains(&true) && on_right.contains(&true)
        }
    }

    /// The slots that drive the candidates: a pair holds at least `min` of
    /// the `k` slots, so one of the `k - min + 1` rarest on either line
    /// (`k`: every slot, an intersection).
    fn drivers(&self) -> usize {
        self.k - self.min + 1
    }
}

/// True when a word at one of `positions` is near the break on its side:
/// `L`'s end (`left`: within `span` of `L`'s last content word, position
/// + 1 `words`) or `L + 1`'s start (within `span` from its first content
/// word, position + 1 `first`). A crossing match holds a word on each
/// line and spans at most `span` positions on the two lines joined, so a
/// slot counts on a side only with a word that near the break.
fn near_break(positions: &[u32], left: bool, words: u64, first: u64, span: Option<usize>) -> bool {
    let Some(span) = span else { return true };
    let (lo, hi) = if left {
        if words == 0 {
            return false;
        }
        ((words as usize).saturating_sub(span), words as usize)
    } else {
        if first == 0 {
            return false;
        }
        let skip = first as usize - 1;
        (skip, skip.saturating_add(span))
    };
    positions.iter().any(|&p| (lo..hi).contains(&(p as usize)))
}

/// One slot's postings on one side, shared by the candidates' docset and
/// the reads at a candidate (each doc asked in ascending order).
type Shared = std::sync::Arc<std::sync::Mutex<DocUnion>>;

fn lock(u: &Shared) -> std::sync::MutexGuard<'_, DocUnion> {
    u.lock().unwrap_or_else(|e| e.into_inner())
}

/// A slot's postings as a tantivy docset: on `L` as they are, on `L + 1`
/// shifted one doc down (doc `d + 1` read as `d`: the line before it).
struct SideSet {
    union: Shared,
    shift: bool,
    cur: DocId,
}

impl SideSet {
    fn new(union: Shared, shift: bool) -> SideSet {
        let cur = {
            let mut u = lock(&union);
            // doc 0 is no line's next line
            if shift && u.doc() == 0 {
                u.advance();
            }
            Self::map(u.doc(), shift)
        };
        SideSet { union, shift, cur }
    }

    fn map(doc: DocId, shift: bool) -> DocId {
        if shift && doc != TERMINATED {
            doc - 1
        } else {
            doc
        }
    }
}

impl DocSet for SideSet {
    fn advance(&mut self) -> DocId {
        let d = lock(&self.union).advance();
        self.cur = Self::map(d, self.shift);
        self.cur
    }
    fn seek(&mut self, target: DocId) -> DocId {
        if self.cur >= target {
            return self.cur;
        }
        if target >= TERMINATED {
            self.cur = TERMINATED;
            return TERMINATED;
        }
        let inner = if self.shift { target + 1 } else { target };
        let d = lock(&self.union).seek(inner);
        self.cur = Self::map(d, self.shift);
        self.cur
    }
    fn doc(&self) -> DocId {
        self.cur
    }
    fn size_hint(&self) -> u32 {
        lock(&self.union).docs()
    }
}

impl tantivy::query::Scorer for SideSet {
    fn score(&mut self) -> tantivy::Score {
        1.0
    }
}

/// The docs any of `sets` is on (a slot on `L` or on `L + 1`, or any of the
/// driving slots).
struct AnySet {
    sets: Vec<Box<dyn tantivy::query::Scorer>>,
    cur: DocId,
}

impl AnySet {
    fn new(sets: Vec<Box<dyn tantivy::query::Scorer>>) -> AnySet {
        let cur = sets.iter().map(|s| s.doc()).min().unwrap_or(TERMINATED);
        AnySet { sets, cur }
    }
}

impl DocSet for AnySet {
    fn advance(&mut self) -> DocId {
        let d = self.cur;
        if d == TERMINATED {
            return d;
        }
        self.seek(d + 1)
    }
    fn seek(&mut self, target: DocId) -> DocId {
        if self.cur >= target {
            return self.cur;
        }
        let mut least = TERMINATED;
        for s in &mut self.sets {
            let d = if s.doc() < target { s.seek(target) } else { s.doc() };
            least = least.min(d);
        }
        self.cur = least;
        least
    }
    fn doc(&self) -> DocId {
        self.cur
    }
    fn size_hint(&self) -> u32 {
        self.sets.iter().map(|s| s.size_hint()).fold(0u32, u32::saturating_add)
    }
}

impl tantivy::query::Scorer for AnySet {
    fn score(&mut self) -> tantivy::Score {
        1.0
    }
}

/// One way of matching in one segment.
struct WaySegment {
    /// Each slot's postings on `L` (`left`) and on `L + 1` (`right`); None:
    /// not in this segment (or not needed: slot 0 on `L + 1` and the last
    /// slot on `L` in order).
    left: Vec<Option<Shared>>,
    right: Vec<Option<Shared>>,
    /// The candidate lines `L`: every slot on its side, intersected
    /// (tantivy's leapfrog, driven by the rarest); for `min` of `k` the
    /// union of the driving slots. None: no candidate in this segment.
    candidates: Option<Box<dyn tantivy::query::Scorer>>,
    /// A vocalized search's marked lines (asked in ascending order).
    marked: Option<tantivy::postings::SegmentPostings>,
    /// No line of this segment takes part (none in the searched doc ranges, or a vocalized search
    /// and no marked line).
    none: bool,
}

/// One way of matching: its slots, per segment, as tantivy docsets, kept
/// from one chunk of a streamed search to the next (the chunks of a group of
/// books ascend in every segment; the docsets only move forward).
struct Way {
    shape: Shape,
    segments: Vec<WaySegment>,
    /// The last chunk's last position.
    end: u64,
    /// The position reader deciding the pairs (opened at the first pair).
    source: Option<PositionSource>,
    /// Scratch: each slot on `L` / on `L + 1`, the current doc's positions.
    on_left: Vec<bool>,
    on_right: Vec<bool>,
    positions: Vec<u32>,
}

/// How a way's postings are read: with positions when the span limits a
/// slot to the words near the break.
fn record_option(shape: Shape) -> IndexRecordOption {
    if shape.span.is_some() {
        IndexRecordOption::WithFreqsAndPositions
    } else {
        IndexRecordOption::Basic
    }
}

/// Opens slot `terms`' union in a segment, shared.
fn open_shared(inverted: &tantivy::InvertedIndexReader, field: tantivy::schema::Field, terms: &[MatchedTerm], option: IndexRecordOption) -> Result<Option<Shared>> {
    Ok(DocUnion::open(inverted, field, terms, option)?.map(|u| std::sync::Arc::new(std::sync::Mutex::new(u))))
}

impl Way {
    fn open(pass: &Pass<'_, '_>, terms: &[SlotTerms], shape: Shape) -> Result<Way> {
        let k = shape.k;
        let option = record_option(shape);
        let segments = pass.searcher.segment_readers();
        let mut opened = Vec::with_capacity(segments.len());
        let mut size = vec![0u64; k];
        // (a pair is found from its `L`: a segment with no searched line needs no postings)
        let searched = |ord: usize| pass.input.docs.is_none_or(|d| d[ord].as_ref().is_none_or(|r| !r.is_empty()));
        for (ord, segment) in segments.iter().enumerate() {
            if !searched(ord) {
                opened.push(None);
                continue;
            }
            let inverted = segment.inverted_index(pass.ix.text)?;
            let mut left = Vec::with_capacity(k);
            let mut right = Vec::with_capacity(k);
            for (s, t) in terms.iter().enumerate() {
                // in order slot 0 is never on L + 1 and the last slot never on L
                left.push(if shape.ordered && s == k - 1 { None } else { open_shared(&inverted, pass.ix.text, t, option)? });
                right.push(if shape.ordered && s == 0 { None } else { open_shared(&inverted, pass.ix.text, t, option)? });
                size[s] += left[s].as_ref().or(right[s].as_ref()).map_or(0, |u| u64::from(lock(u).docs()));
            }
            opened.push(Some((left, right)));
        }
        // the driving slots: all of them (an intersection), or the
        // `k - min + 1` rarest (by their terms' summed doc counts)
        let mut by_size: Vec<usize> = (0..k).collect();
        by_size.sort_by_key(|&s| (size[s], s));
        let drivers = shape.drivers();
        let mut out = Vec::with_capacity(segments.len());
        for (sides, segment) in opened.into_iter().zip(segments) {
            let Some((left, right)) = sides else {
                out.push(WaySegment { left: Vec::new(), right: Vec::new(), candidates: None, marked: None, none: true });
                continue;
            };
            let side = |s: usize| -> Option<Box<dyn tantivy::query::Scorer>> {
                let l = left[s].clone().map(|u| Box::new(SideSet::new(u, false)) as Box<dyn tantivy::query::Scorer>);
                let r = right[s].clone().map(|u| Box::new(SideSet::new(u, true)) as Box<dyn tantivy::query::Scorer>);
                match (l, r) {
                    (Some(l), Some(r)) => Some(Box::new(AnySet::new(vec![l, r]))),
                    (l, r) => l.or(r),
                }
            };
            let candidates = if drivers == 1 && shape.min == k {
                // every slot on its side: one intersection
                let sets: Option<Vec<_>> = (0..k).map(side).collect();
                sets.map(|sets| tantivy::query::intersect_scorers(sets, segment.max_doc()))
            } else {
                let sets: Vec<_> = by_size[..drivers].iter().filter_map(|&s| side(s)).collect();
                (!sets.is_empty()).then(|| Box::new(AnySet::new(sets)) as Box<dyn tantivy::query::Scorer>)
            };
            let (marked, none) = match pass.input.marked {
                Some(field) => match marked_postings(segment, field)? {
                    Some(p) => (Some(p), false),
                    None => (None, true),
                },
                None => (None, false),
            };
            out.push(WaySegment { left, right, candidates, marked, none });
        }
        Ok(Way {
            shape,
            segments: out,
            end: 0,
            source: None,
            on_left: vec![false; k],
            on_right: vec![false; k],
            positions: Vec::new(),
        })
    }

    /// This pass's pairs whose `L + 1` is `L`'s next doc in its segment
    /// (the others: [`boundary_pairs`]), with the line checks passed.
    fn pairs(&mut self, pass: &Pass<'_, '_>) -> Result<Vec<Pair>> {
        let mut out = Vec::new();
        for (ord, segment) in pass.searcher.segment_readers().iter().enumerate() {
            let Way { shape, segments, on_left, on_right, positions, .. } = self;
            let ws = &mut segments[ord];
            if ws.none {
                continue;
            }
            let Some(candidates) = ws.candidates.as_mut() else { continue };
            let columns = &pass.columns[ord];
            let max_doc = segment.max_doc();
            let alive = segment.alive_bitset();
            let is_alive = |d: DocId| alive.is_none_or(|a| a.is_alive(d));
            let lo = match pass.input.range {
                Some(_) => partition(max_doc, |d| columns.position.first(d).unwrap_or(0) < pass.base),
                None => 0,
            };
            let mut doc = candidates.doc();
            if doc < lo {
                doc = candidates.seek(lo);
            }
            // the searched doc ranges, the one at `doc` or after it
            let ranges = pass.input.docs.and_then(|d| d[ord].as_deref());
            let mut at = ranges.map_or(0, |r| r.partition_point(|r| r.1 < doc));
            let mut seen = 0u32;
            while doc != TERMINATED {
                if let Some(ranges) = ranges {
                    while ranges.get(at).is_some_and(|r| r.1 < doc) {
                        at += 1;
                    }
                    match ranges.get(at) {
                        None => break,
                        Some(&(first, _)) if doc < first => {
                            doc = candidates.seek(first);
                            continue;
                        }
                        Some(_) => {}
                    }
                }
                let position = columns.position.first(doc).unwrap_or(0);
                if pass.input.range.is_some() && position >= pass.end {
                    break; // the next chunk's (left where it is)
                }
                seen = seen.wrapping_add(1);
                if seen.is_multiple_of(4096) {
                    check(pass.input.cancel)?;
                }
                let next = doc + 1;
                if position >= pass.base
                    && position < pass.end
                    && next < max_doc
                    && columns.position.first(next) == Some(position + 1)
                    && is_alive(doc)
                    && is_alive(next)
                    && marked_at(&mut ws.marked, doc)
                    && marked_at(&mut ws.marked, next)
                {
                    let pair = Pair { position, left: (ord as u32, doc), right: (ord as u32, next) };
                    slots_on(&ws.left, &ws.right, &pair, pass.columns, shape.span, on_left, on_right, positions);
                    if shape.passes(on_left, on_right) && line_checks(&pair, pass.columns, pass.inline, pass.input) {
                        out.push(pair);
                    }
                }
                doc = candidates.advance();
            }
        }
        Ok(out)
    }
}

/// True when a vocalized search's `doc` carries the marked flag (docs asked
/// in ascending order; true for any other search).
fn marked_at(marked: &mut Option<tantivy::postings::SegmentPostings>, doc: DocId) -> bool {
    match marked {
        None => true,
        Some(m) => (if m.doc() < doc { m.seek(doc) } else { m.doc() }) == doc,
    }
}

/// Each slot on `pair`'s `L` (a word near its end) and on its `L + 1` (a
/// word near its start), read from the slots' postings at the two docs
/// (each union asked in ascending order).
#[allow(clippy::too_many_arguments)]
fn slots_on(
    left: &[Option<Shared>],
    right: &[Option<Shared>],
    pair: &Pair,
    columns: &[LineColumns],
    span: Option<usize>,
    on_left: &mut [bool],
    on_right: &mut [bool],
    positions: &mut Vec<u32>,
) {
    let lc = &columns[pair.left.0 as usize];
    let rc = &columns[pair.right.0 as usize];
    let words = lc.last.first(pair.left.1).unwrap_or(0);
    let first = rc.first.first(pair.right.1).unwrap_or(0);
    let mut at = |u: &Option<Shared>, doc: DocId, side_left: bool| -> bool {
        let Some(u) = u else { return false };
        let mut u = lock(u);
        if u.seek(doc) != doc {
            return false;
        }
        if span.is_none() {
            return true;
        }
        positions.clear();
        u.positions(positions);
        near_break(positions, side_left, words, first, span)
    };
    for s in 0..on_left.len() {
        on_left[s] = at(&left[s], pair.left.1, true);
        on_right[s] = at(&right[s], pair.right.1, false);
    }
}

/// Per segment, its boundary docs: the alive docs whose next doc is not alive
/// at the next position (a deleted next doc, a gap, a position shared with
/// another line, the segment's last doc). They depend on no query, only on
/// the segment and its deletes, so each segment is read once and kept until
/// its deletes change ([`LineIndex::release_memory`] drops all). Not found by
/// bisection: live lines of two books may share a position until a per-book
/// update's repack (`crate::index::merge_updates`), which would hide a gap.
/// Memory: 4 bytes per boundary doc.
#[derive(Default)]
pub(crate) struct BoundaryDocs {
    kept: PerSegment<Vec<DocId>>,
    /// Positions read to find and place boundary lines (for the tests).
    pub(crate) reads: AtomicU64,
}

impl BoundaryDocs {
    pub(crate) fn clear(&self) {
        self.kept.clear();
    }

    fn count(&self, reads: u64) {
        self.reads.fetch_add(reads, std::sync::atomic::Ordering::Relaxed);
    }

    /// The boundary docs of `searcher`'s `segment`, ascending.
    fn of(&self, searcher: &Searcher, segment: &SegmentReader, position: &Column<u64>, cancel: Option<&CancelToken>) -> Result<Arc<Vec<DocId>>> {
        self.kept.get_or_read(searcher, segment, segment.delete_opstamp(), || {
            let max_doc = segment.max_doc();
            let alive = segment.alive_bitset();
            let mut docs = Vec::new();
            // the position of the doc before, when alive
            let mut before: Option<u64> = None;
            for d in 0..max_doc {
                if d % 65_536 == 0 {
                    check(cancel)?;
                }
                let p = alive.is_none_or(|a| a.is_alive(d)).then(|| position.first(d).unwrap_or(0));
                if before.is_some_and(|b| p != Some(b + 1)) {
                    docs.push(d - 1);
                }
                before = p;
            }
            if before.is_some() {
                docs.push(max_doc - 1);
            }
            self.count(u64::from(max_doc));
            docs.shrink_to_fit();
            Ok(docs)
        })
    }
}

/// The lines whose next line is not their segment's next doc, ascending:
/// (position, segment, doc).
type Boundary = Vec<(u64, u32, DocId)>;

/// This search's boundary lines ([`BoundaryDocs`]). Every segment is sorted
/// by position (the sort role is required: `crate::index::lines::line_fields`),
/// so on one segment a line's next line can only be its next doc, unless that
/// doc is deleted (an update's old copy): only lines before a deleted doc.
fn boundary_lines(pass: &Pass<'_, '_>) -> Result<Boundary> {
    let segments = pass.searcher.segment_readers();
    let one = segments.len() == 1;
    let mut lines = Vec::new();
    for (ord, segment) in segments.iter().enumerate() {
        if one && segment.num_deleted_docs() == 0 {
            continue;
        }
        let position = &pass.columns[ord].position;
        let docs = pass.ix.boundary.of(pass.searcher, segment, position, pass.input.cancel)?;
        let before_deleted = |d: DocId| d + 1 < segment.max_doc() && segment.is_deleted(d + 1);
        lines.extend(
            docs.iter().filter(|&&d| !one || before_deleted(d)).map(|&d| (position.first(d).unwrap_or(0), ord as u32, d)),
        );
    }
    pass.ix.boundary.count(lines.len() as u64);
    lines.sort_unstable();
    Ok(lines)
}

/// The alive line at `position` (segment, doc), other than `not`.
fn line_at(pass: &Pass<'_, '_>, position: u64, not: (u32, DocId)) -> Option<(u32, DocId)> {
    for (ord, segment) in pass.searcher.segment_readers().iter().enumerate() {
        let column = &pass.columns[ord].position;
        let max_doc = segment.max_doc();
        let mut d = first_at_or_after(column, 0, max_doc, position);
        while d < max_doc && column.first(d) == Some(position) {
            if !segment.is_deleted(d) && (ord as u32, d) != not {
                return Some((ord as u32, d));
            }
            d += 1;
        }
    }
    None
}

/// The pairs of this pass whose `L` is a boundary line ([`Boundary`]): its
/// next line found by position in any segment, the line checks, every slot
/// read at the two lines from fresh unions (docs asked in ascending order
/// per segment), then the way's rule.
fn boundary_pairs(pass: &Pass<'_, '_>, boundary: &Boundary, terms: &[SlotTerms], shape: Shape) -> Result<Vec<Pair>> {
    let lo = boundary.partition_point(|x| x.0 < pass.base);
    let hi = boundary.partition_point(|x| x.0 < pass.end);
    if lo >= hi {
        return Ok(Vec::new());
    }
    let mut pairs = Vec::new();
    for &(p, ord, doc) in &boundary[lo..hi] {
        // a line outside the search's books or positions is not looked up
        let book = pass.columns[ord as usize].book_id.first(doc).unwrap_or(0);
        if pass.input.books.is_some_and(|b| !b.admits(book, p)) {
            continue;
        }
        let Some(right) = line_at(pass, p + 1, (ord, doc)) else { continue };
        let pair = Pair { position: p, left: (ord, doc), right };
        // before any postings are read for it
        if line_checks(&pair, pass.columns, pass.inline, pass.input) {
            pairs.push(pair);
        }
    }
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    // per segment the docs to read (L and L + 1 lines), ascending
    let segments = pass.searcher.segment_readers();
    let mut wanted: Vec<Vec<DocId>> = vec![Vec::new(); segments.len()];
    for pair in &pairs {
        wanted[pair.left.0 as usize].push(pair.left.1);
        wanted[pair.right.0 as usize].push(pair.right.1);
    }
    // (segment, doc) -> per slot: held near the end / near the start
    let k = shape.k;
    let option = record_option(shape);
    let mut sides: HashMap<(u32, DocId), Vec<u8>> = HashMap::new();
    let mut positions = Vec::new();
    for (ord, segment) in segments.iter().enumerate() {
        let docs = &mut wanted[ord];
        if docs.is_empty() {
            continue;
        }
        docs.sort_unstable();
        docs.dedup();
        let columns = &pass.columns[ord];
        let mut marked = match pass.input.marked {
            Some(field) => match marked_postings(segment, field)? {
                Some(m) => Some(m),
                None => continue,
            },
            None => None,
        };
        let marked_docs: Vec<bool> = docs.iter().map(|&d| marked_at(&mut marked, d)).collect();
        let inverted = segment.inverted_index(pass.ix.text)?;
        for (s, t) in terms.iter().enumerate() {
            check(pass.input.cancel)?;
            let Some(mut u) = DocUnion::open(&inverted, pass.ix.text, t, option)? else { continue };
            for (i, &d) in docs.iter().enumerate() {
                if !marked_docs[i] || u.seek(d) != d {
                    continue;
                }
                if shape.span.is_some() {
                    positions.clear();
                    u.positions(&mut positions);
                }
                let words = columns.last.first(d).unwrap_or(0);
                let first = columns.first.first(d).unwrap_or(0);
                let mut edges = 0u8;
                if near_break(&positions, true, words, first, shape.span) {
                    edges |= 1;
                }
                if near_break(&positions, false, words, first, shape.span) {
                    edges |= 2;
                }
                sides.entry((ord as u32, d)).or_insert_with(|| vec![0; k])[s] = edges;
            }
        }
    }
    let mut on_left = vec![false; k];
    let mut on_right = vec![false; k];
    let mut out = Vec::new();
    for pair in pairs {
        let (Some(l), Some(r)) = (sides.get(&pair.left), sides.get(&pair.right)) else { continue };
        for s in 0..k {
            // in order slot 0 never counts on L + 1 nor the last slot on L
            on_left[s] = l[s] & 1 != 0 && !(shape.ordered && s == k - 1);
            on_right[s] = r[s] & 2 != 0 && !(shape.ordered && s == 0);
        }
        if shape.passes(&on_left, &on_right) {
            out.push(pair);
        }
    }
    Ok(out)
}

/// The line checks of a candidate pair: `L` not an exact in-line hit,
/// `L + 1` in the same book, neither line flagged, a content word on each
/// side of the break, `L`'s book in the filter and its section not dropped.
fn line_checks(pair: &Pair, columns: &[LineColumns], inline: &HashSet<(u64, u64)>, input: &CrossInput<'_>) -> bool {
    let Pair { position, left, right } = *pair;
    let (lc, rc) = (&columns[left.0 as usize], &columns[right.0 as usize]);
    let book = lc.book_id.first(left.1).unwrap_or(0);
    if rc.book_id.first(right.1) != Some(book) {
        return false;
    }
    let flagged = |c: &LineColumns, d: DocId| c.flags.first(d).unwrap_or(0) & LINE_FLAG_NO_CROSS != 0;
    // both lines need a content word at the break (Otzaria: no lineLast /
    // lineFirst, no crossing)
    if flagged(lc, left.1)
        || flagged(rc, right.1)
        || lc.last.first(left.1).unwrap_or(0) == 0
        || rc.first.first(right.1).unwrap_or(0) == 0
    {
        return false;
    }
    if input.books.is_some_and(|b| !b.admits(book, position)) {
        return false;
    }
    if let (Some(drop), Some(sections)) = (input.drop_sections, &lc.sections) {
        if drop.contains(&sections.key(left.1)) {
            return false;
        }
    }
    !(input.inline_exact && inline.contains(&(position, lc.line_id.first(left.1).unwrap_or(0))))
}

/// True when no enumerator sits at the pair's break (`L` ends and `L + 1`
/// starts with a content word).
fn plain_break(columns: &[LineColumns], pair: &Pair) -> bool {
    let flags = |(seg, doc): (u32, DocId)| columns[seg as usize].flags.first(doc).unwrap_or(0);
    flags(pair.left) & LINE_FLAG_TRAILING_MARKER == 0 && flags(pair.right) & LINE_FLAG_LEADING_MARKER == 0
}

/// Drops the pairs whose line `L` the negative query finds.
fn drop_negative(pairs: Vec<Pair>, searcher: &Searcher, input: &CrossInput<'_>) -> Result<Vec<Pair>> {
    let Some(negative) = input.negative else { return Ok(pairs) };
    let mut excluded: HashSet<(u32, DocId)> = HashSet::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let mut docs: Vec<DocId> = pairs.iter().filter(|p| p.left.0 == ord as u32).map(|p| p.left.1).collect();
        if docs.is_empty() {
            continue;
        }
        docs.sort_unstable();
        docs.dedup();
        let mut scorer = negative.scorer(segment, 1.0)?;
        for doc in docs {
            let at = if scorer.doc() < doc { scorer.seek(doc) } else { scorer.doc() };
            if at == TERMINATED {
                break;
            }
            if at == doc {
                excluded.insert((ord as u32, doc));
            }
        }
    }
    Ok(pairs.into_iter().filter(|p| !excluded.contains(&p.left)).collect())
}

/// The pairs whose joined positions pass the way of matching's own matcher
/// across the break, with a matched word on each line (an index with
/// positions): the rule the locator applies to the two texts joined.
fn verify_positions(
    ix: &CrossIndex,
    searcher: &Searcher,
    columns: &[LineColumns],
    m: &CrossMatcher<'_>,
    pairs: &[Pair],
    source: &mut Option<PositionSource>,
    locator: &mut SnippetWindowLocator,
    cancel: Option<&CancelToken>,
) -> Result<Vec<Pair>> {
    // the pairs' docs, read through the in-line decision's own position
    // reader (issue #21): its term ids map to this matcher's ordinals
    let mut keys: Vec<DocKey> = pairs.iter().flat_map(|p| [p.left, p.right]).map(|d| (d.0, d.1)).collect();
    keys.sort_unstable();
    keys.dedup();
    check(cancel)?;
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    // (its terms' infos looked up once per search: kept with the unions)
    let source = source.get_or_insert_with(|| {
        PositionSource::new(searcher.clone(), ix.text, ix.line_id, std::iter::once(m.prepared), std::iter::empty())
    });
    let wanted: Vec<Option<DocKey>> = keys.iter().copied().map(Some).collect();
    let read = source.occurrences(&wanted)?;
    check(cancel)?;
    let to_ordinal = &source.matcher_maps[0];
    let occurrences: HashMap<(u32, DocId), Vec<(usize, u32)>> = keys
        .into_iter()
        .zip(read)
        .map(|(k, occ)| {
            let occ = occ
                .into_iter()
                .filter_map(|(p, id)| Some(to_ordinal[id as usize]).filter(|&o| o != NONE).map(|o| (p as usize, o)))
                .collect();
            (k, occ)
        })
        .collect();
    Ok(joined_pass(columns, m, pairs, &occurrences, locator))
}

/// The pairs whose joined occurrences (content words only, `L + 1` right
/// after `L`'s last content word) pass the way of matching's matcher, with
/// a matched word on each line.
fn joined_pass(
    columns: &[LineColumns],
    m: &CrossMatcher<'_>,
    pairs: &[Pair],
    occurrences: &HashMap<DocKey, Vec<(usize, u32)>>,
    locator: &mut SnippetWindowLocator,
) -> Vec<Pair> {
    let mut passed = Vec::new();
    let mut joined: Vec<(usize, u32)> = Vec::new();
    let mut tokens: Vec<(u32, u32)> = Vec::new();
    // the term ids ARE the prepared ordinals
    let identity: Vec<u32> = (0..m.prepared.term_count() as u32).collect();
    for pair in pairs {
        // content words only, joined at the break (Otzaria's content_range):
        // L up to its last content word, L + 1 from its first, right after it
        let words = columns[pair.left.0 as usize].last.first(pair.left.1).unwrap_or(0) as usize;
        let skip = (columns[pair.right.0 as usize].first.first(pair.right.1).unwrap_or(1) as usize).saturating_sub(1);
        joined.clear();
        if let Some(left) = occurrences.get(&pair.left) {
            joined.extend(left.iter().filter(|&&(p, _)| p < words));
        }
        if let Some(right) = occurrences.get(&pair.right) {
            joined.extend(right.iter().filter(|&&(p, _)| p >= skip).map(|&(p, o)| (p - skip + words, o)));
        }
        joined.sort_unstable();
        joined.dedup();
        tokens.clear();
        tokens.extend(joined.iter().map(|&(p, o)| (p as u32, o)));
        locator.tokenize_occurrences_across(&tokens, words);
        if m.matcher.locate(locator, true, &identity).is_some() {
            passed.push(*pair);
        }
    }
    passed
}

pub mod edges {
//! A line's content edges for cross-line matching (Otzaria `cross_line.rs`
//! `content_range` / `line_edges`, ported as is): a phrase continues from a
//! line's last CONTENT word into the next line's first content word, skipping
//! a leading enumerator such as `(x)`, `[x]` or `{x}` and a trailing one such
//! as `{x}` or `(49):` (one to five marker chars: Hebrew letters, digits,
//! quotes, `*`). A `(X) [Y]` paired reading is content, never an enumerator.
//!
//! Otzaria reads the rule on its normalized line (markup stripped, attached
//! marks dropped, presentation forms folded); [`line_edges`] builds the same
//! view of the raw line, applies the rule there, and maps the content range
//! back to the scanner's word positions, so the index positions and the
//! locator's tokens agree.

use std::ops::Range;

use crate::tokenizer::character_classifier::{fold_presentation_form, is_attached_mark};
use crate::tokenizer::plain_text_tokenizer::{next_token_boundaries, paired_reading_after};

/// A line's words and the positions of its first and last content words
/// (None: the line has no content word, so no phrase crosses into or out of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineEdges {
    /// Word positions in the line (the last position + 1).
    pub words: usize,
    /// Position of the first content word.
    pub first: Option<usize>,
    /// Position of the last content word.
    pub last: Option<usize>,
    /// A word whose term is too long to be indexed
    /// ([`is_indexable_len`](crate::tokenizer::character_classifier::is_indexable_len)): no term names
    /// it, so a line pattern's candidate terms cannot find the line.
    pub long_word: bool,
}

/// The edges of one raw line (see the module docs).
pub fn line_edges(text: &str) -> LineEdges {
    let plain = PlainView::new(text);
    let content = content_range(&plain.text);
    let (raw_start, raw_end) = (plain.raw_at(content.start), plain.raw_at(content.end));
    let mut edges = LineEdges::default();
    crate::tokenizer::html_tokenizer::scan_with(text, false, |_, span| {
        edges.words = span.position + 1;
        edges.long_word |= !crate::tokenizer::character_classifier::is_indexable_len(span.term_bytes);
        if content.is_empty() {
            return;
        }
        // a content word starts inside the content range: an enumerator's
        // word starts after the leading one's end or at / after the trailing
        // one's start
        if span.byte_start >= raw_start && span.byte_start < raw_end {
            if edges.first.is_none() {
                edges.first = Some(span.position);
            }
            edges.last = Some(span.position);
        }
    });
    edges
}

/// Otzaria `is_marker_char`.
fn is_marker_char(c: char) -> bool {
    ('\u{05D0}'..='\u{05EA}').contains(&c) || c.is_ascii_digit() || matches!(c, '\'' | '"' | '\u{05F3}' | '\u{05F4}' | '*')
}

/// Otzaria `reading_pair_end`: the end of a `(X) [Y]` pair whose `(` is at `open`.
fn reading_pair_end(s: &str, open: usize) -> Option<usize> {
    let (start, end) = next_token_boundaries(s, open + 1, false)?;
    if start != open + 1 {
        return None;
    }
    paired_reading_after(s, start, end).map(|pair| pair.after_pair)
}

/// Otzaria `leading_marker_len`: byte length of a leading enumerator with the
/// whitespace after it; 0 when the line has none.
fn leading_marker_len(s: &str) -> usize {
    let t = s.trim_start();
    let skipped = s.len() - t.len();
    let mut chars = t.char_indices();
    let close = match chars.next() {
        Some((_, '(')) => ')',
        Some((_, '[')) => ']',
        Some((_, '{')) => '}',
        _ => return 0,
    };
    if close == ')' && reading_pair_end(t, 0).is_some() {
        return 0;
    }
    for (n, (i, c)) in chars.enumerate() {
        if c == close {
            if n == 0 || n > 5 {
                return 0;
            }
            let end = i + c.len_utf8();
            let rest = &t[end..];
            return skipped + end + (rest.len() - rest.trim_start().len());
        }
        if !is_marker_char(c) {
            return 0;
        }
    }
    0
}

/// Otzaria `trailing_marker_start`: where a trailing enumerator begins;
/// `s.len()` when the line has none.
fn trailing_marker_start(s: &str) -> usize {
    let t = s.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '.' | ',' | '\u{05C3}'));
    let mut chars = t.char_indices().rev();
    let open = match chars.next() {
        Some((_, ')')) => '(',
        Some((_, ']')) => '[',
        Some((_, '}')) => '{',
        _ => return s.len(),
    };
    for (n, (i, c)) in chars.enumerate() {
        if c == open {
            if n == 0 || n > 5 {
                return s.len();
            }
            // a final `[Y]` can be the second reading of `(X) [Y]`
            if open == '[' {
                if let Some(before_close) = t[..i].trim_end().strip_suffix(')') {
                    if let Some(pair_open) = before_close.rfind('(') {
                        if reading_pair_end(t, pair_open) == Some(t.len()) {
                            return s.len();
                        }
                    }
                }
            }
            return t[..i].trim_end().len();
        }
        if !is_marker_char(c) {
            return s.len();
        }
    }
    s.len()
}

/// Otzaria `content_range`: the line without its leading and trailing
/// enumerators (byte range of the normalized line).
pub fn content_range(plain: &str) -> Range<usize> {
    let start = leading_marker_len(plain);
    start..trailing_marker_start(plain).max(start)
}

/// The normalized line Otzaria reads the edges on, with each byte's raw
/// offset: tags removed (a breaking tag as a space; an unterminated `<` kept),
/// whitespace entities as a space and other `&...;` entities removed (its
/// `strip_html_for_indexing`), attached marks dropped, presentation forms folded.
struct PlainView {
    text: String,
    /// Raw byte offset of each byte of `text`, plus the raw length at the end.
    raw: Vec<usize>,
}

const SPACE_ENTITIES: [&str; 4] = ["&nbsp;", "&thinsp;", "&ensp;", "&emsp;"];

impl PlainView {
    fn new(raw: &str) -> PlainView {
        let mut view = PlainView { text: String::with_capacity(raw.len()), raw: Vec::with_capacity(raw.len() + 1) };
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'<' => {
                    if let Some(close) = raw[i + 1..].find('>') {
                        if crate::search::_regex::line::is_breaking_tag_name(&raw[i + 1..i + 1 + close]) {
                            view.push(' ', i);
                        }
                        i += close + 2;
                        continue;
                    }
                }
                b'&' => {
                    if let Some(e) = SPACE_ENTITIES.iter().find(|e| raw[i..].starts_with(**e)) {
                        view.push(' ', i);
                        i += e.len();
                        continue;
                    }
                    // `&[^;]+;` (a space entity inside it counts as one char)
                    let mut j = i + 1;
                    let mut semi = None;
                    while j < bytes.len() {
                        match bytes[j] {
                            b';' => {
                                semi = Some(j);
                                break;
                            }
                            b'&' => j += SPACE_ENTITIES.iter().find(|e| raw[j..].starts_with(**e)).map_or(1, |e| e.len()),
                            _ => j += 1,
                        }
                    }
                    if let Some(semi) = semi.filter(|&s| s > i + 1) {
                        i = semi + 1;
                        continue;
                    }
                }
                _ => {}
            }
            let c = raw[i..].chars().next().unwrap_or(' ');
            if let Some(folded) = fold_presentation_form(c) {
                for f in folded.chars().filter(|&f| !is_attached_mark(f)) {
                    view.push(f, i);
                }
            } else if !is_attached_mark(c) {
                view.push(c, i);
            }
            i += c.len_utf8();
        }
        view.raw.push(raw.len());
        view
    }

    fn push(&mut self, c: char, raw: usize) {
        self.text.push(c);
        self.raw.extend(std::iter::repeat(raw).take(c.len_utf8()));
    }

    /// The raw offset of plain byte `i` (`text.len()`: the raw length).
    fn raw_at(&self, i: usize) -> usize {
        self.raw[i.min(self.raw.len() - 1)]
    }
}
}

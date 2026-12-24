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
//! 1. Each slot's lines, from the terms its walk already matched (the
//!    sinks): postings only, no second walk. A pair holds one of the rarest
//!    slots (the rarest in order; one of the `k - min + 1` rarest for
//!    partial matching) on `L` or `L + 1`: those slots are walked on their
//!    terms' union ([`DocUnion`]), every other slot only asked, by a seek,
//!    at the lines next to theirs. The work follows the rare slots' lines,
//!    not the library's (a common word beside a rare one, with its
//!    thousands of part-of-word terms, is never walked line by line).
//!    When the pairs are decided on positions and the rule bounds a
//!    crossing match's span (a phrase, gaps, a window, a distance), a slot
//!    counts on `L` only with a word that near `L`'s end and on `L + 1`
//!    only that near its start (the postings' positions): a common driving
//!    word yields only the lines it ends or starts. A streamed search keeps
//!    the slots' unions from chunk to chunk.
//! 2. Candidates: in order, a split `s` with slots `0..s` on `L` and slots
//!    `s..` on `L + 1`; in any order, each slot on `L` or `L + 1` with a
//!    slot on each line (a count per line for partial matching).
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
//! brute-force text reference (every line pair located on its texts).

use std::collections::{HashMap, HashSet};

use crate::{PreparedQueryGroups, Proximity, SnippetWindowLocator};
use tantivy::columnar::Column;
use tantivy::query::Weight;
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, Searcher, TERMINATED};

use crate::index::lines::{LineIndex, LINE_FLAG_LEADING_MARKER, LINE_FLAG_NO_CROSS, LINE_FLAG_TRAILING_MARKER};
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
    pub terms: &'a [Vec<String>],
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
    /// Only the lines `L` in `[lo, hi)` (a streamed search's chunk, on the
    /// one position-sorted segment: its doc order is the position order);
    /// None: every line.
    pub range: Option<(u64, u64)>,
}

/// What the cross-line pass needs from the index (owned, so a streaming
/// producer can carry it).
#[derive(Clone, Copy)]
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
    /// Slots other than the rarest are asked by seeks at the lines next to
    /// the rarest's: every segment's docs are in position order (the
    /// index's sort key) and `SearchPaths::cross_line_seek` is on.
    pub seek: bool,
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
            seek: index.position_sorted() && paths.cross_line_seek,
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
    /// onto the next line: position -> next line id.
    pub inline_next: HashMap<u64, u64>,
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
    /// Each way of matching's slot unions, kept from one chunk of a
    /// streamed search to the next ([`WayUnions`]).
    ways: Vec<Option<WayUnions>>,
}

/// One way of matching's slot unions in every segment, opened once for a
/// streamed search's chunks (a common word's thousands of terms cost tens
/// of ms to open: once per search, not once per chunk). The chunks come in
/// position order on the one sorted segment and the unions only move
/// forward; the lines at a chunk's last position (`L + 1` of its last
/// pair, `L` of the next chunk's first) are carried over.
struct WayUnions {
    /// Each slot's terms and how their postings are read (a part of a
    /// parallel read opens its own union).
    terms: Vec<Vec<String>>,
    option: IndexRecordOption,
    /// [segment][slot]: None when no term of the slot is in the segment.
    unions: Vec<Vec<Option<DocUnion>>>,
    /// Each slot's summed doc counts (chooses the driving slots).
    size: Vec<u64>,
    /// Each slot's lines at `end` from the last chunk.
    carry: Vec<Held>,
    /// The last chunk's last position.
    end: u64,
    /// The position reader deciding the pairs (opened at the first pair).
    source: Option<PositionSource>,
}

impl WayUnions {
    fn open(pass: &Pass<'_, '_>, terms: &[Vec<String>], span: Option<usize>) -> Result<WayUnions> {
        let segments = pass.searcher.segment_readers();
        let option = if span.is_some() { IndexRecordOption::WithFreqsAndPositions } else { IndexRecordOption::Basic };
        let mut unions = Vec::with_capacity(segments.len());
        let mut size = vec![0u64; terms.len()];
        for segment in segments {
            let inverted = segment.inverted_index(pass.ix.text)?;
            let row =
                terms.iter().map(|t| DocUnion::open(&inverted, pass.ix.text, t, option)).collect::<Result<Vec<_>>>()?;
            for (s, u) in row.iter().enumerate() {
                size[s] += u.as_ref().map_or(0, |u| u64::from(u.docs()));
            }
            unions.push(row);
        }
        Ok(WayUnions { terms: terms.to_vec(), option, unions, size, carry: vec![Vec::new(); terms.len()], end: 0, source: None })
    }

    /// `held` (slot `s`'s lines of this chunk) with the lines carried from
    /// the last chunk; keeps the lines at this chunk's last position.
    fn carried(&mut self, s: usize, held: Held, pass: &Pass<'_, '_>) -> Held {
        let mut held = held;
        held.extend(self.carry[s].drain(..).filter(|x| x.0 >= pass.base));
        let held = by_position(held);
        self.carry[s] = held.iter().filter(|x| x.0 == pass.end).copied().collect();
        held
    }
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
        Ok(CrossColumns { columns, max_position, ways: Vec::new() })
    }

    /// The last position of the index.
    pub(crate) fn max_position(&self) -> u64 {
        self.max_position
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
    let CrossColumns { columns, max_position, ways } = cols;
    let (columns, max_position) = (&columns[..], *max_position);
    // bits over the positions base..=end (the lines L and L + 1 in range)
    let (base, end) = match input.range {
        Some((lo, hi)) => (lo, hi),
        None => (0, max_position + 1),
    };
    let inline: HashSet<u64> = input.inline.iter().map(|h| h.position).collect();
    let pass = Pass { ix, searcher, columns, base, end, inline: &inline, input };
    let found = slots_found(&pass, ways)?;

    let mut out = CrossOutput::default();
    for (position, (exact, pair)) in found {
        let left = &columns[pair.left.0 as usize];
        let next_line = columns[pair.right.0 as usize].line_id.first(pair.right.1).unwrap_or(0);
        if inline.contains(&position) {
            // the text check tries the line alone first (in-line wins)
            out.inline_next.insert(position, next_line);
            continue;
        }
        out.needs_text |= !exact;
        out.hits.push((
            PlacedHit {
                position,
                line_id: left.line_id.first(pair.left.1).unwrap_or(0),
                book_id: left.book_id.first(pair.left.1).unwrap_or(0),
                next_line_id: Some(next_line),
            },
            pair.left,
        ));
    }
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
    inline: &'a HashSet<u64>,
    input: &'a CrossInput<'b>,
}

/// Per line L: (exact, the pair), over every way of matching.
type Found = HashMap<u64, (bool, Pair)>;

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

/// The rarest-slot pass: the driving slots' lines read in full, every other
/// slot asked only at the lines next to them, then the pairs' positions
/// read again.
fn slots_found(pass: &Pass<'_, '_>, ways: &mut Vec<Option<WayUnions>>) -> Result<Found> {
    let (ix, searcher, columns, input) = (pass.ix, pass.searcher, pass.columns, pass.input);
    let mut locator = SnippetWindowLocator::new(0);
    locator.set_word_span(true);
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
        let span = span_limit(m, ix);
        // a streamed search's next chunk goes on with the last one's unions
        // (seeks only move forward: not for a walk)
        let goes_on = ix.seek && input.range.is_some() && ways[i].as_ref().is_some_and(|w| w.end == pass.base);
        if !goes_on {
            ways[i] = Some(WayUnions::open(pass, m.terms, span)?);
        }
        let Some(way) = ways[i].as_mut() else { continue };
        let pairs = slot_pairs(pass, way, ordered, min, span)?;
        way.end = pass.end;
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
/// on a segment sorted by position: a galloping search from `from` (the
/// targets come in ascending order, most often a few docs apart).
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
fn mark(found: &mut HashMap<u64, (bool, Pair)>, pairs: impl Iterator<Item = (Pair, bool)>) {
    for (pair, exact) in pairs {
        let e = found.entry(pair.position).or_insert((exact, pair));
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

/// A slot's word near `L`'s end: within the span of a crossing match from
/// the break (its last content word).
const NEAR_END: u8 = 1;
/// A slot's word near `L + 1`'s start (its first content word).
const NEAR_START: u8 = 2;

/// One slot's lines: (position, segment, doc, edges) of each line holding
/// one of its terms that takes part (alive, marked for a vocalized search,
/// in the pass's positions), ascending by position, one per position.
/// `edges`: [`NEAR_END`] / [`NEAR_START`] when a word of the slot is near
/// that edge of the line (both without a span limit; a line near neither
/// is left out). A driving slot holds every such line; any other slot only
/// those it was asked at.
type Held = Vec<(u64, u32, DocId, u8)>;

/// The lines `L` and `L + 1` of the candidate pairs of one way of matching
/// that pass the line checks ([`line_checks`]), ascending.
///
/// A pair holds at least `min` of the `k` slots (all of them in order,
/// split at the break), so it holds one of the `k - min + 1` rarest slots
/// (the rarest one in order) on `L` or `L + 1`: those slots are read in
/// full (their postings, rare words: few lines), every other slot only
/// asked ([`DocUnion::holds`], a seek) at the lines next to theirs. The
/// work follows the rare slots' lines, never the library's.
///
/// `span`: the most positions a crossing match spans ([`span_limit`]). A
/// crossing match holds a word on each line, so a slot's word on `L` is
/// at most `span` positions before `L + 1`'s first content word (joined
/// right after `L`'s last), and one on `L + 1` at most `span` after `L`'s
/// last: a slot counts on `L` only when a word of it is that near `L`'s
/// end, on `L + 1` only when that near its start (read from the postings'
/// positions). A common driving word (`אמר` of `אמר לו לא`) then yields
/// only the lines it ends or starts, as 7.6.2's edge terms do
/// (`cross_line.rs` `join_split`), without an index field of its own.
fn slot_pairs(pass: &Pass<'_, '_>, way: &mut WayUnions, ordered: bool, min: usize, span: Option<usize>) -> Result<Vec<Pair>> {
    let (columns, input) = (pass.columns, pass.input);
    let k = way.size.len();
    // the summed doc counts of each slot's terms choose the driving slots
    let mut by_size: Vec<usize> = (0..k).collect();
    by_size.sort_by_key(|&s| (way.size[s], s));
    let drivers = if ordered { 1 } else { k - min + 1 };
    let mut held: Vec<Held> = vec![Vec::new(); k];
    for &s in &by_size[..drivers] {
        let read = read_all(pass, way, s, span)?;
        held[s] = way.carried(s, read, pass);
    }
    // the candidates L: a driving slot on L or L + 1, L in base..end
    let mut lefts: Vec<u64> = by_size[..drivers]
        .iter()
        .flat_map(|&s| {
            held[s].iter().flat_map(|&(p, _, _, edges)| {
                [p.checked_sub(1).filter(|_| edges & NEAR_START != 0), Some(p).filter(|_| edges & NEAR_END != 0)]
            })
        })
        .flatten()
        .filter(|&l| l >= pass.base && l < pass.end)
        .collect();
    lefts.sort_unstable();
    lefts.dedup();
    if lefts.is_empty() {
        return Ok(Vec::new());
    }
    let mut targets: Vec<u64> = lefts.iter().flat_map(|&l| [l, l + 1]).collect();
    targets.sort_unstable();
    targets.dedup();
    for &s in &by_size[drivers..] {
        check(input.cancel)?;
        let read = read_at(pass, way, s, &targets, span)?;
        held[s] = way.carried(s, read, pass);
    }
    // each candidate's slots on L and on L + 1 (a cursor per slot: the
    // candidates and every slot's lines ascend)
    let mut cursor = vec![0usize; k];
    let mut on_left: Vec<Option<(u32, DocId)>> = vec![None; k];
    let mut on_right: Vec<Option<(u32, DocId)>> = vec![None; k];
    let mut out = Vec::new();
    for &l in &lefts {
        for s in 0..k {
            let h = &held[s];
            let c = &mut cursor[s];
            while *c < h.len() && h[*c].0 < l {
                *c += 1;
            }
            let at_l = h.get(*c).filter(|x| x.0 == l);
            on_left[s] = at_l.filter(|x| x.3 & NEAR_END != 0).map(|x| (x.1, x.2));
            let next = if at_l.is_some() { *c + 1 } else { *c };
            on_right[s] = h.get(next).filter(|x| x.0 == l + 1 && x.3 & NEAR_START != 0).map(|x| (x.1, x.2));
        }
        let passes = if ordered {
            // a split s (slots 0..s on L, s.. on L + 1): s within both the
            // leading run on L and the trailing run on L + 1
            let lead = on_left.iter().take_while(|x| x.is_some()).count();
            let trail_from = k - on_right.iter().rev().take_while(|x| x.is_some()).count();
            trail_from.max(1) <= lead.min(k - 1)
        } else {
            let either = (0..k).filter(|&s| on_left[s].is_some() || on_right[s].is_some()).count();
            either >= min && on_left.iter().any(Option::is_some) && on_right.iter().any(Option::is_some)
        };
        if !passes {
            continue;
        }
        let (Some(left), Some(right)) = (on_left.iter().flatten().next(), on_right.iter().flatten().next()) else {
            continue;
        };
        let pair = Pair { position: l, left: *left, right: *right };
        if line_checks(&pair, columns, pass.inline, input) {
            out.push(pair);
        }
    }
    Ok(out)
}

/// One segment's line filter: alive, marked (a vocalized search), in the
/// pass's positions.
struct SegmentLines<'a> {
    ord: u32,
    position: &'a Column<u64>,
    /// Position + 1 of the first / last content word (0: none).
    first: &'a Column<u64>,
    last: &'a Column<u64>,
    /// The span limit ([`slot_pairs`]); None: every line counts on both sides.
    span: Option<usize>,
    /// The current line's positions (scratch).
    positions: Vec<u32>,
    alive: Option<&'a tantivy::fastfield::AliveBitSet>,
    marked: Option<tantivy::postings::SegmentPostings>,
    base: u64,
    end: u64,
}

impl<'a> SegmentLines<'a> {
    /// None: no line of the segment takes part (a vocalized search on a
    /// segment with no marked line).
    fn new(
        pass: &'a Pass<'_, '_>,
        ord: usize,
        segment: &'a tantivy::SegmentReader,
        span: Option<usize>,
    ) -> Result<Option<SegmentLines<'a>>> {
        let marked = match pass.input.marked {
            Some(field) => match marked_postings(segment, field)? {
                Some(p) => Some(p),
                None => return Ok(None),
            },
            None => None,
        };
        Ok(Some(SegmentLines {
            ord: ord as u32,
            position: &pass.columns[ord].position,
            first: &pass.columns[ord].first,
            last: &pass.columns[ord].last,
            span,
            positions: Vec::new(),
            alive: segment.alive_bitset(),
            marked,
            base: pass.base,
            end: pass.end,
        }))
    }

    /// Appends `doc` (`union`'s current doc) to `held` when its line takes
    /// part (docs asked in ascending order), with the edges a word of the
    /// slot is near.
    fn keep(&mut self, doc: DocId, union: &mut DocUnion, held: &mut Held) {
        if self.alive.is_some_and(|a| !a.is_alive(doc)) {
            return;
        }
        if let Some(m) = self.marked.as_mut() {
            if (if m.doc() < doc { m.seek(doc) } else { m.doc() }) != doc {
                return;
            }
        }
        let Some(position) = self.position.first(doc).filter(|p| (self.base..=self.end).contains(p)) else {
            return;
        };
        let edges = match self.span {
            None => NEAR_END | NEAR_START,
            Some(span) => {
                self.positions.clear();
                union.positions(&mut self.positions);
                // content words: `L`'s at positions < words, `L + 1`'s from skip
                let words = self.last.first(doc).unwrap_or(0) as usize;
                let first = self.first.first(doc).unwrap_or(0) as usize;
                let near = |lo: usize, hi: usize| self.positions.iter().any(|&p| (lo..hi).contains(&(p as usize)));
                let mut edges = 0;
                if words > 0 && near(words.saturating_sub(span), words) {
                    edges |= NEAR_END;
                }
                if first > 0 && near(first - 1, (first - 1).saturating_add(span)) {
                    edges |= NEAR_START;
                }
                edges
            }
        };
        if edges != 0 {
            held.push((position, self.ord, doc, edges));
        }
    }
}

/// Each segment's docs of the pass: a range's docs (doc order = position
/// order on the one sorted segment), else all.
fn doc_range(pass: &Pass<'_, '_>, ord: usize, max_doc: DocId) -> (DocId, DocId) {
    match pass.input.range {
        Some(_) => {
            let pos = |d: DocId| pass.columns[ord].position.first(d).unwrap_or(0);
            (partition(max_doc, |d| pos(d) < pass.base), partition(max_doc, |d| pos(d) <= pass.end))
        }
        None => (0, max_doc),
    }
}

/// Sorts a slot's lines by position, one per position.
fn by_position(mut held: Held) -> Held {
    held.sort_unstable();
    held.dedup_by_key(|x| x.0);
    held
}

/// A slot's lines read in this many parts on the search pool when its
/// postings hold at least this many docs in the range (each part opens its
/// own union): a common driving word's walk, or the seeks at a common
/// word's many candidate lines, run on every core.
const PARALLEL_DOCS: u64 = 1 << 16;

/// The parts a read of about `docs` docs runs in (1: on the caller's thread).
fn parts_for(docs: u64) -> usize {
    if docs < PARALLEL_DOCS {
        return 1;
    }
    let threads = crate::search::searcher::pool::search_pool().current_num_threads();
    threads.min((docs / (PARALLEL_DOCS / 2)) as usize).max(1)
}

/// Walks `union` over the docs `lo..hi`, keeping the lines that take part.
fn walk_docs(
    pass: &Pass<'_, '_>,
    lines: &mut SegmentLines<'_>,
    union: &mut DocUnion,
    (lo, hi): (DocId, DocId),
    held: &mut Held,
) -> Result<()> {
    let mut doc = union.seek(lo);
    let mut seen = 0u32;
    while doc < hi {
        lines.keep(doc, union, held);
        seen = seen.wrapping_add(1);
        if seen.is_multiple_of(4096) {
            check(pass.input.cancel)?;
        }
        doc = union.advance();
    }
    Ok(())
}

/// Asks `union` at the docs of `targets` (positions, ascending) on a
/// segment sorted by position, from doc `from`: a galloping search finds a
/// target's docs. Returns the doc of the last target reached.
fn seek_targets(
    pass: &Pass<'_, '_>,
    lines: &mut SegmentLines<'_>,
    union: &mut DocUnion,
    targets: &[u64],
    from: DocId,
    max_doc: DocId,
    held: &mut Held,
) -> Result<DocId> {
    let position = lines.position;
    let mut doc = from;
    for (seen, &t) in targets.iter().enumerate() {
        doc = first_at_or_after(position, doc, max_doc, t);
        // every doc at this position (a deleted one beside its update)
        while doc < max_doc && position.first(doc) == Some(t) {
            if union.holds(doc) {
                lines.keep(doc, union, held);
            }
            doc += 1;
        }
        if union.doc() == TERMINATED {
            break;
        }
        if (seen + 1).is_multiple_of(4096) {
            check(pass.input.cancel)?;
        }
    }
    Ok(doc)
}

/// Runs `read` on `parts` parts of the search pool, each with its own union
/// of slot `slot`'s terms in segment `ord`; their lines, concatenated.
fn in_parts(
    pass: &Pass<'_, '_>,
    way: &WayUnions,
    ord: usize,
    slot: usize,
    span: Option<usize>,
    parts: usize,
    read: impl Fn(usize, &mut SegmentLines<'_>, &mut DocUnion, &mut Held) -> Result<()> + Sync,
) -> Result<Held> {
    use rayon::prelude::*;
    let segment = &pass.searcher.segment_readers()[ord];
    let inverted = segment.inverted_index(pass.ix.text)?;
    let held: Vec<Held> = crate::search::searcher::pool::search_pool().install(|| {
        (0..parts)
            .into_par_iter()
            .map(|part| -> Result<Held> {
                let mut held = Vec::new();
                let Some(mut union) = DocUnion::open(&inverted, pass.ix.text, &way.terms[slot], way.option)? else {
                    return Ok(held);
                };
                let Some(mut lines) = SegmentLines::new(pass, ord, segment, span)? else { return Ok(held) };
                read(part, &mut lines, &mut union, &mut held)?;
                Ok(held)
            })
            .collect::<Result<_>>()
    })?;
    Ok(held.into_iter().flatten().collect())
}

/// A driving slot: every line of the pass holding one of its terms, walked
/// on its union (each line costs the terms holding it); a common one in
/// parts on the search pool (the kept union then moved past the range, as
/// the walk leaves it).
fn read_all(pass: &Pass<'_, '_>, way: &mut WayUnions, slot: usize, span: Option<usize>) -> Result<Held> {
    let mut held = Vec::new();
    for (ord, segment) in pass.searcher.segment_readers().iter().enumerate() {
        let max_doc = segment.max_doc();
        let (doc_lo, doc_hi) = doc_range(pass, ord, max_doc);
        if doc_lo >= doc_hi {
            continue;
        }
        let Some(docs) = way.unions[ord][slot].as_ref().map(|u| u64::from(u.docs())) else { continue };
        let parts = parts_for(docs * u64::from(doc_hi - doc_lo) / u64::from(max_doc.max(1)));
        if parts > 1 {
            let step = (doc_hi - doc_lo).div_ceil(parts as u32);
            held.extend(in_parts(pass, way, ord, slot, span, parts, |part, lines, union, held| {
                let lo = doc_lo.saturating_add(step.saturating_mul(part as u32));
                walk_docs(pass, lines, union, (lo, lo.saturating_add(step).min(doc_hi)), held)
            })?);
            if let Some(union) = way.unions[ord][slot].as_mut() {
                union.seek(doc_hi);
            }
            continue;
        }
        let Some(mut lines) = SegmentLines::new(pass, ord, segment, span)? else { continue };
        let Some(union) = way.unions[ord][slot].as_mut() else { continue };
        walk_docs(pass, &mut lines, union, (doc_lo, doc_hi), &mut held)?;
    }
    Ok(by_position(held))
}

/// Any other slot: only the lines at `targets` (positions, ascending), each
/// asked of its union by a seek (many targets: in parts on the search pool,
/// the kept union then moved to the last one). On an index sorted by
/// position a target's docs are found by a galloping search; an older index
/// (not sorted, or `SearchPaths::cross_line_seek` off) walks the slot's
/// docs and keeps those at a target.
fn read_at(pass: &Pass<'_, '_>, way: &mut WayUnions, slot: usize, targets: &[u64], span: Option<usize>) -> Result<Held> {
    let mut held = Vec::new();
    for (ord, segment) in pass.searcher.segment_readers().iter().enumerate() {
        if way.unions[ord][slot].is_none() {
            continue;
        }
        let max_doc = segment.max_doc();
        let from = doc_range(pass, ord, max_doc).0;
        if pass.ix.seek {
            let parts = parts_for(targets.len() as u64);
            if parts > 1 {
                let step = targets.len().div_ceil(parts);
                let position = &pass.columns[ord].position;
                held.extend(in_parts(pass, way, ord, slot, span, parts, |part, lines, union, held| {
                    let part = &targets[(part * step).min(targets.len())..((part + 1) * step).min(targets.len())];
                    let Some(&first) = part.first() else { return Ok(()) };
                    let start = first_at_or_after(position, from, max_doc, first);
                    seek_targets(pass, lines, union, part, start, max_doc, held).map(|_| ())
                })?);
                if let (Some(union), Some(&last)) = (way.unions[ord][slot].as_mut(), targets.last()) {
                    union.seek(first_at_or_after(position, from, max_doc, last));
                }
                continue;
            }
            let Some(mut lines) = SegmentLines::new(pass, ord, segment, span)? else { continue };
            let Some(union) = way.unions[ord][slot].as_mut() else { continue };
            seek_targets(pass, &mut lines, union, targets, from, max_doc, &mut held)?;
        } else {
            let Some(mut lines) = SegmentLines::new(pass, ord, segment, span)? else { continue };
            let Some(union) = way.unions[ord][slot].as_mut() else { continue };
            let mut doc = union.doc();
            let mut seen = 0u32;
            while doc != TERMINATED {
                if lines.position.first(doc).is_some_and(|p| targets.binary_search(&p).is_ok()) {
                    lines.keep(doc, union, &mut held);
                }
                seen = seen.wrapping_add(1);
                if seen.is_multiple_of(4096) {
                    check(pass.input.cancel)?;
                }
                doc = union.advance();
            }
        }
    }
    Ok(by_position(held))
}

/// The line checks of a candidate pair: `L` not an exact in-line hit,
/// `L + 1` in the same book, neither line flagged, a content word on each
/// side of the break, `L`'s book in the filter and its section not dropped.
fn line_checks(pair: &Pair, columns: &[LineColumns], inline: &HashSet<u64>, input: &CrossInput<'_>) -> bool {
    let Pair { position, left, right } = *pair;
    if input.inline_exact && inline.contains(&position) {
        return false;
    }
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
    true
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

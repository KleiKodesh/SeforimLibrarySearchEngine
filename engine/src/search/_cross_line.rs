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
//! 1. Each slot's lines as a bitmap over catalog positions, from the terms
//!    its walk already matched (the sinks): postings only, no second walk.
//! 2. Candidates by shift-and-AND: in order, for each split `s` the lines
//!    holding slots `0..s` AND (the lines holding slots `s..` shifted down
//!    one); in any order, each slot on `L` or `L + 1` with a slot on each
//!    line (a count per line for partial matching).
//! 3. Line checks: `L + 1` alive in the same book, no flag on either line,
//!    the book filter and the negative query on `L` (Otzaria applies its
//!    filters to the attributed line).
//! 4. The in-line hit wins: a line already found in-line is not a
//!    cross-line hit (when the in-line hits are exact; otherwise the host's
//!    text check tries the line alone first).
//! 5. Exact check: words anywhere (and partial matching) are exact from the
//!    bitmaps when no edge enumerator sits at the break. On an index with
//!    positions every other pair (Otzaria's proximity, per-pair gaps,
//!    phrases, FtsLib's distance / order, a cover across an enumerator) is
//!    decided on the postings' positions of both lines by the way of
//!    matching's own matcher (issue #21); without positions the host's
//!    texts are checked by the locator over the joined text (like the
//!    in-line rule).
//!
//! That is the default (bitmap) pass. The chained pass
//! (`SEFORIM_CROSS_LINE=chained`, opt-in: slower in typespeed run
//! 46339044079, e.g. a common phrase's total 281 ms vs 200 ms) reads each way of matching's postings
//! once, in doc order like a phrase scorer, but lets a match continue from
//! line L into line L + 1: every line's slots and positions are kept until
//! the next line is read, and steps 2-5 run on the pair right there (no
//! bitmaps, no second read of the positions). Lines from several segments
//! are merged by position, so pairs across a segment boundary stay. Tests
//! run both passes on every cross-line search and assert equal pairs.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{PreparedQueryGroups, Proximity, SnippetWindowLocator};
use tantivy::columnar::Column;
use std::ops::ControlFlow;
use tantivy::query::{SimpleUnion, Weight};
use tantivy::postings::Postings;
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, Searcher, Term, TERMINATED};

use crate::index::lines::{LineIndex, LINE_FLAG_LEADING_MARKER, LINE_FLAG_NO_CROSS, LINE_FLAG_TRAILING_MARKER};
use crate::search::snippets::from_positions::{marked_postings, DocKey, PositionSource, NONE};
use crate::search::searcher::{CancelToken, PlacedHit};
use crate::search::_same_section::SectionColumns;
use crate::{Error, Result};

/// The rule a way of matching applies across the break.
#[derive(Debug, Clone)]
pub(crate) enum CrossRule {
    /// Otzaria's proximity (ordered gaps, or an any-order window): exact on
    /// positions, checked on the texts without them.
    Proximity(Proximity),
    /// Words anywhere in the two lines, `min` of the slots (all of them, or
    /// partial matching): exact from the bitmaps.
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
    /// The bitmap pass (bitmaps, then the pairs' positions read again), the
    /// default; false with [`SearchPaths::chained_cross_line`](crate::SearchPaths)
    /// (one walk over the slots' postings, see `chained_pairs`; slower, kept for A/B).
    pub legacy: bool,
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
        let legacy = !paths.chained_cross_line;
        Ok(CrossIndex {
            text: index.fields.text,
            line_id: index.fields.line_id,
            fields: index.fields,
            first,
            last,
            flags,
            positions: index.options.positions,
            decide,
            legacy,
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

/// Bits over catalog positions (relative to the range's base).
///
/// Dense words for a range of at most [`Bits::DENSE_MAX`] positions (the
/// library: positions are dense); sparse words (only the non-zero ones, in
/// order) above it: an attached peer may put its sort values far above the
/// library's (e.g. 2^62 + (document << 22) + line), so a range reaching it
/// spans ~2^62 positions of which only a few are lines.
#[derive(Clone)]
enum Bits {
    Dense(Vec<u64>),
    Sparse(BTreeMap<u64, u64>),
}

impl Bits {
    /// Ranges up to this many positions keep dense words (8 MB).
    const DENSE_MAX: usize = 1 << 26;

    fn new(n: usize) -> Bits {
        if n <= Self::DENSE_MAX {
            Bits::Dense(vec![0; n.div_ceil(64)])
        } else {
            Bits::Sparse(BTreeMap::new())
        }
    }
    fn set(&mut self, i: u64) {
        match self {
            Bits::Dense(w) => w[(i / 64) as usize] |= 1 << (i % 64),
            Bits::Sparse(m) => *m.entry(i / 64).or_insert(0) |= 1 << (i % 64),
        }
    }
    fn word(&self, k: u64) -> u64 {
        match self {
            Bits::Dense(w) => w.get(k as usize).copied().unwrap_or(0),
            Bits::Sparse(m) => m.get(&k).copied().unwrap_or(0),
        }
    }
    fn get(&self, i: u64) -> bool {
        self.word(i / 64) & (1 << (i % 64)) != 0
    }
    fn and(&mut self, o: &Bits) {
        match self {
            Bits::Dense(w) => w.iter_mut().enumerate().for_each(|(k, a)| *a &= o.word(k as u64)),
            Bits::Sparse(m) => m.retain(|&k, a| {
                *a &= o.word(k);
                *a != 0
            }),
        }
    }
    fn or(&mut self, o: &Bits) {
        match (self, o) {
            (Bits::Dense(w), Bits::Dense(v)) => w.iter_mut().zip(v).for_each(|(a, b)| *a |= b),
            (this, o) => {
                for (k, b) in o.words() {
                    match this {
                        Bits::Dense(w) => w[k as usize] |= b,
                        Bits::Sparse(m) => *m.entry(k).or_insert(0) |= b,
                    }
                }
            }
        }
    }
    /// Bit `i` of the result = bit `i + 1` of self (the next line's bit on `L`).
    fn shifted_down(&self) -> Bits {
        match self {
            Bits::Dense(w) => {
                Bits::Dense((0..w.len()).map(|i| (w[i] >> 1) | w.get(i + 1).map_or(0, |n| n << 63)).collect())
            }
            Bits::Sparse(m) => {
                let mut out = BTreeMap::new();
                for (&k, &w) in m {
                    if w >> 1 != 0 {
                        *out.entry(k).or_insert(0) |= w >> 1;
                    }
                    if k > 0 && w & 1 != 0 {
                        *out.entry(k - 1).or_insert(0) |= 1 << 63;
                    }
                }
                Bits::Sparse(out)
            }
        }
    }
    /// The non-zero words in order: (word index, word).
    fn words(&self) -> Box<dyn Iterator<Item = (u64, u64)> + '_> {
        match self {
            Bits::Dense(w) => Box::new(w.iter().enumerate().filter(|(_, &w)| w != 0).map(|(k, &w)| (k as u64, w))),
            Bits::Sparse(m) => Box::new(m.iter().map(|(&k, &w)| (k, w))),
        }
    }
    fn ones(&self) -> impl Iterator<Item = u64> + '_ {
        self.words().flat_map(|(i, w)| {
            let mut w = w;
            std::iter::from_fn(move || {
                if w == 0 {
                    return None;
                }
                let b = w.trailing_zeros() as u64;
                w &= w - 1;
                Some(i * 64 + b)
            })
        })
    }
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

/// One slot's lines: the bitmap and each line's (position, segment, doc).
struct SlotLines {
    bits: Bits,
    docs: Vec<(u64, u32, DocId)>,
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
        Ok(CrossColumns { columns, max_position })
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
    opened: Option<&CrossColumns>,
) -> Result<CrossOutput> {
    let own;
    let cols = match opened {
        Some(c) => c,
        None => {
            own = CrossColumns::open(ix, searcher, input.drop_sections.is_some())?;
            &own
        }
    };
    let (columns, max_position) = (&cols.columns[..], cols.max_position);
    // bits over the positions base..=end (the lines L and L + 1 in range)
    let (base, end) = match input.range {
        Some((lo, hi)) => (lo, hi),
        None => (0, max_position + 1),
    };
    let inline: HashSet<u64> = input.inline.iter().map(|h| h.position).collect();
    let pass = Pass { ix, searcher, columns, base, end, inline: &inline, input };
    let found = if ix.legacy { legacy_found(&pass, None)? } else { chained_found(&pass)? };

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

/// Applies a way of matching's rule to its candidate pairs (both passes):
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

/// The bitmap pass (the default): each slot's lines as
/// bitmaps, candidates by shift-and-AND, then the pairs' positions read
/// again. `only`: just this way of matching (None: every one).
fn legacy_found(pass: &Pass<'_, '_>, only: Option<usize>) -> Result<Found> {
    let (ix, searcher, columns, input) = (pass.ix, pass.searcher, pass.columns, pass.input);
    let (base, end) = (pass.base, pass.end);
    let nbits = (end - base) as usize + 2;
    let mut locator = SnippetWindowLocator::new(0);
    locator.set_word_span(true);
    let mut found = Found::new();
    for (i, m) in input.matchers.iter().enumerate() {
        if m.terms.len() < 2 || only.is_some_and(|o| o != i) {
            continue; // one slot never crosses a line
        }
        check(input.cancel)?;
        let slots: Vec<SlotLines> =
            m.terms.iter().map(|t| slot_lines(ix, searcher, columns, t, (base, end), input)).collect::<Result<_>>()?;
        let Some(candidates) = candidates(&slots, &m.rule, nbits) else {
            continue;
        };
        let pairs = pairs(&slots, &candidates, base, columns, pass.inline, input)?;
        let pairs = drop_negative(pairs, searcher, input)?;
        check(input.cancel)?;
        apply_rule(&mut found, m, pairs, ix, columns, |p| {
            verify_positions(ix, searcher, columns, m, p, &mut locator, input.cancel)
        })?;
    }
    Ok(found)
}

/// The chained pass (opt-in, `SEFORIM_CROSS_LINE=chained`): tantivy's postings of a way of matching
/// walked once in doc order, like a phrase scorer's, except that a match
/// may continue from the last content word of line L into line L + 1: each
/// line's slots and positions are kept until the next line is read, and the
/// pair is decided right there by the legacy pass's own rules (no bitmaps,
/// no second read of the positions). A way of matching with more than 64
/// slots takes the legacy pass.
fn chained_found(pass: &Pass<'_, '_>) -> Result<Found> {
    let (ix, columns, input) = (pass.ix, pass.columns, pass.input);
    let mut locator = SnippetWindowLocator::new(0);
    locator.set_word_span(true);
    let mut found = Found::new();
    for (i, m) in input.matchers.iter().enumerate() {
        if m.terms.len() < 2 {
            continue;
        }
        check(input.cancel)?;
        if m.terms.len() > 64 {
            mark(&mut found, legacy_found(pass, Some(i))?.into_values().map(|(e, pair)| (pair, e)));
            continue;
        }
        let (pairs, occurrences) = chained_pairs(pass, m)?;
        let pairs = drop_negative(pairs, pass.searcher, input)?;
        check(input.cancel)?;
        apply_rule(&mut found, m, pairs, ix, columns, |p| Ok(joined_pass(columns, m, p, &occurrences, &mut locator)))?;
    }
    Ok(found)
}

/// One alive line holding a slot term (chained pass).
struct ChainLine {
    position: u64,
    doc: DocKey,
    /// The slots it holds (a bit per slot).
    slots: u64,
    /// The matcher's ordinals at their positions (an index with positions).
    occurrences: Vec<(usize, u32)>,
}

/// The chained pass's candidate pairs of one way of matching (passing the
/// line checks) and their lines' occurrences.
fn chained_pairs(
    pass: &Pass<'_, '_>,
    m: &CrossMatcher<'_>,
) -> Result<(Vec<Pair>, HashMap<DocKey, Vec<(usize, u32)>>)> {
    let (ix, searcher, columns, input) = (pass.ix, pass.searcher, pass.columns, pass.input);
    let (base, end) = (pass.base, pass.end);
    let k = m.terms.len();
    let mut pairs = Vec::new();
    let mut occurrences = HashMap::new();
    let ordered = matches!(m.rule, CrossRule::Proximity(Proximity::Ordered { .. }) | CrossRule::Text { ordered: true });
    let min = match &m.rule {
        CrossRule::Cover { min } => (*min).min(k),
        _ => k,
    };
    if !ordered && min < 2 {
        return Ok((pairs, occurrences)); // one word is always on one line
    }
    // every term: its slots and its ordinal (a term maps to its last
    // ordinal, as in `PositionSource`)
    let mut table: HashMap<&str, (u64, u32)> = HashMap::new();
    for (slot, terms) in m.terms.iter().enumerate() {
        for t in terms {
            table.entry(t.as_str()).or_insert((0, NONE)).0 |= 1 << slot;
        }
    }
    if ix.positions {
        for o in 0..m.prepared.term_count() {
            table.entry(m.prepared.term_at(o)).or_insert((0, NONE)).1 = o as u32;
        }
    }
    let option = if ix.positions { IndexRecordOption::WithFreqsAndPositions } else { IndexRecordOption::Basic };
    let mut lines: Vec<ChainLine> = Vec::new();
    let mut buf: Vec<u32> = Vec::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let inverted = segment.inverted_index(ix.text)?;
        let max_doc = segment.max_doc();
        // a range: the docs of its positions (doc order = position order
        // on the one sorted segment)
        let (doc_lo, doc_hi) = match input.range {
            Some(_) => {
                let pos = |d: DocId| columns[ord].position.first(d).unwrap_or(0);
                (partition(max_doc, |d| pos(d) < base), partition(max_doc, |d| pos(d) <= end))
            }
            None => (0, max_doc),
        };
        if doc_lo >= doc_hi {
            continue;
        }
        // a vocalized search: unmarked lines take no part
        let mut marked = match input.marked {
            Some(field) => match marked_postings(segment, field)? {
                Some(p) => Some(p),
                None => continue,
            },
            None => None,
        };
        // the terms' postings merged in doc order (a min-heap of their docs)
        let mut postings = Vec::new();
        let mut heap = std::collections::BinaryHeap::new();
        for (&t, &(slots, ordinal)) in &table {
            if let Some(mut p) = inverted.read_postings(&Term::from_field_text(ix.text, t), option)? {
                if p.doc() < doc_lo {
                    p.seek(doc_lo);
                }
                if p.doc() != TERMINATED {
                    heap.push(std::cmp::Reverse((p.doc(), postings.len())));
                    postings.push((p, slots, ordinal));
                }
            }
        }
        let alive = segment.alive_bitset();
        let mut seen = 0u32;
        while let Some(&std::cmp::Reverse((doc, _))) = heap.peek() {
            if doc >= doc_hi {
                break;
            }
            seen = seen.wrapping_add(1);
            if seen % 4096 == 0 {
                check(input.cancel)?;
            }
            let mut line = ChainLine { position: 0, doc: (ord as u32, doc), slots: 0, occurrences: Vec::new() };
            while let Some(&std::cmp::Reverse((d, i))) = heap.peek() {
                if d != doc {
                    break;
                }
                heap.pop();
                let (p, slots, ordinal) = &mut postings[i];
                line.slots |= *slots;
                if ix.positions && *ordinal != NONE {
                    p.positions(&mut buf);
                    line.occurrences.extend(buf.iter().map(|&q| (q as usize, *ordinal)));
                }
                if p.advance() != TERMINATED {
                    heap.push(std::cmp::Reverse((p.doc(), i)));
                }
            }
            if line.slots == 0 || !alive.is_none_or(|a| a.is_alive(doc)) {
                continue;
            }
            if let Some(mk) = marked.as_mut() {
                let at = if mk.doc() < doc { mk.seek(doc) } else { mk.doc() };
                if at != doc {
                    continue;
                }
            }
            let Some(position) = columns[ord].position.first(doc).filter(|p| (base..=end).contains(p)) else {
                continue;
            };
            line.position = position;
            // a term twice at one position (a paired reading) is one occurrence
            line.occurrences.sort_unstable();
            line.occurrences.dedup();
            lines.push(line);
        }
    }
    // catalog order across segments (a pair may span a segment boundary)
    lines.sort_by_key(|l| l.position);
    let all = if k == 64 { u64::MAX } else { (1u64 << k) - 1 };
    let mut keep = vec![false; lines.len()];
    for i in 1..lines.len() {
        let (a, b) = (&lines[i - 1], &lines[i]);
        if b.position != a.position + 1 {
            continue;
        }
        let candidate = if ordered {
            // split s: slots 0..s end L, slots s.. start L + 1
            (1..k).any(|s| {
                let low = (1u64 << s) - 1;
                let high = all & !low;
                a.slots & low == low && b.slots & high == high
            })
        } else if min >= k {
            (a.slots | b.slots) & all == all
        } else {
            ((a.slots | b.slots) & all).count_ones() as usize >= min
        };
        if !candidate {
            continue;
        }
        let pair = Pair { position: a.position, left: a.doc, right: b.doc };
        if !line_checks(&pair, columns, pass.inline, input) {
            continue;
        }
        pairs.push(pair);
        keep[i - 1] = true;
        keep[i] = true;
    }
    for (line, keep) in lines.into_iter().zip(keep) {
        if keep {
            occurrences.insert(line.doc, line.occurrences);
        }
    }
    Ok((pairs, occurrences))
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

/// The alive lines holding any of `terms`, from their postings.
/// `(base, end)`: only the lines at positions `base..=end` (bit `i` is
/// position `base + i`).
fn slot_lines(
    ix: &CrossIndex,
    searcher: &Searcher,
    columns: &[LineColumns],
    terms: &[String],
    (base, end): (u64, u64),
    input: &CrossInput<'_>,
) -> Result<SlotLines> {
    let field = ix.text;
    let mut bits = Bits::new((end - base) as usize + 2);
    let mut docs = Vec::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let inverted = segment.inverted_index(field)?;
        let max_doc = segment.max_doc();
        // a range: the docs of its positions (doc order = position order
        // on the one sorted segment)
        let (doc_lo, doc_hi) = match input.range {
            Some(_) => {
                let pos = |d: DocId| columns[ord].position.first(d).unwrap_or(0);
                let lo = partition(max_doc, |d| pos(d) < base);
                let hi = partition(max_doc, |d| pos(d) <= end);
                (lo, hi)
            }
            None => (0, max_doc),
        };
        if doc_lo >= doc_hi {
            continue;
        }
        // the union of the slot's terms (tantivy's own), from `doc_lo`
        let mut postings = Vec::new();
        for t in terms {
            if let Some(p) = inverted.read_postings(&Term::from_field_text(field, t), IndexRecordOption::Basic)? {
                postings.push(p);
            }
        }
        let mut union = SimpleUnion::build(postings);
        if union.doc() < doc_lo {
            union.seek(doc_lo);
        }
        // a vocalized search: unmarked lines take no part
        let mut marked = match input.marked {
            Some(field) => match marked_postings(segment, field)? {
                Some(p) => Some(p),
                None => continue,
            },
            None => None,
        };
        crate::search::searcher::drain_alive(&mut union, segment.alive_bitset(), input.cancel, |doc, alive| {
            if doc >= doc_hi {
                return ControlFlow::Break(());
            }
            if !alive || marked.as_mut().is_some_and(|m| (if m.doc() < doc { m.seek(doc) } else { m.doc() }) != doc) {
                return ControlFlow::Continue(());
            }
            if let Some(position) = columns[ord].position.first(doc).filter(|p| (base..=end).contains(p)) {
                bits.set(position - base);
                docs.push((position, ord as u32, doc));
            }
            ControlFlow::Continue(())
        })?;
    }
    Ok(SlotLines { bits, docs })
}

/// The candidate lines `L` of one way of matching (bitmaps only; None when
/// it can never cross: fewer than two slots required).
fn candidates(slots: &[SlotLines], rule: &CrossRule, nbits: usize) -> Option<Bits> {
    let k = slots.len();
    let ordered = matches!(rule, CrossRule::Proximity(Proximity::Ordered { .. }) | CrossRule::Text { ordered: true });
    if ordered {
        // split s: slots 0..s end L, slots s.. start L + 1
        let mut out = Bits::new(nbits);
        for s in 1..k {
            let mut left = slots[0].bits.clone();
            slots[1..s].iter().for_each(|x| left.and(&x.bits));
            let mut right = slots[s].bits.clone();
            slots[s + 1..].iter().for_each(|x| right.and(&x.bits));
            left.and(&right.shifted_down());
            out.or(&left);
        }
        return Some(out);
    }
    let min = match rule {
        CrossRule::Cover { min } => (*min).min(k),
        _ => k,
    };
    if min < 2 {
        return None; // one word is always on one line: in-line or nothing
    }
    let either: Vec<Bits> = slots
        .iter()
        .map(|s| {
            let mut b = s.bits.clone();
            b.or(&s.bits.shifted_down());
            b
        })
        .collect();
    let mut any_left = Bits::new(nbits);
    slots.iter().for_each(|s| any_left.or(&s.bits));
    let any_right = any_left.shifted_down();
    let mut out = if min >= k {
        let mut all = either[0].clone();
        either[1..].iter().for_each(|b| all.and(b));
        all
    } else {
        let mut union = Bits::new(nbits);
        either.iter().for_each(|b| union.or(b));
        let mut counted = Bits::new(nbits);
        for line in union.ones() {
            if either.iter().filter(|b| b.get(line)).count() >= min {
                counted.set(line);
            }
        }
        counted
    };
    out.and(&any_left);
    out.and(&any_right);
    Some(out)
}

/// The candidates as pairs passing the line checks: `L + 1` exists in the
/// same book, neither line flagged, `L` not an exact in-line hit, `L`'s book
/// in the filter and its section not dropped.
fn pairs(
    slots: &[SlotLines],
    candidates: &Bits,
    base: u64,
    columns: &[LineColumns],
    inline: &HashSet<u64>,
    input: &CrossInput<'_>,
) -> Result<Vec<Pair>> {
    let mut docs: HashMap<u64, (u32, DocId)> = HashMap::new();
    for slot in slots {
        for &(position, seg, doc) in &slot.docs {
            let rel = position - base;
            if candidates.get(rel) || (rel > 0 && candidates.get(rel - 1)) {
                docs.insert(position, (seg, doc));
            }
        }
    }
    let mut out = Vec::new();
    for rel in candidates.ones() {
        let position = base + rel;
        if input.range.is_some_and(|r| position >= r.1) {
            continue; // L + 1 only: the next chunk's line
        }
        let (Some(&left), Some(&right)) = (docs.get(&position), docs.get(&(position + 1))) else { continue };
        let pair = Pair { position, left, right };
        if line_checks(&pair, columns, inline, input) {
            out.push(pair);
        }
    }
    Ok(out)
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
    locator: &mut SnippetWindowLocator,
    cancel: Option<&CancelToken>,
) -> Result<Vec<Pair>> {
    // the pairs' docs, read through the in-line decision's own position
    // reader (issue #21): its term ids map to this matcher's ordinals
    let mut keys: Vec<DocKey> = pairs.iter().flat_map(|p| [p.left, p.right]).map(|d| (d.0, d.1)).collect();
    keys.sort_unstable();
    keys.dedup();
    check(cancel)?;
    let mut source = PositionSource::new(searcher.clone(), ix.text, ix.line_id, std::iter::once(m.prepared), std::iter::empty());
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

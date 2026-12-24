//! A line regex's candidates from the index: the pattern, compiled into the
//! strongest condition on WORD POSITIONS that every matching line meets.
//!
//! The method (Russ Cox's regex-to-index-query, "Regular Expression Matching
//! with a Trigram Index", taken from trigrams to words and their positions):
//! the pattern's syntax tree is walked once into alternatives ([`Shape`]s,
//! an OR), each a chain of word ATOMS in pattern order with the number of
//! word positions allowed between consecutive atoms:
//!
//! - an atom is one word of the line: a fixed word of the pattern, whole or
//!   cut by the pattern on either side (a prefix, suffix or infix of the
//!   line's term, found through the term dictionary or the FM sidecar), or a
//!   word pattern made of letters and letter classes (`[אב]מר`, `\w*ים`),
//!   matched against the term dictionary by an automaton;
//! - between two atoms lies text the pattern matches there; what it can
//!   hold bounds the gap: at least one word apart when it always holds a
//!   separator (a char that ends a word in the index's scanner), at most one
//!   more than the words that can START inside it (unbounded when it
//!   repeats a char that can start a word without limit: `.*`, `\S+`);
//! - `^` / `$`: the first atom is at most [`EDGE_MARKER_WORDS`] (an edge
//!   enumerator such as `(א) `, which Otzaria's `^` skips) plus the words that
//!   can start before it from the line's first position; the last atom at
//!   least that many before the line's last content word (`line_last`, a
//!   per-line fast field the index already holds);
//! - alternation: an OR of the alternatives' chains; a repetition: one copy's
//!   chain, the further copies widen the gap after it; an optional part only
//!   widens the gap; a part too costly to expand (the alternatives multiply
//!   past [`MAX_ALTERNATIVES`]) is kept only as the text it spans.
//!
//! The search side (`line_regex_search`) gives each atom its index terms;
//! an atom that names too many terms or postings to narrow anything is
//! dropped from its chain and the gaps around it add up (the condition stays
//! necessary, only weaker). A line is a candidate when some chain's atoms
//! sit at positions that meet every bound (positional postings,
//! [`ShapeQuery`]). The host's text check then only CONFIRMS the candidates:
//! by construction every line the pattern matches is one (a property test
//! compares the candidates with a brute-force regex over every line).
//!
//! Soundness rests on the line view of the pattern (`line::LineView`) having
//! the index scanner's word breaks: every view char that can start a word
//! starts one in the scanner unless a word char, quote or transparent char
//! precedes it, and every other char (a separator) ends a word. Paired
//! readings `(X) [Y]` give two words one position: when the pattern can match
//! a bracket, no gap has a lower bound.
//!
//! Lines built of parts (`LineFields::text_parts`): the view keeps each part
//! break (U+001F) as a separator char, and the index moves the next part's
//! words [`crate::LINE_PART_GAP`] positions on, so a stretch that can match
//! the break (`.`, `[^ ]`, `\W`) bounds no word count there
//! ([`Shape::across_parts`]).

use regex_syntax::hir::{Class, Hir, HirKind, Look, Repetition};

use crate::search::_doc_union::DocUnion;
use crate::tokenizer::character_classifier::{is_quote, is_transparent, is_word_char, is_word_mark};
use crate::tokenizer::html_tokenizer::LINE_PART_BREAK;

/// The most alternatives one pattern expands into; a part that would pass
/// it counts only as the text it spans.
pub const MAX_ALTERNATIVES: usize = 32;

/// The words of a line-edge enumerator (`(x)`, `[x]`, `{x}`: at most five
/// marker chars, so at most two words) that `^` / `$` hold past.
pub const EDGE_MARKER_WORDS: u32 = 2;

/// One word of a chain: its term pattern and where the pattern bounds it.
#[derive(Clone, Debug)]
pub struct Atom {
    /// The word as plain text (lowercase, quotes removed) when the pattern
    /// spells it out: its terms may come from the FM sidecar.
    pub text: Option<String>,
    /// The term's pattern (letters and letter classes), for the dictionary walk.
    pub pattern: Hir,
    /// The line's term starts (ends) where the atom does: a separator, or
    /// the line's edge, comes right before (after) it.
    pub start: bool,
    pub end: bool,
}

/// A gap's bounds: the positions from one atom to the next (`lo..=hi`, hi
/// None: unbounded).
pub type Gap = (u32, Option<u32>);

/// One alternative of the condition: atoms in pattern order.
#[derive(Clone, Debug)]
pub struct Shape {
    pub atoms: Vec<Atom>,
    /// `gaps[i]`: from `atoms[i]` to `atoms[i + 1]`.
    pub gaps: Vec<Gap>,
    /// `^`: the first atom's position is at most this.
    pub start_max: Option<u32>,
    /// `$`: the last atom's position is at least the line's last content
    /// word's position minus this.
    pub end_slack: Option<u32>,
    /// `gap_breaks[i]`: the text between `atoms[i]` and `atoms[i + 1]` can
    /// hold a part break (U+001F); `start_break`: the text before the first
    /// atom can ([`Shape::across_parts`]).
    pub gap_breaks: Vec<bool>,
    pub start_break: bool,
}

impl Shape {
    /// The shape on an index of lines built of parts (`LineFields::text_parts`):
    /// a line regex runs on the joined text, where each part break (U+001F,
    /// a separator in the line view) moves the next part's words
    /// [`crate::LINE_PART_GAP`] positions on. A gap (or the text before a
    /// `^`'s first atom) that can hold a break has no upper bound there;
    /// lower bounds stay (a break only adds positions). Chains inside one
    /// part keep their bounds. `$` needs nothing: the line's `line_last` is
    /// its first part's last content word, so the end check is one-sided
    /// there: a last atom in a later part (1024 positions on) always passes,
    /// and one in the first part has every first-part word after it inside
    /// the matched tail, which `end_slack` counts (a superset either way).
    pub fn across_parts(&self) -> Shape {
        let mut out = self.clone();
        for (gap, crosses) in out.gaps.iter_mut().zip(&self.gap_breaks) {
            if *crosses {
                gap.1 = None;
            }
        }
        if self.start_break {
            out.start_max = None;
        }
        out
    }
}

/// The pattern's top-level elements (as `LinePlan::new` takes them) into
/// its alternatives; empty when the pattern bounds no word (no atom).
pub fn compile(elements: &[Hir]) -> Vec<Shape> {
    let whole = Hir::concat(elements.to_vec());
    let pairs = may_match_bracket(&whole);
    let mut shapes = Vec::new();
    for chain in chains(&whole) {
        let shape = shape_of(merge_pieces(chain), pairs);
        if shape.atoms.is_empty() {
            // an alternative with no word: no word bounds every match
            return Vec::new();
        }
        shapes.push(shape);
    }
    shapes
}

/// What a stretch of the pattern can span, in the scanner's terms.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    min_len: u32,
    max_len: Option<u32>,
    /// Chars that can start a word (an upper bound; None: unbounded).
    word_chars: Option<u32>,
    /// Every match holds a separator.
    must_sep: bool,
    /// Every non-empty match starts (ends) with a separator.
    first_sep: bool,
    last_sep: bool,
    /// No match holds a separator or a quote: whatever its length, the
    /// scanner reads it as part of one word (at most one word starts in it).
    joins: bool,
    /// Some match holds [`LINE_PART_BREAK`] (U+001F, kept as a char in the
    /// line view): on an index of lines built of parts the positions jump
    /// [`crate::LINE_PART_GAP`] there, so no word count bounds the stretch.
    part_break: bool,
}

impl Span {
    fn empty() -> Span {
        Span {
            min_len: 0,
            max_len: Some(0),
            word_chars: Some(0),
            must_sep: false,
            first_sep: true,
            last_sep: true,
            joins: true,
            part_break: false,
        }
    }


    /// The words that can start inside a match: each needs a char that can
    /// start one, and no two start next to each other.
    pub fn max_starts(&self) -> Option<u32> {
        let starts = match (self.word_chars, self.max_len) {
            (Some(w), Some(l)) => Some(w.min(l.div_ceil(2))),
            (Some(w), None) => Some(w),
            (None, Some(l)) => Some(l.div_ceil(2)),
            (None, None) => None,
        };
        if self.joins {
            // one word at most, however long
            return Some(starts.map_or(1, |s| s.min(1)));
        }
        starts
    }

    fn can_be_empty(&self) -> bool {
        self.min_len == 0
    }

    fn always_empty(&self) -> bool {
        self.max_len == Some(0)
    }

    fn then(self, b: Span) -> Span {
        let add = |x: Option<u32>, y: Option<u32>| Some(x?.saturating_add(y?));
        Span {
            min_len: self.min_len.saturating_add(b.min_len),
            max_len: add(self.max_len, b.max_len),
            word_chars: add(self.word_chars, b.word_chars),
            must_sep: self.must_sep || b.must_sep,
            first_sep: if self.always_empty() {
                b.first_sep
            } else if self.can_be_empty() {
                self.first_sep && b.first_sep
            } else {
                self.first_sep
            },
            last_sep: if b.always_empty() {
                self.last_sep
            } else if b.can_be_empty() {
                self.last_sep && b.last_sep
            } else {
                b.last_sep
            },
            joins: self.joins && b.joins,
            part_break: self.part_break || b.part_break,
        }
    }

    fn or(self, b: Span) -> Span {
        let max = |x: Option<u32>, y: Option<u32>| Some(x?.max(y?));
        Span {
            min_len: self.min_len.min(b.min_len),
            max_len: max(self.max_len, b.max_len),
            word_chars: max(self.word_chars, b.word_chars),
            must_sep: self.must_sep && b.must_sep,
            first_sep: (self.always_empty() || self.first_sep) && (b.always_empty() || b.first_sep),
            last_sep: (self.always_empty() || self.last_sep) && (b.always_empty() || b.last_sep),
            joins: self.joins && b.joins,
            part_break: self.part_break || b.part_break,
        }
    }
}

/// A char that can start a word in the scanner (a letter or digit).
fn starts_word(c: char) -> bool {
    is_word_char(c) && !is_word_mark(c)
}

/// A char that ends a word in the scanner (not a word char, quote or
/// transparent char).
fn is_sep(c: char) -> bool {
    !(is_word_char(c) || is_quote(c) || is_transparent(c))
}

fn literal(hir: &Hir) -> Option<&str> {
    match hir.kind() {
        HirKind::Literal(lit) => std::str::from_utf8(&lit.0).ok(),
        _ => None,
    }
}

/// The chars a class can match, as (can start a word, every char a
/// separator, only chars that start words, a separator or quote among them);
/// stops reading as soon as the answers are known.
fn class_kinds(class: &Class) -> (bool, bool, bool, bool) {
    let ranges: Vec<(char, char)> = match class {
        Class::Unicode(c) => c.ranges().iter().map(|r| (r.start(), r.end())).collect(),
        Class::Bytes(c) => c.ranges().iter().map(|r| (char::from(r.start()), char::from(r.end()))).collect(),
    };
    let (mut word, mut all_sep, mut only_word, mut breaks) = (false, true, true, false);
    'outer: for (a, b) in ranges {
        for c in a..=b {
            if starts_word(c) {
                word = true;
                all_sep = false;
            } else {
                if !is_sep(c) {
                    all_sep = false;
                }
                if is_sep(c) || is_quote(c) {
                    breaks = true;
                }
                // a mark is dropped from the view: it never matches there
                if !is_word_mark(c) {
                    only_word = false;
                }
            }
            if word && !all_sep && !only_word && breaks {
                break 'outer;
            }
        }
    }
    (word, all_sep, only_word && word, breaks)
}

/// What `hir` can span ([`Span`]).
pub fn span(hir: &Hir) -> Span {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => Span::empty(),
        HirKind::Literal(_) => {
            let text = literal(hir).unwrap_or_default();
            let chars: Vec<char> = text.chars().collect();
            Span {
                min_len: chars.len() as u32,
                max_len: Some(chars.len() as u32),
                word_chars: Some(chars.iter().filter(|c| starts_word(**c)).count() as u32),
                must_sep: chars.iter().any(|c| is_sep(*c)),
                first_sep: chars.first().is_none_or(|c| is_sep(*c)),
                last_sep: chars.last().is_none_or(|c| is_sep(*c)),
                joins: !chars.iter().any(|c| is_sep(*c) || is_quote(*c)),
                part_break: chars.contains(&LINE_PART_BREAK),
            }
        }
        HirKind::Class(class) => {
            let (word, all_sep, _, breaks) = class_kinds(class);
            Span {
                min_len: 1,
                max_len: Some(1),
                word_chars: Some(u32::from(word)),
                must_sep: all_sep,
                first_sep: all_sep,
                last_sep: all_sep,
                joins: !breaks,
                part_break: class_has(class, LINE_PART_BREAK),
            }
        }
        HirKind::Repetition(rep) => {
            let sub = span(&rep.sub);
            let times = |x: Option<u32>| match (x, rep.max) {
                (Some(0), _) => Some(0),
                (Some(x), Some(m)) => Some(x.saturating_mul(m)),
                _ => None,
            };
            Span {
                min_len: sub.min_len.saturating_mul(rep.min),
                max_len: times(sub.max_len),
                word_chars: times(sub.word_chars),
                must_sep: rep.min >= 1 && sub.must_sep,
                first_sep: sub.first_sep,
                last_sep: sub.last_sep,
                joins: sub.joins,
                part_break: sub.part_break && rep.max != Some(0),
            }
        }
        HirKind::Capture(capture) => span(&capture.sub),
        HirKind::Concat(subs) => subs.iter().fold(Span::empty(), |acc, s| acc.then(span(s))),
        HirKind::Alternation(subs) => {
            let mut it = subs.iter().map(span);
            let first = it.next().unwrap_or_else(Span::empty);
            it.fold(first, Span::or)
        }
    }
}

/// True when `class` holds `c`.
fn class_has(class: &Class, c: char) -> bool {
    match class {
        Class::Unicode(u) => u.ranges().iter().any(|r| r.start() <= c && c <= r.end()),
        Class::Bytes(b) => u8::try_from(c).is_ok_and(|c| b.ranges().iter().any(|r| r.start() <= c && c <= r.end())),
    }
}

/// True when `hir` can match `(` or `[` (a paired reading can then join two
/// words at one position).
fn may_match_bracket(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Literal(_) => literal(hir).is_some_and(|t| t.contains(['(', '['])),
        HirKind::Class(Class::Unicode(c)) => c.ranges().iter().any(|r| ['(', '['].iter().any(|b| r.start() <= *b && *b <= r.end())),
        HirKind::Class(Class::Bytes(c)) => c.ranges().iter().any(|r| b"([".iter().any(|b| r.start() <= *b && *b <= r.end())),
        HirKind::Repetition(rep) => may_match_bracket(&rep.sub),
        HirKind::Capture(capture) => may_match_bracket(&capture.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().any(may_match_bracket),
        HirKind::Empty | HirKind::Look(_) => false,
    }
}

/// One element of a chain.
#[derive(Clone, Debug)]
enum Elem {
    /// A word spelled out by a literal, whole (quote or transparent chars
    /// inside it: not merged with letter pieces around it).
    Word(String),
    /// Letters, or a class (or repetition) of chars that start words only:
    /// inside one word, merged with the pieces next to it.
    Piece(Hir),
    Gap(Span),
    Start,
    End,
}

/// A class, or a repetition of one, whose chars all start words.
fn is_piece(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Class(class) => class_kinds(class).2,
        HirKind::Repetition(rep) => is_piece(&rep.sub),
        HirKind::Capture(capture) => is_piece(&capture.sub),
        HirKind::Literal(_) => literal(hir).is_some_and(|t| !t.is_empty() && t.chars().all(starts_word)),
        _ => false,
    }
}

fn product(a: Vec<Vec<Elem>>, b: &[Vec<Elem>]) -> Vec<Vec<Elem>> {
    let mut out = Vec::with_capacity(a.len() * b.len());
    for x in &a {
        for y in b {
            let mut z = x.clone();
            z.extend(y.iter().cloned());
            out.push(z);
        }
    }
    out
}

/// The alternatives of `hir`, each a chain of elements.
fn chains(hir: &Hir) -> Vec<Vec<Elem>> {
    match hir.kind() {
        HirKind::Empty => vec![Vec::new()],
        HirKind::Look(Look::Start) => vec![vec![Elem::Start]],
        HirKind::Look(Look::End) => vec![vec![Elem::End]],
        HirKind::Look(_) => vec![Vec::new()],
        HirKind::Literal(_) => vec![literal_elems(literal(hir).unwrap_or_default())],
        HirKind::Class(_) => vec![vec![if is_piece(hir) { Elem::Piece(hir.clone()) } else { Elem::Gap(span(hir)) }]],
        HirKind::Capture(capture) => chains(&capture.sub),
        HirKind::Repetition(rep) => {
            if is_piece(hir) {
                return vec![vec![Elem::Piece(hir.clone())]];
            }
            if rep.min == 0 {
                return vec![vec![Elem::Gap(span(hir))]];
            }
            let one = chains(&rep.sub);
            if rep.max == Some(1) {
                return one;
            }
            // one copy holds the words; the further ones widen the gap after it
            let rest = Hir::repetition(Repetition { min: 0, max: rep.max.map(|m| m - 1), greedy: rep.greedy, sub: rep.sub.clone() });
            product(one, &[vec![Elem::Gap(span(&rest))]])
        }
        HirKind::Concat(subs) => {
            // adjacent literals as one text (a word may run across them)
            let mut merged: Vec<Hir> = Vec::with_capacity(subs.len());
            let mut text = String::new();
            for sub in subs {
                if let Some(t) = literal(sub) {
                    text.push_str(t);
                    continue;
                }
                if !text.is_empty() {
                    merged.push(Hir::literal(std::mem::take(&mut text).into_bytes()));
                }
                merged.push(sub.clone());
            }
            if !text.is_empty() {
                merged.push(Hir::literal(text.into_bytes()));
            }
            let mut out = vec![Vec::new()];
            for sub in &merged {
                let alts = chains(sub);
                out = if out.len() * alts.len() > MAX_ALTERNATIVES {
                    // too many to expand: this part is only the text it spans
                    product(out, &[vec![Elem::Gap(span(sub))]])
                } else {
                    product(out, &alts)
                };
            }
            out
        }
        HirKind::Alternation(subs) => {
            let mut out = Vec::new();
            for sub in subs {
                out.extend(chains(sub));
                if out.len() > MAX_ALTERNATIVES {
                    return vec![vec![Elem::Gap(span(hir))]];
                }
            }
            out
        }
    }
}

/// A literal's elements: its separators as gaps, its words as pieces (plain
/// letters) or whole words (quotes or transparent chars inside, read by the
/// scanner itself: a quote run can split them).
fn literal_elems(text: &str) -> Vec<Elem> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut seps = String::new();
    let flush_run = |run: &mut String, out: &mut Vec<Elem>| {
        if run.is_empty() {
            return;
        }
        if run.chars().all(starts_word) {
            out.push(Elem::Piece(Hir::literal(run.to_lowercase().into_bytes())));
        } else {
            let mut words: Vec<(String, usize, bool)> = Vec::new();
            crate::tokenizer::html_tokenizer::scan_with(run, false, |w, s| {
                words.push((w.chars().filter(|c| !is_quote(*c)).collect(), s.position, s.byte_start == 0 && s.byte_end == run.len()));
            });
            // a run of only quotes / transparent chars: no word, the text it spans
            if words.is_empty() {
                out.push(Elem::Gap(span(&Hir::literal(run.as_bytes().to_vec()))));
            }
            let mut last: Option<usize> = None;
            for (w, position, _) in words {
                if let Some(p) = last {
                    // the quote run between: no start inside, maybe the same position
                    if position > p {
                        out.push(Elem::Gap(Span {
                            min_len: 1,
                            max_len: None,
                            word_chars: Some(0),
                            must_sep: false,
                            first_sep: false,
                            last_sep: false,
                            joins: false,
                            part_break: false,
                        }));
                    } else {
                        continue;
                    }
                }
                last = Some(position);
                out.push(Elem::Word(w));
            }
        }
        run.clear();
    };
    for c in text.chars() {
        if is_sep(c) {
            flush_run(&mut run, &mut out);
            seps.push(c);
        } else {
            if !seps.is_empty() {
                out.push(Elem::Gap(span(&Hir::literal(std::mem::take(&mut seps).into_bytes()))));
            }
            run.push(c);
        }
    }
    flush_run(&mut run, &mut out);
    if !seps.is_empty() {
        out.push(Elem::Gap(span(&Hir::literal(seps.into_bytes()))));
    }
    out
}

/// Adjacent pieces as one word; a piece next to a whole word stays text
/// (the scanner's own reading of the whole word decides there).
#[derive(Debug)]
enum Item {
    Atom { text: Option<String>, pattern: Hir },
    Gap(Span),
    Start,
    End,
}

fn merge_pieces(chain: Vec<Elem>) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let mut pieces: Vec<Hir> = Vec::new();
    let flush = |pieces: &mut Vec<Hir>, out: &mut Vec<Item>| {
        if pieces.is_empty() {
            return;
        }
        let text: Option<String> = pieces.iter().map(|p| literal(p).map(str::to_string)).collect();
        let pattern = Hir::concat(std::mem::take(pieces));
        // letters that may be absent are no word the line must hold: only
        // the text they span
        let spanned = span(&pattern);
        if spanned.can_be_empty() {
            out.push(Item::Gap(spanned));
            return;
        }
        out.push(Item::Atom { text, pattern });
    };
    for (i, e) in chain.iter().enumerate() {
        match e {
            Elem::Piece(h) => {
                let glued_to_word = |j: Option<&Elem>| matches!(j, Some(Elem::Word(_)));
                if glued_to_word(i.checked_sub(1).and_then(|j| chain.get(j))) || glued_to_word(chain.get(i + 1)) {
                    flush(&mut pieces, &mut out);
                    out.push(Item::Gap(span(h)));
                } else {
                    pieces.push(h.clone());
                }
            }
            Elem::Word(w) => {
                flush(&mut pieces, &mut out);
                let text = w.to_lowercase();
                out.push(Item::Atom { pattern: Hir::literal(text.clone().into_bytes()), text: Some(text) });
            }
            Elem::Gap(s) => {
                flush(&mut pieces, &mut out);
                out.push(Item::Gap(*s));
            }
            Elem::Start => {
                flush(&mut pieces, &mut out);
                out.push(Item::Start);
            }
            Elem::End => {
                flush(&mut pieces, &mut out);
                out.push(Item::End);
            }
        }
    }
    flush(&mut pieces, &mut out);
    out
}

/// A chain's atoms and their bounds.
fn shape_of(items: Vec<Item>, pairs: bool) -> Shape {
    let mut shape = Shape {
        atoms: Vec::new(),
        gaps: Vec::new(),
        start_max: None,
        end_slack: None,
        gap_breaks: Vec::new(),
        start_break: false,
    };
    // the text since the last atom (or the chain's start)
    let mut acc = Span::empty();
    // before the first atom: a `^` with only `acc` since
    let mut anchored = false;
    // after the last atom: a `$` seen, with the text between
    let mut ended: Option<Span> = None;
    let bounded_after = |acc: &Span, edge: bool| {
        if acc.always_empty() {
            edge
        } else if acc.can_be_empty() {
            edge && acc.first_sep
        } else {
            acc.first_sep
        }
    };
    let bounded_before = |acc: &Span, edge: bool| {
        if acc.always_empty() {
            edge
        } else if acc.can_be_empty() {
            edge && acc.last_sep
        } else {
            acc.last_sep
        }
    };
    for item in items {
        match item {
            Item::Gap(s) => {
                if ended.is_none() {
                    acc = acc.then(s);
                }
            }
            Item::Start => {
                // `^` holds only at the text's start: nothing matched before it
                if shape.atoms.is_empty() {
                    anchored = true;
                    acc = Span::empty();
                }
            }
            Item::End => {
                if !shape.atoms.is_empty() && ended.is_none() {
                    ended = Some(acc);
                }
            }
            Item::Atom { text, pattern } => {
                if ended.is_some() {
                    // a word after `$`: never matches; drop the end bound
                    ended = None;
                }
                let start = bounded_before(&acc, shape.atoms.is_empty() && anchored);
                if let Some(prev) = shape.atoms.last_mut() {
                    prev.end = bounded_after(&acc, false);
                    let lo = u32::from(!pairs && acc.must_sep);
                    shape.gaps.push((lo, acc.max_starts().map(|m| m + 1)));
                    shape.gap_breaks.push(acc.part_break);
                } else if anchored {
                    shape.start_max = acc.max_starts().map(|m| m + EDGE_MARKER_WORDS);
                    shape.start_break = acc.part_break;
                }
                shape.atoms.push(Atom { text, pattern, start, end: false });
                acc = Span::empty();
            }
        }
    }
    if let Some(last) = shape.atoms.last_mut() {
        if let Some(tail) = ended {
            last.end = bounded_after(&tail, true);
            shape.end_slack = tail.max_starts().map(|m| m + EDGE_MARKER_WORDS);
        } else {
            last.end = false;
        }
    }
    shape
}

/// `shape` without the atoms `keep` leaves out (they named too much to
/// narrow): the gaps around a dropped atom add up, and an edge bound moves
/// past it. None when no atom is left (the shape bounds nothing).
pub fn without(shape: &Shape, keep: &[bool]) -> Option<Shape> {
    let add = |a: Gap, b: Gap| -> Gap { (a.0 + b.0, a.1.zip(b.1).map(|(x, y)| x + y)) };
    let mut out = Shape {
        atoms: Vec::new(),
        gaps: Vec::new(),
        start_max: shape.start_max,
        end_slack: shape.end_slack,
        gap_breaks: Vec::new(),
        start_break: shape.start_break,
    };
    // from the last kept atom (or the line's start) to here, and whether a part break can be in it
    let mut pending: Option<(Gap, bool)> = None;
    for (i, atom) in shape.atoms.iter().enumerate() {
        if i > 0 {
            let g = (shape.gaps[i - 1], shape.gap_breaks.get(i - 1).copied().unwrap_or(false));
            pending = Some(pending.map_or(g, |p| (add(p.0, g.0), p.1 || g.1)));
        }
        if keep[i] {
            if out.atoms.is_empty() {
                // dropped atoms before it: the start bound moves by their gaps
                if let Some((p, crosses)) = pending {
                    out.start_max = out.start_max.zip(p.1).map(|(m, h)| m + h);
                    out.start_break |= crosses;
                }
            } else {
                let (gap, crosses) = pending.expect("a gap after an atom");
                out.gaps.push(gap);
                out.gap_breaks.push(crosses);
            }
            out.atoms.push(atom.clone());
            pending = Some(((0, Some(0)), false));
        }
    }
    if out.atoms.is_empty() {
        return None;
    }
    // dropped atoms after the last kept one: the end bound moves by their gaps
    let last_kept = keep.iter().rposition(|k| *k).expect("one kept");
    if last_kept + 1 < shape.atoms.len() {
        let mut tail: Gap = (0, Some(0));
        for g in &shape.gaps[last_kept..] {
            tail = add(tail, *g);
        }
        out.end_slack = out.end_slack.zip(tail.1).map(|(s, h)| s + h);
    }
    Some(out)
}

/// The positions check of one shape: `positions[i]` = the sorted positions
/// of `atoms[i]`'s terms in the line; `line_last` = the line's last content
/// word's position + 1 (0: none, or unknown).
pub fn positions_fit(shape: &Shape, positions: &[Vec<u32>], line_last: u64) -> bool {
    let mut cur: Vec<u32> = match shape.start_max {
        Some(m) => positions[0].iter().copied().take_while(|p| *p <= m).collect(),
        None => positions[0].clone(),
    };
    for (i, (lo, hi)) in shape.gaps.iter().enumerate() {
        if cur.is_empty() {
            return false;
        }
        let mut next = Vec::new();
        let mut j = 0;
        for &p in &positions[i + 1] {
            // some q in cur with lo <= p - q <= hi
            let min_q = hi.map_or(0, |h| p.saturating_sub(h));
            while j < cur.len() && cur[j] < min_q {
                j += 1;
            }
            // the smallest such q is the best: the farthest from p
            if j < cur.len() && cur[j].saturating_add(*lo) <= p {
                next.push(p);
            }
        }
        cur = next;
    }
    let Some(&last) = cur.last() else { return false };
    match shape.end_slack {
        Some(slack) if line_last > 0 => u64::from(last) + u64::from(slack) + 1 >= line_last,
        _ => true,
    }
}

/// The lines where one [`Shape`]'s atoms sit as it bounds them: each atom's
/// terms (index term bytes) read with positions, the docs holding every atom
/// intersected (rarest first), then their positions checked
/// ([`positions_fit`]). `line_last`: the per-line fast field `$` reads.
#[derive(Clone, Debug)]
pub struct ShapeQuery {
    pub field: tantivy::schema::Field,
    pub line_last: Option<String>,
    pub shape: Shape,
    pub terms: Vec<Vec<Vec<u8>>>,
}

impl tantivy::query::Query for ShapeQuery {
    fn weight(&self, _: tantivy::query::EnableScoring<'_>) -> tantivy::Result<Box<dyn tantivy::query::Weight>> {
        Ok(Box::new(self.clone()))
    }
}

impl tantivy::query::Weight for ShapeQuery {
    fn scorer(&self, reader: &tantivy::SegmentReader, _boost: tantivy::Score) -> tantivy::Result<Box<dyn tantivy::query::Scorer>> {
        let inverted = reader.inverted_index(self.field)?;
        let mut unions = Vec::with_capacity(self.terms.len());
        for terms in &self.terms {
            let mut postings = Vec::new();
            for t in terms {
                if let Some(info) = inverted.terms().get(t)? {
                    postings.push(inverted.read_postings_from_terminfo(&info, tantivy::schema::IndexRecordOption::WithFreqsAndPositions)?);
                }
            }
            if postings.is_empty() {
                return Ok(Box::new(tantivy::query::EmptyScorer));
            }
            unions.push(DocUnion::new(postings).expect("postings checked not empty"));
        }
        let line_last = match &self.line_last {
            Some(name) if self.shape.end_slack.is_some() => reader.fast_fields().u64(name).ok(),
            _ => None,
        };
        // the rarest atom leads the intersection
        let mut lead: Vec<usize> = (0..unions.len()).collect();
        lead.sort_by_key(|i| unions[*i].docs());
        let mut scorer = ShapeScorer {
            unions,
            lead,
            shape: self.shape.clone(),
            line_last,
            positions: Vec::new(),
            doc: 0,
            checking: true,
            seen: 0,
            kept: 0,
        };
        let first = scorer.unions[scorer.lead[0]].doc();
        scorer.doc = scorer.settle(first);
        Ok(Box::new(scorer))
    }

    fn explain(&self, _reader: &tantivy::SegmentReader, _doc: tantivy::DocId) -> tantivy::Result<tantivy::query::Explanation> {
        Ok(tantivy::query::Explanation::new("ShapeQuery", 1.0))
    }
}

struct ShapeScorer {
    unions: Vec<DocUnion>,
    lead: Vec<usize>,
    shape: Shape,
    line_last: Option<tantivy::columnar::Column<u64>>,
    positions: Vec<Vec<u32>>,
    doc: tantivy::DocId,
    /// Positions are still read: off once the check is seen to keep nearly
    /// every line holding the atoms ([`CHECK_SAMPLE`], [`CHECK_KEEPS`]):
    /// there it saves the host few texts and costs more than it saves, so
    /// the rest of the segment's lines are named as the word clauses name
    /// them (never more than without positions).
    checking: bool,
    /// Lines holding every atom the check decided, and those it kept.
    seen: u32,
    kept: u32,
}

/// Lines decided before the check may be turned off.
const CHECK_SAMPLE: u32 = 1024;
/// The share of lines kept (in sixteenths) at which it is turned off: a
/// line the check drops saves the host a text and a regex run, ~10x the
/// check's cost per line (typespeed runs), so it pays while it drops more
/// than ~1 line in 16.
const CHECK_KEEPS: u32 = 15;

impl ShapeScorer {
    /// The first doc at or after `target` where every atom is and the
    /// positions fit (TERMINATED: none).
    fn settle(&mut self, mut target: tantivy::DocId) -> tantivy::DocId {
        loop {
            if target == tantivy::TERMINATED {
                return target;
            }
            // leapfrog: every union on one doc; `$` is checked as soon as the
            // last atom is there (its positions against `line_last`), before
            // the unions after it in the order move: a line ruled out there
            // costs no other atom's seek or positions
            let n = self.unions.len();
            self.positions.resize_with(n, Vec::new);
            let mut agreed = true;
            let mut end_read = false;
            let mut last = 0;
            for k in 0..self.lead.len() {
                let i = self.lead[k];
                let u = &mut self.unions[i];
                let d = if u.doc() < target { u.seek(target) } else { u.doc() };
                if d != target {
                    target = d;
                    agreed = false;
                    break;
                }
                if i == n - 1 && self.checking {
                    if let (Some(slack), Some(column)) = (self.shape.end_slack, self.line_last.as_ref()) {
                        // a column every line holds: its value by doc, no row lookup
                        last = match column.index {
                            tantivy::columnar::ColumnIndex::Full => column.values.get_val(target),
                            _ => column.first(target).unwrap_or(0),
                        };
                        if last > 0 {
                            end_read = true;
                            self.positions[i].clear();
                            self.unions[i].positions(&mut self.positions[i]);
                            if self.positions[i].last().is_none_or(|p| u64::from(*p) + u64::from(slack) + 1 < last) {
                                self.seen += 1;
                                agreed = false;
                                // this doc is out: on from the next
                                target += 1;
                                break;
                            }
                        }
                    }
                }
            }
            if !agreed {
                continue;
            }
            if !self.checking {
                return target;
            }
            self.seen += 1;
            if self.chain_fits(last, end_read) {
                self.kept += 1;
                if self.seen >= CHECK_SAMPLE && self.kept * 16 >= self.seen * CHECK_KEEPS {
                    self.checking = false;
                }
                return target;
            }
            let u = &mut self.unions[self.lead[0]];
            target = u.advance();
        }
    }
}

impl ShapeScorer {
    /// [`positions_fit`] reading each atom's positions only when the chain
    /// gets to it (`last_read`: the last atom's are read already): a line
    /// ruled out at an early atom reads no later one's.
    fn chain_fits(&mut self, line_last: u64, last_read: bool) -> bool {
        let n = self.unions.len();
        let read = |this: &mut Self, i: usize| {
            if i + 1 < n || !last_read {
                this.positions[i].clear();
                this.unions[i].positions(&mut this.positions[i]);
            }
        };
        read(self, 0);
        let mut cur: Vec<u32> = match self.shape.start_max {
            Some(m) => self.positions[0].iter().copied().take_while(|p| *p <= m).collect(),
            None => self.positions[0].clone(),
        };
        for i in 0..self.shape.gaps.len() {
            if cur.is_empty() {
                return false;
            }
            read(self, i + 1);
            let (lo, hi) = self.shape.gaps[i];
            let mut next = Vec::new();
            let mut j = 0;
            for &p in &self.positions[i + 1] {
                let min_q = hi.map_or(0, |h| p.saturating_sub(h));
                while j < cur.len() && cur[j] < min_q {
                    j += 1;
                }
                if j < cur.len() && cur[j].saturating_add(lo) <= p {
                    next.push(p);
                }
            }
            cur = next;
        }
        let Some(&last) = cur.last() else { return false };
        match self.shape.end_slack {
            Some(slack) if line_last > 0 => u64::from(last) + u64::from(slack) + 1 >= line_last,
            _ => true,
        }
    }
}

impl tantivy::DocSet for ShapeScorer {
    fn advance(&mut self) -> tantivy::DocId {
        if self.doc == tantivy::TERMINATED {
            return self.doc;
        }
        let next = self.unions[self.lead[0]].advance();
        self.doc = self.settle(next);
        self.doc
    }

    fn seek(&mut self, target: tantivy::DocId) -> tantivy::DocId {
        if self.doc >= target {
            return self.doc;
        }
        self.doc = self.settle(target);
        self.doc
    }

    fn doc(&self) -> tantivy::DocId {
        self.doc
    }

    fn size_hint(&self) -> u32 {
        self.unions[self.lead[0]].docs()
    }
}

impl tantivy::query::Scorer for ShapeScorer {
    fn score(&mut self) -> tantivy::Score {
        1.0
    }
}

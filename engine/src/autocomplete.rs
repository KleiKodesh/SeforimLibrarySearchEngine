//! Autocomplete: the words that follow what the user is typing, shown only
//! when one continuation is left.
//!
//! The query is the typed words with the last one as a prefix (`word word
//! pre*`). The index answers which lines hold all of them; the count runs
//! inside the intersection and kills it one line past the limit, so a common
//! phrase costs a few postings blocks and no text. Under the limit the host
//! feeds those lines' texts, and the texts decide the rest: the words
//! adjacent and in order, and whether every place continues the same way. An
//! index without positions is enough.
//!
//! **Ranks.** The host gives the places to look in order (the source typed
//! before, the open book, its commentaries, then the base books from the most
//! basic one down, then everything). The first rank holding the phrase
//! decides: a lower one is taken to quote it.
//!
//! **Anchors.** The phrase may start at any of the last typed words ("as it
//! says: In the beginning"), so each start is matched on its own, the longest
//! first.
//!
//! **Narrowing.** Typing on can only drop matches. Each anchor keeps its state
//! per typed step: a killed match goes on from where it stopped, a decided one
//! is filtered from the texts already held, and deleting a letter returns to
//! the step before.
//!
//! **Work.** One call does a bounded amount of work on the calling thread
//! ([`CompletionOptions::work_limit`]): two common words that rarely meet could
//! otherwise read their whole postings without reaching the line limit. Past
//! it the match pauses, and goes on with the next call.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::text_html_word_scanner::TextTokens;
use crate::search_wildcard::{WildcardAutomaton, WildcardPattern};
use serde::{Deserialize, Serialize};
use tantivy::columnar::Column;
use tantivy::postings::{SegmentPostings, TermInfo};
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, InvertedIndexReader, Searcher, TERMINATED};

use crate::search::HitScope;
use crate::{CancelToken, LineIndex, Result};

/// A half-typed word standing for more terms than this is left to the texts:
/// opening its postings would cost more than the lines it rules out.
const MAX_PREFIX_TERMS: usize = 1024;
/// How many of the last typed words may start a phrase.
const MAX_ANCHORS: usize = 8;
/// Typed steps kept per anchor (deleting further back matches afresh).
const MAX_STEPS: usize = 32;
/// Dictionary lookups kept (words by segment).
const MAX_KEPT_TERMS: usize = 512;
/// What opening one term's postings counts for, in docs read.
const OPEN_WORK: u64 = 64;

/// One place to look, as the search's own filters; both None = everywhere.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompletionRank {
    #[serde(default)]
    pub books: Option<Vec<u64>>,
    /// Catalog positions, inclusive.
    #[serde(default)]
    pub position_ranges: Option<Vec<(u64, u64)>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompletionOptions {
    /// Where to look, the deciding place first.
    pub ranks: Vec<CompletionRank>,
    /// Lines holding all the words past which the match is killed.
    pub line_limit: usize,
    /// Finished words needed before anything is looked up.
    pub min_words: usize,
    /// Words offered at most (the rest of the half-typed one included).
    pub max_words: usize,
    /// Docs read at most in one call, before the match pauses.
    pub work_limit: u64,
}

impl Default for CompletionOptions {
    fn default() -> Self {
        CompletionOptions { ranks: vec![CompletionRank::default()], line_limit: 50, min_words: 2, max_words: 8, work_limit: 2_000_000 }
    }
}

/// The one continuation left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Completion {
    /// A line holding it.
    pub line_id: u64,
    /// Which rank decided (index into [`CompletionOptions::ranks`]).
    pub rank: usize,
    /// Where the offered words are in the line's raw text, in UTF-16 units:
    /// from the start of the half-typed word (of the next word when none is
    /// half typed) to the end of the last one. The raw text between may hold
    /// tags and a paired reading's other form: insert `words`, or clean it.
    pub utf16_start: usize,
    pub utf16_end: usize,
    /// The offered words, normalized; the half-typed one whole.
    pub words: Vec<String>,
    /// Places holding the phrase in that rank. One: the source is certain.
    pub places: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompletionStep {
    /// Feed these lines' texts ([`CompletionSession::add_texts`]), then ask again.
    NeedTexts { line_ids: Vec<u64> },
    Found { completion: Completion },
    /// Too many lines hold the words: killed, goes on with the next letter.
    TooMany,
    /// The call's work limit came first: asking again goes on, and so does the
    /// next letter.
    Paused,
    /// The phrase is there and continues in more than one way (or ends there).
    Open,
    /// No rank holds the phrase, or too few words are typed.
    None,
}

/// What is typed from one anchor on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Phrase {
    words: Vec<String>,
    /// Each word's other spellings when it is a divine name (see [`name_forms`]);
    /// empty for other words. Follows `words`.
    forms: Vec<Vec<String>>,
    /// The half-typed word; empty after a space.
    prefix: String,
}

fn letters(word: &str) -> impl Iterator<Item = char> + '_ {
    word.chars().filter(|&c| !crate::text_hebrew_chars::is_term_quote(c))
}

fn quote_free(word: &str) -> String {
    letters(word).collect()
}

/// A finished word against a word of a text: as typed, or the text's word has
/// quotes the user left out.
fn is_word(typed: &str, found: &str) -> bool {
    typed == found || letters(found).eq(typed.chars())
}

/// The other spellings of a divine name, for autocomplete: the search's own
/// table ([`crate::search_divine_name_placeholders::divine_name_alternatives`]), and the forms
/// a writer uses that the search leaves out: with or without the vav in the
/// Elohim forms, and the he or dalet with a geresh for the Tetragrammaton. After
/// up to two prefix letters, unmarked words only for the extras. Written as
/// code points (the names are not written out in source).
fn name_forms(word: &str) -> Vec<String> {
    const PREFIXES: &str = "\u{05D5}\u{05D1}\u{05DB}\u{05DC}\u{05DE}\u{05E9}\u{05D4}";
    const TETRAGRAMMATON: [&str; 8] = [
        "\u{05D9}\u{05D4}\u{05D5}\u{05D4}",
        "\u{05D9}\u{05E7}\u{05D5}\u{05E7}",
        "\u{05D9}\u{05D3}\u{05D5}\u{05D3}",
        "\u{05D9}\u{05D9}",
        "\u{05D4}'",
        "\u{05D4}\u{05F3}",
        "\u{05D3}'",
        "\u{05D3}\u{05F3}",
    ];
    let mut out = crate::search_divine_name_placeholders::divine_name_alternatives(word);
    if word.chars().any(crate::text_hebrew_chars::is_term_mark) {
        return out;
    }
    let mut add = |form: String, out: &mut Vec<String>| {
        if form != word && !out.contains(&form) {
            out.push(form);
        }
    };
    let chars: Vec<char> = word.chars().collect();
    for cut in 0..=2.min(chars.len()) {
        if chars[..cut].iter().any(|c| !PREFIXES.contains(*c)) {
            break;
        }
        let prefix: String = chars[..cut].iter().collect();
        let core: String = chars[cut..].iter().collect();
        // the Tetragrammaton, the short forms among its spellings
        if TETRAGRAMMATON.contains(&core.as_str()) {
            // prefix + form pairs that are other words, as the search's table: he or kaf +
            // the yod-yod form, shin + the dalet form; neither typed nor offered
            let other_word = |f: &str| {
                (f == TETRAGRAMMATON[3] && (prefix.ends_with('\u{05D4}') || prefix.ends_with('\u{05DB}')))
                    || (f == TETRAGRAMMATON[2] && prefix.ends_with('\u{05E9}'))
            };
            if other_word(&core) {
                continue;
            }
            for form in TETRAGRAMMATON.iter().filter(|&&f| f != core && !other_word(f)) {
                add(format!("{prefix}{form}"), &mut out);
            }
        }
        // Elohim with or without the vav after alef-lamed, before he or qof + yod
        let c: Vec<char> = core.chars().collect();
        let elohim = |i: usize| c.len() > i + 1 && (c[i] == '\u{05D4}' || c[i] == '\u{05E7}') && c[i + 1] == '\u{05D9}';
        if c.len() > 2 && c[0] == '\u{05D0}' && c[1] == '\u{05DC}' {
            let other = if c[2] == '\u{05D5}' && elohim(3) {
                Some(format!("{prefix}{}{}", &core[..4], &core[6..]))
            } else if elohim(2) {
                Some(format!("{prefix}{}\u{05D5}{}", &core[..4], &core[4..]))
            } else {
                None
            };
            if let Some(other) = other {
                for form in crate::search_divine_name_placeholders::divine_name_alternatives(&other) {
                    add(form, &mut out);
                }
                add(other, &mut out);
            }
        }
    }
    out
}

/// The typed text with the hyphens inside a divine name joined, as a writer's
/// filter shows the names (the non-breaking hyphen U+2011 always: it is only
/// written inside a name; a plain hyphen between Hebrew letters only when the
/// joined word is a name).
fn join_name_hyphens(text: &str) -> String {
    const NB_HYPHEN: char = '\u{2011}';
    if !text.contains(NB_HYPHEN) && !text.contains('-') {
        return text.to_string();
    }
    let hebrew = |c: char| ('\u{05D0}'..='\u{05EA}').contains(&c);
    let mut out = String::with_capacity(text.len());
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let space = &piece[word.len()..];
        // the hyphens between two Hebrew letters, left out
        let between = |word: &str, hyphen: char| -> String {
            let chars: Vec<char> = word.chars().collect();
            (0..chars.len())
                .filter(|&i| !(chars[i] == hyphen && i > 0 && i + 1 < chars.len() && hebrew(chars[i - 1]) && hebrew(chars[i + 1])))
                .map(|i| chars[i])
                .collect()
        };
        let nb = between(word, NB_HYPHEN);
        let plain = between(&nb, '-');
        let word = if plain != nb && !name_forms(&plain).is_empty() { plain } else { nb };
        out.push_str(&word);
        out.push_str(space);
    }
    out
}

impl Phrase {
    fn new(words: Vec<String>, prefix: String) -> Phrase {
        let forms = words.iter().map(|w| name_forms(w)).collect();
        Phrase { words, forms, prefix }
    }

    /// The phrase's word `i` against a word of a text, its other spellings too.
    fn holds(&self, i: usize, found: &str) -> bool {
        is_word(&self.words[i], found) || self.forms[i].iter().any(|f| is_word(f, found))
    }
}

fn starts(typed: &str, found: &str) -> bool {
    let mut found = letters(found);
    letters(typed).all(|c| found.next() == Some(c))
}

impl Phrase {
    /// True when every match of `next` is a match of `self`.
    fn narrows_to(&self, next: &Phrase) -> bool {
        let n = self.words.len();
        if next.words.len() < n || next.words[..n] != self.words[..] {
            return false;
        }
        self.prefix.is_empty() || starts(&self.prefix, next.words.get(n).unwrap_or(&next.prefix))
    }
}

/// One rank of one step.
#[derive(Debug, Clone)]
enum RankState {
    /// Lines holding the words, in doc order, up to the kill; the match goes
    /// on at `resume` (segment, doc). A fresh rank has no lines and (0, 0).
    Killed { docs: Vec<(usize, DocId)>, resume: (usize, DocId) },
    /// Every line that can hold the phrase (the texts decide).
    Lines(Vec<u64>),
    /// The lines that do hold it.
    Holding(Vec<u64>),
}

impl RankState {
    fn fresh() -> RankState {
        RankState::Killed { docs: Vec::new(), resume: (0, 0) }
    }
}

#[derive(Debug)]
struct Step {
    phrase: Phrase,
    ranks: Vec<RankState>,
    /// Ranks already brought to this step's phrase.
    current: Vec<bool>,
    /// Ranks paused on this step's phrase: the lines found hold it already.
    paused: Vec<bool>,
}

/// The postings of one word's terms in one segment.
enum Slot {
    One(SegmentPostings),
    Many(WindowUnion),
}

impl Slot {
    /// The first doc at or after `target`; targets only grow.
    fn seek(&mut self, target: DocId) -> DocId {
        match self {
            Slot::One(p) if p.doc() >= target => p.doc(),
            Slot::One(p) => p.seek(target),
            Slot::Many(u) => u.seek(target),
        }
    }

    fn work(&self) -> u64 {
        match self {
            Slot::One(_) => 0,
            Slot::Many(u) => u.work,
        }
    }
}

const WINDOW: u32 = 4096;

/// A union collected one window of docs at a time, only where it is asked:
/// killing the match leaves the rest of the postings unread.
struct WindowUnion {
    postings: Vec<SegmentPostings>,
    bits: [u64; WINDOW as usize / 64],
    /// First doc of the window; `end` is past its last (equal: no window).
    start: DocId,
    end: DocId,
    /// Docs read so far.
    work: u64,
}

impl WindowUnion {
    fn new(postings: Vec<SegmentPostings>) -> WindowUnion {
        WindowUnion { postings, bits: [0; WINDOW as usize / 64], start: 0, end: 0, work: 0 }
    }

    fn seek(&mut self, target: DocId) -> DocId {
        if target >= TERMINATED {
            return TERMINATED;
        }
        let mut target = target;
        loop {
            if target < self.end {
                if let Some(doc) = self.next_in_window(target) {
                    return doc;
                }
                target = self.end;
            }
            self.work += self.postings.len() as u64;
            let mut first = TERMINATED;
            for p in &mut self.postings {
                if p.doc() < target {
                    p.seek(target);
                }
                first = first.min(p.doc());
            }
            self.postings.retain(|p| p.doc() != TERMINATED);
            if first == TERMINATED {
                return TERMINATED;
            }
            self.fill(first);
            target = first;
        }
    }

    fn fill(&mut self, start: DocId) {
        self.bits.fill(0);
        self.start = start;
        self.end = start.saturating_add(WINDOW).min(TERMINATED);
        for p in &mut self.postings {
            let mut doc = p.doc();
            while doc < self.end {
                let at = (doc - start) as usize;
                self.bits[at / 64] |= 1 << (at % 64);
                doc = p.advance();
                self.work += 1;
            }
        }
    }

    fn next_in_window(&self, target: DocId) -> Option<DocId> {
        // a doc asked before the window's first is before every doc of the union
        let at = target.saturating_sub(self.start) as usize;
        let mut word = at / 64;
        let mut bits = self.bits[word] & (u64::MAX << (at % 64));
        loop {
            if bits != 0 {
                return Some(self.start + (word * 64) as u32 + bits.trailing_zeros());
            }
            word += 1;
            bits = *self.bits.get(word)?;
        }
    }
}

/// One text's words by position (a paired reading puts two at one).
struct LineWords {
    tokens: TextTokens,
    at: Vec<Vec<usize>>,
}

impl LineWords {
    fn of(text: &str) -> LineWords {
        let mut tokens = TextTokens::default();
        let mut at: Vec<Vec<usize>> = Vec::new();
        for (i, t) in tokens.tokenize(text).iter().enumerate() {
            if at.len() <= t.position {
                at.resize(t.position + 1, Vec::new());
            }
            // a word too long for the index is no word here either: its position stays empty
            if t.norm_bytes() >= crate::text_hebrew_chars::MAX_TERM_BYTES {
                continue;
            }
            at[t.position].push(i);
        }
        LineWords { tokens, at }
    }

    fn any(&self, position: usize, test: impl Fn(&str) -> bool) -> bool {
        self.at.get(position).is_some_and(|ts| ts.iter().any(|&i| test(self.word(i))))
    }

    fn word(&self, token: usize) -> &str {
        self.tokens.norm_of(&self.tokens.tokens()[token])
    }

    /// The positions where `phrase` stands; each is the position of the
    /// half-typed word (of the next word when none is).
    fn places(&self, phrase: &Phrase) -> Vec<usize> {
        let n = phrase.words.len();
        (0..self.at.len())
            .filter(|&p| {
                (0..n).all(|i| self.any(p + i, |found| phrase.holds(i, found)))
                    && (phrase.prefix.is_empty() || self.any(p + n, |found| starts(&phrase.prefix, found)))
            })
            .map(|p| p + n)
            .collect()
    }

    /// The tokens offered from `position` on, one per position (of a paired
    /// reading the second, the one read).
    fn following(&self, position: usize, prefix: &str, max: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for (k, ts) in self.at.iter().skip(position).take(max).enumerate() {
            let fits = |&&i: &&usize| k > 0 || prefix.is_empty() || starts(prefix, self.word(i));
            let Some(&token) = ts.iter().rev().find(fits) else { break };
            out.push(token);
        }
        out
    }
}

/// One segment's columns. Opening one reads its whole block list (a
/// millisecond on the full library), so a run opens each once.
struct Columns {
    position: Column<u64>,
    line: Column<u64>,
    book: Column<u64>,
}

/// The terms of one word in one segment; None: too many to open.
type Terms = Option<Arc<Vec<TermInfo>>>;

/// One typing run. It keeps the index snapshot it started on; everything it
/// holds is in memory and goes with it.
pub struct CompletionSession {
    searcher: Searcher,
    options: CompletionOptions,
    scopes: Vec<Option<Arc<HitScope>>>,
    /// Per segment, each rank's doc ranges, read once.
    ranges: HashMap<usize, Arc<Vec<Vec<(DocId, DocId)>>>>,
    columns: HashMap<usize, Arc<Columns>>,
    /// By (segment, word, half typed).
    terms: HashMap<(usize, String, bool), Terms>,
    /// By the anchor's word index in the typed text.
    anchors: std::collections::BTreeMap<usize, VecDeque<Step>>,
    texts: HashMap<u64, String>,
    /// Lines the host said have no text (deleted since): skipped.
    absent: HashSet<u64>,
}

impl CompletionSession {
    /// The text before the caret, from a fixed start (the paragraph's, or the
    /// last sentence end's): the engine reads its words as it reads the
    /// library's. A text ending inside a word leaves that word half typed.
    pub fn set_text(&mut self, text: &str) {
        let joined = join_name_hyphens(text);
        let text = joined.as_str();
        let mut tokens = TextTokens::default();
        tokens.tokenize(text);
        // one word per position: of a paired reading the second, as a query is read
        let mut words: Vec<String> = Vec::new();
        for t in tokens.tokens() {
            words.truncate(t.position);
            words.push(tokens.norm_of(t).to_string());
        }
        let half = tokens.tokens().last().is_some_and(|last| {
            text[last.raw_end.min(text.len())..]
                .chars()
                .all(|c| crate::text_hebrew_chars::is_transparent(c) || crate::text_hebrew_chars::is_quote(c))
        });
        let prefix = if half { words.pop().unwrap_or_default() } else { String::new() };
        let anchor_end = (words.len() + 1).saturating_sub(self.options.min_words.max(1));
        let newest = anchor_end.saturating_sub(MAX_ANCHORS);
        let ranks = self.options.ranks.len();
        self.anchors.retain(|&at, _| at >= newest && at < anchor_end);
        for at in newest..anchor_end {
            let phrase = Phrase::new(words[at..].to_vec(), prefix.clone());
            let steps = self.anchors.entry(at).or_default();
            while steps.back().is_some_and(|s| !s.phrase.narrows_to(&phrase)) {
                steps.pop_back();
            }
            if steps.back().is_some_and(|s| s.phrase == phrase) {
                continue;
            }
            // what the step before knows holds for this one
            let before = match steps.back() {
                Some(s) => s.ranks.iter().map(|r| match r {
                    RankState::Holding(lines) => RankState::Lines(lines.clone()),
                    other => other.clone(),
                }).collect(),
                None => vec![RankState::fresh(); ranks],
            };
            steps.push_back(Step { phrase, ranks: before, current: vec![false; ranks], paused: vec![false; ranks] });
            if steps.len() > MAX_STEPS {
                steps.pop_front();
            }
        }
        self.terms.retain(|(_, _, half), _| !half);
        if self.terms.len() > MAX_KEPT_TERMS {
            self.terms.clear();
        }
        self.drop_unused_texts();
    }

    /// Texts asked for, in any order and number of calls; None: the line is no
    /// longer in the library (taken as not holding the phrase). A line not
    /// answered is asked for again.
    pub fn add_texts(&mut self, texts: impl IntoIterator<Item = (u64, Option<String>)>) {
        for (id, text) in texts {
            match text {
                Some(text) => {
                    self.texts.insert(id, text);
                }
                None => {
                    self.absent.insert(id);
                }
            }
        }
    }

    /// Goes on until texts are needed or the answer is known.
    pub fn next(&mut self, index: &LineIndex, cancel: Option<&CancelToken>) -> Result<CompletionStep> {
        let anchors: Vec<usize> = self.anchors.keys().copied().collect();
        let mut work = 0u64;
        // a phrase too common in some rank cannot decide; a shorter one may, in a rank
        // before it ("כתב רש"י אמר רבי יצחק...": the whole text is too common in the
        // library, its quote alone is in the first rank)
        let mut too_many = false;
        'anchors: for at in anchors {
            for rank in 0..self.scopes.len() {
                CancelToken::check(cancel)?;
                let step = self.anchors[&at].back().expect("an anchor has a step");
                let phrase = step.phrase.clone();
                let mut state = step.ranks[rank].clone();
                if let (RankState::Killed { docs, resume }, false) = (&state, step.current[rank]) {
                    let paused;
                    let found = (docs.as_slice(), step.paused[rank]);
                    (state, paused) = self.lines_of(index, rank, &phrase, found, *resume, &mut work, cancel)?;
                    self.store(at, rank, state.clone(), !paused);
                    if paused {
                        self.anchors.get_mut(&at).and_then(|s| s.back_mut()).expect("an anchor has a step").paused[rank] = true;
                        return Ok(CompletionStep::Paused);
                    }
                }
                let lines = match &state {
                    RankState::Killed { .. } => {
                        too_many = true;
                        continue 'anchors;
                    }
                    RankState::Lines(lines) | RankState::Holding(lines) => lines,
                };
                let missing: Vec<u64> =
                    lines.iter().copied().filter(|id| !self.texts.contains_key(id) && !self.absent.contains(id)).collect();
                if !missing.is_empty() {
                    return Ok(CompletionStep::NeedTexts { line_ids: missing });
                }
                let held: Vec<(u64, LineWords, Vec<usize>)> = lines
                    .iter()
                    .filter_map(|id| {
                        let words = LineWords::of(self.texts.get(id)?);
                        let places = words.places(&phrase);
                        (!places.is_empty()).then_some((*id, words, places))
                    })
                    .collect();
                self.store(at, rank, RankState::Holding(held.iter().map(|(id, _, _)| *id).collect()), true);
                if !held.is_empty() {
                    return Ok(match agreed(&held, &phrase, rank, self.options.max_words) {
                        Some(completion) => CompletionStep::Found { completion },
                        None => CompletionStep::Open,
                    });
                }
            }
        }
        Ok(if too_many { CompletionStep::TooMany } else { CompletionStep::None })
    }

    fn store(&mut self, at: usize, rank: usize, state: RankState, current: bool) {
        let step = self.anchors.get_mut(&at).and_then(|s| s.back_mut()).expect("an anchor has a step");
        step.ranks[rank] = state;
        step.current[rank] = current;
    }

    /// The lines of `rank` holding every word of `phrase`: of `docs` (what the
    /// step before found; true: already checked for `phrase`) and from `resume` on, killed past the limit; true
    /// when the work limit paused it.
    #[allow(clippy::too_many_arguments)]
    fn lines_of(
        &mut self,
        index: &LineIndex,
        rank: usize,
        phrase: &Phrase,
        (docs, checked): (&[(usize, DocId)], bool),
        resume: (usize, DocId),
        work: &mut u64,
        cancel: Option<&CancelToken>,
    ) -> Result<(RankState, bool)> {
        let limit = self.options.line_limit;
        let searcher = self.searcher.clone();
        let segments = searcher.segment_readers();
        let mut kept: Vec<(usize, DocId)> = Vec::new();
        // the lines already found, first: still too many of them needs no scan
        let mut opened: Option<(usize, Option<Vec<Slot>>)> = None;
        if checked {
            kept.extend_from_slice(docs);
        }
        for &(ord, doc) in docs.iter().filter(|_| !checked) {
            if opened.as_ref().is_none_or(|o| o.0 != ord) {
                opened = Some((ord, self.open_slots(index, ord, phrase, work)?));
            }
            let slots = opened.as_mut().and_then(|o| o.1.as_mut());
            if slots.is_some_and(|s| s.iter_mut().all(|s| s.seek(doc) == doc)) {
                kept.push((ord, doc));
            }
        }
        if kept.len() > limit {
            return Ok((RankState::Killed { docs: kept, resume }, false));
        }
        for (ord, segment) in segments.iter().enumerate().skip(resume.0) {
            let ranges = self.ranges_of(index, ord)?;
            let ranges = &ranges[rank];
            let mut target = if ord == resume.0 { resume.1 } else { 0 };
            let mut range = ranges.partition_point(|r| r.1 < target);
            if range == ranges.len() {
                continue;
            }
            let slots = match opened.take() {
                Some((o, slots)) if o == ord => slots,
                _ => self.open_slots(index, ord, phrase, work)?,
            };
            let Some(mut slots) = slots else { continue };
            let alive = segment.alive_bitset();
            let filter = match self.scopes[rank].clone() {
                Some(scope) => Some((scope, self.columns_of(index, ord)?)),
                None => None,
            };
            let before = *work;
            let mut seen = 0u64;
            'docs: loop {
                while range < ranges.len() && ranges[range].1 < target {
                    range += 1;
                }
                let Some(&(first, _)) = ranges.get(range) else { break };
                target = target.max(first);
                seen += 1;
                if seen % 1024 == 0 {
                    CancelToken::check(cancel)?;
                }
                *work = before + seen + slots.iter().map(Slot::work).sum::<u64>();
                if *work > self.options.work_limit {
                    // `target` is not looked at yet (seen > 1: every call moves on)
                    if seen > 1 {
                        return Ok((RankState::Killed { docs: kept, resume: (ord, target) }, true));
                    }
                }
                for slot in slots.iter_mut() {
                    let doc = slot.seek(target);
                    if doc == TERMINATED {
                        break 'docs;
                    }
                    if doc != target {
                        target = doc;
                        continue 'docs;
                    }
                }
                let admitted = filter.as_ref().is_none_or(|(scope, columns)| {
                    scope.admits(columns.book.first(target).unwrap_or(0), columns.position.first(target).unwrap_or(0))
                });
                if admitted && alive.is_none_or(|a| a.is_alive(target)) {
                    kept.push((ord, target));
                    if kept.len() > limit {
                        return Ok((RankState::Killed { docs: kept, resume: (ord, target + 1) }, false));
                    }
                }
                target += 1;
            }
        }
        // catalog order across segments: the first place is the one offered
        let mut lines: Vec<(u64, u64)> = Vec::with_capacity(kept.len());
        for (ord, doc) in kept {
            let columns = self.columns_of(index, ord)?;
            lines.push((columns.position.first(doc).unwrap_or(0), columns.line.first(doc).unwrap_or(0)));
        }
        lines.sort_unstable();
        Ok((RankState::Lines(lines.into_iter().map(|l| l.1).collect()), false))
    }

    /// The words' postings in one segment, the rarest first; None when a word
    /// is not in it. A half-typed word of too many terms gets no slot.
    fn open_slots(&mut self, index: &LineIndex, ord: usize, phrase: &Phrase, work: &mut u64) -> Result<Option<Vec<Slot>>> {
        let inverted = self.searcher.segment_reader(ord as u32).inverted_index(index.fields.text)?;
        let marked = index.options.keep_marks;
        let mut found: Vec<(u64, Arc<Vec<TermInfo>>)> = Vec::with_capacity(phrase.words.len() + 1);
        let half = (!phrase.prefix.is_empty()).then_some((&phrase.prefix, true));
        let forms = phrase.forms.iter().map(|f| f.as_slice()).chain(half.map(|_| &[][..]));
        for ((word, half), forms) in phrase.words.iter().map(|w| (w, false)).chain(half).zip(forms) {
            let key = (ord, word.clone(), half);
            let terms = match self.terms.get(&key) {
                Some(terms) => terms.clone(),
                None => {
                    let terms = if half { prefix_terms(&inverted, word, marked)? } else { word_terms(&inverted, word, forms, marked)? };
                    let terms = terms.map(Arc::new);
                    self.terms.insert(key, terms.clone());
                    terms
                }
            };
            let Some(terms) = terms else { continue };
            if terms.is_empty() {
                return Ok(None);
            }
            found.push((terms.iter().map(|t| t.doc_freq as u64).sum(), terms));
        }
        found.sort_by_key(|f| f.0);
        let mut slots = Vec::with_capacity(found.len());
        for (_, terms) in found {
            *work += OPEN_WORK * terms.len() as u64;
            let mut postings = Vec::with_capacity(terms.len());
            for t in terms.iter() {
                postings.push(inverted.read_postings_from_terminfo(t, IndexRecordOption::Basic)?);
            }
            slots.push(if postings.len() == 1 { Slot::One(postings.remove(0)) } else { Slot::Many(WindowUnion::new(postings)) });
        }
        Ok(Some(slots))
    }

    fn columns_of(&mut self, index: &LineIndex, ord: usize) -> Result<Arc<Columns>> {
        if let Some(c) = self.columns.get(&ord) {
            return Ok(c.clone());
        }
        let segment = self.searcher.segment_reader(ord as u32);
        let open = |field| crate::index_lines::fast_u64(segment, field);
        let columns = Arc::new(Columns {
            position: open(index.fields.position)?,
            line: open(index.fields.line_id)?,
            book: open(index.fields.book_id)?,
        });
        self.columns.insert(ord, columns.clone());
        Ok(columns)
    }

    fn ranges_of(&mut self, index: &LineIndex, ord: usize) -> Result<Arc<Vec<Vec<(DocId, DocId)>>>> {
        if let Some(r) = self.ranges.get(&ord) {
            return Ok(r.clone());
        }
        let segment = self.searcher.segment_reader(ord as u32);
        let whole = || vec![(0, segment.max_doc().saturating_sub(1))];
        let sorted = index.index.settings().sort_by_field.is_some();
        let mut ranges = Vec::with_capacity(self.scopes.len());
        // all ranks at once: the index keeps one segment's book column map
        for (scope, rank) in self.scopes.iter().zip(&self.options.ranks) {
            ranges.push(match scope {
                // positions are found by bisection: only where the docs are in their order
                Some(scope) if sorted || rank.position_ranges.is_none() => index.scope_doc_ranges(segment, scope)?,
                _ => whole(),
            });
        }
        let ranges = Arc::new(ranges);
        self.ranges.insert(ord, ranges.clone());
        Ok(ranges)
    }

    /// Forgets the texts no step refers to any more.
    fn drop_unused_texts(&mut self) {
        if self.texts.len() <= self.options.line_limit.saturating_mul(4) {
            return;
        }
        let used: HashSet<u64> = self
            .anchors
            .values()
            .flatten()
            .flat_map(|s| &s.ranks)
            .flat_map(|r| match r {
                RankState::Lines(l) | RankState::Holding(l) => l.as_slice(),
                RankState::Killed { .. } => &[],
            })
            .copied()
            .collect();
        self.texts.retain(|id, _| used.contains(id));
        self.absent.retain(|id| used.contains(id));
    }
}

/// A finished word's terms, as the search reads a typed word: its own quotes
/// count, left-out ones do not.
fn word_terms(inverted: &InvertedIndexReader, word: &str, forms: &[String], marked: bool) -> Result<Option<Vec<TermInfo>>> {
    let quoted = word.chars().any(crate::text_hebrew_chars::is_term_quote);
    let all = std::iter::once(word).chain(forms.iter().map(|f| f.as_str()));
    let exact = crate::search_ignore_quotes::QuoteFree::new(crate::SetAutomaton::from_strings(all), !quoted);
    terms_of(inverted, &exact, marked, usize::MAX)
}

/// The terms a half-typed word may become; None when too many.
fn prefix_terms(inverted: &InvertedIndexReader, prefix: &str, marked: bool) -> Result<Option<Vec<TermInfo>>> {
    match WildcardPattern::parse_ignoring_quotes(&format!("{prefix}*")) {
        Ok(pattern) => terms_of(inverted, &WildcardAutomaton::new(pattern), marked, MAX_PREFIX_TERMS),
        Err(_) => Ok(None),
    }
}

/// The dictionary terms `automaton` accepts; None past `limit`.
fn terms_of<A>(inverted: &InvertedIndexReader, automaton: &A, marked: bool, limit: usize) -> Result<Option<Vec<TermInfo>>>
where
    A: crate::Automaton,
    A::State: Clone,
{
    let mut out = Vec::new();
    macro_rules! walk {
        ($automaton:expr) => {{
            let mut stream = inverted.terms().search($automaton).into_stream()?;
            while stream.advance() {
                if out.len() == limit {
                    return Ok(None);
                }
                out.push(stream.value().clone());
            }
        }};
    }
    if marked {
        walk!(crate::MarkFree::new(automaton));
    } else {
        walk!(automaton);
    }
    Ok(Some(out))
}

/// The words every place goes on with. A place whose line ends says nothing
/// about what follows; the longest one is offered as far as none differs.
fn agreed(held: &[(u64, LineWords, Vec<usize>)], phrase: &Phrase, rank: usize, max_words: usize) -> Option<Completion> {
    let all: Vec<(u64, &LineWords, Vec<usize>, usize)> = held
        .iter()
        .flat_map(|(id, words, places)| places.iter().map(move |&p| (*id, words, words.following(p, &phrase.prefix, max_words), p)))
        .collect();
    let mut longest = &all[0];
    for place in &all[1..] {
        if place.2.len() > longest.2.len() {
            longest = place;
        }
    }
    let (line_id, words, tokens, _) = longest;
    let same = |k: usize| {
        let word = quote_free(words.word(tokens[k]));
        all.iter().all(|(_, w, t, p)| match t.get(k) {
            Some(&own) => quote_free(w.word(own)) == word,
            // past its line's end, or at a word that is not offered
            None => p + t.len() >= w.at.len(),
        })
    };
    let count = (0..tokens.len()).take_while(|&k| same(k)).count();
    // only the word already typed whole: nothing to add
    let typed_whole = count == 1 && !phrase.prefix.is_empty() && quote_free(words.word(tokens[0])) == quote_free(&phrase.prefix);
    if count == 0 || typed_whole {
        return None;
    }
    let list = words.tokens.tokens();
    Some(Completion {
        line_id: *line_id,
        rank,
        utf16_start: list[tokens[0]].utf16_start,
        utf16_end: list[tokens[count - 1]].utf16_end,
        words: tokens[..count].iter().map(|&t| words.word(t).to_string()).collect(),
        places: all.len(),
    })
}

impl LineIndex {
    /// Starts an autocomplete run on the index as it is now.
    pub fn completion(&self, options: CompletionOptions) -> CompletionSession {
        CompletionSession {
            searcher: self.searcher(),
            scopes: options.ranks.iter().map(|r| HitScope::new(r.books.as_deref(), r.position_ranges.as_deref())).collect(),
            options,
            ranges: HashMap::new(),
            columns: HashMap::new(),
            anchors: Default::default(),
            texts: HashMap::new(),
            terms: HashMap::new(),
            absent: HashSet::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_lines::{IndexOptions, LineDoc};

    struct Lib {
        _dir: tempfile::TempDir,
        index: LineIndex,
        texts: HashMap<u64, String>,
    }

    /// (book, text) lines in catalog order, the line id = position + 1.
    fn lib(lines: &[(u64, &str)], segments: usize) -> Lib {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
        let mut w = index.writer(60_000_000, 1).unwrap();
        let mut texts = HashMap::new();
        let per = lines.len().div_ceil(segments);
        for (i, (book, text)) in lines.iter().enumerate() {
            let id = i as u64 + 1;
            w.add(&LineDoc { line_id: id, position: i as u64, book_id: *book, text: (*text).into(), scope_key: None, no_cross: false, extra: Vec::new() })
                .unwrap();
            texts.insert(id, text.to_string());
            if (i + 1) % per == 0 {
                w.commit(None).unwrap();
            }
        }
        w.commit(None).unwrap();
        drop(w);
        Lib { _dir: dir, index, texts }
    }

    fn ranks(books: &[&[u64]]) -> Vec<CompletionRank> {
        let mut r: Vec<_> = books.iter().map(|b| CompletionRank { books: Some(b.to_vec()), position_ranges: None }).collect();
        r.push(CompletionRank::default());
        r
    }

    fn run(lib: &Lib, s: &mut CompletionSession, text: &str) -> CompletionStep {
        s.set_text(text);
        loop {
            match s.next(&lib.index, None).unwrap() {
                CompletionStep::NeedTexts { line_ids } => {
                    s.add_texts(line_ids.iter().map(|id| (*id, lib.texts.get(id).cloned())).collect::<Vec<_>>());
                }
                CompletionStep::Paused => {}
                done => return done,
            }
        }
    }

    fn words(step: &CompletionStep) -> Option<String> {
        match step {
            CompletionStep::Found { completion } => Some(completion.words.join(" ")),
            _ => None,
        }
    }

    const LINES: &[(u64, &str)] = &[
        (1, "red fox jumps over the lazy dog"),
        (1, "blue fox sleeps all day"),
        (2, "he said red fox jumps high and away"),
        (2, "we saw red fox jumping far"),
        (3, "red and a fox apart"),
        (3, "green tree <b>grows</b> r\"k tall, very tall"),
    ];

    #[test]
    fn the_first_rank_holding_the_phrase_decides() {
        for segments in [1, 3] {
            let lib = lib(LINES, segments);
            let o = CompletionOptions { ranks: ranks(&[&[1]]), ..Default::default() };
            let mut s = lib.index.completion(o);
            let step = run(&lib, &mut s, "red fox ju");
            assert_eq!(words(&step).as_deref(), Some("jumps over the lazy dog"));
            let CompletionStep::Found { completion } = step else { unreachable!() };
            assert_eq!((completion.line_id, completion.rank, completion.places), (1, 0, 1));
            assert_eq!(&LINES[0].1[completion.utf16_start..completion.utf16_end], "jumps over the lazy dog");
            // the base book stops fitting: the next rank answers
            assert_eq!(words(&run(&lib, &mut s, "red fox jumps hi")).as_deref(), Some("high and away"));
        }
    }

    #[test]
    fn two_continuations_show_nothing_until_one_is_left() {
        let lib = lib(LINES, 1);
        let mut s = lib.index.completion(CompletionOptions::default());
        assert_eq!(run(&lib, &mut s, "red fox ju"), CompletionStep::Open);
        assert_eq!(words(&run(&lib, &mut s, "red fox jumpi")).as_deref(), Some("jumping far"));
        assert_eq!(run(&lib, &mut s, "red fox ju"), CompletionStep::Open);
        assert_eq!(run(&lib, &mut s, "red fox zz"), CompletionStep::None);
    }

    #[test]
    fn leading_words_outside_the_quote_and_left_out_quotes() {
        let lib = lib(LINES, 1);
        let mut s = lib.index.completion(CompletionOptions::default());
        assert_eq!(words(&run(&lib, &mut s, "as it is written blue fox ")).as_deref(), Some("sleeps all day"));
        let step = run(&lib, &mut s, "tree grows rk ta");
        assert_eq!(words(&step).as_deref(), Some("tall very tall"));
    }

    #[test]
    fn a_killed_match_goes_on_with_the_next_letters() {
        let mut lines: Vec<(u64, String)> = (0..500).map(|i| (1, format!("common words apart number{i}"))).collect();
        lines.push((2, "common words together at last".into()));
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        for segments in [1, 4] {
            let lib = lib(&lines, segments);
            let o = CompletionOptions { line_limit: 20, ..Default::default() };
            let mut s = lib.index.completion(o);
            assert_eq!(run(&lib, &mut s, "common words "), CompletionStep::TooMany);
            assert_eq!(words(&run(&lib, &mut s, "common words t")).as_deref(), Some("together at last"));
            assert_eq!(run(&lib, &mut s, "common words "), CompletionStep::TooMany);
            assert_eq!(words(&run(&lib, &mut s, "common words apart number49")), None);
            assert_eq!(words(&run(&lib, &mut s, "common words apart number49")), None);
        }
    }

    #[test]
    fn typing_on_before_the_texts_come_loses_nothing() {
        let lib = lib(LINES, 1);
        let mut s = lib.index.completion(CompletionOptions::default());
        s.set_text("blue fox s");
        assert!(matches!(s.next(&lib.index, None).unwrap(), CompletionStep::NeedTexts { .. }));
        assert_eq!(words(&run(&lib, &mut s, "blue fox sl")).as_deref(), Some("sleeps all day"));
        // a line the host no longer has is skipped
        let mut s = lib.index.completion(CompletionOptions::default());
        s.set_text("blue fox s");
        let CompletionStep::NeedTexts { line_ids } = s.next(&lib.index, None).unwrap() else { panic!() };
        s.add_texts([]);
        assert!(matches!(s.next(&lib.index, None).unwrap(), CompletionStep::NeedTexts { .. }));
        s.add_texts(line_ids.iter().map(|id| (*id, None)));
        assert_eq!(s.next(&lib.index, None).unwrap(), CompletionStep::None);
        // an answer to an earlier question does not settle the later one
        let mut s = lib.index.completion(CompletionOptions::default());
        s.set_text("blue fox s");
        s.next(&lib.index, None).unwrap();
        s.set_text("red fox jumpi");
        s.next(&lib.index, None).unwrap();
        s.add_texts([(2, Some(LINES[1].1.to_string()))]);
        assert_eq!(words(&run(&lib, &mut s, "red fox jumpi")).as_deref(), Some("jumping far"));
    }

    #[test]
    fn a_long_text_keeps_a_bounded_state_and_answers_as_a_fresh_one() {
        let long: Vec<String> = (0..120).map(|i| format!("w{i}")).collect();
        let a = format!("{} endone", long.join(" "));
        let b = format!("other {} endtwo", long[60..].join(" "));
        let lib = lib(&[(1, &a), (1, &b)], 1);
        let mut s = lib.index.completion(CompletionOptions::default());
        let mut text = String::new();
        for w in &long {
            text.push_str(w);
            run(&lib, &mut s, &text);
            text.push(' ');
            run(&lib, &mut s, &text);
            assert!(s.anchors.len() <= MAX_ANCHORS && s.anchors.values().all(|a| a.len() <= MAX_STEPS));
        }
        assert_eq!(run(&lib, &mut s, &text), CompletionStep::Open);
        assert_eq!(run(&lib, &mut lib.index.completion(CompletionOptions::default()), &text), CompletionStep::Open);
    }

    #[test]
    fn a_phrase_too_common_lets_a_shorter_one_decide() {
        // book 1: the quote; book 2: many lines with the leading words scattered
        let mut lines: Vec<(u64, String)> = vec![(1, "aa bb cc dd".to_string())];
        lines.extend((0..30).map(|i| (2, format!("bb qq x{i} aa"))));
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let lib = lib(&lines, 1);
        let mut s = lib.index.completion(CompletionOptions { line_limit: 20, ranks: ranks(&[&[1], &[2]]), ..Default::default() });
        assert_eq!(words(&run(&lib, &mut s, "qq aa bb ")).as_deref(), Some("cc dd"));
    }

    #[test]
    fn a_kill_still_over_the_limit_reads_nothing_new() {
        let lines: Vec<(u64, String)> = (0..500).map(|i| (1, format!("common words apart number{i}"))).collect();
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let lib = lib(&lines, 1);
        let mut s = lib.index.completion(CompletionOptions { line_limit: 20, ..Default::default() });
        for text in ["common words a", "common words ap", "common words apa", "common words apart "] {
            assert_eq!(run(&lib, &mut s, text), CompletionStep::TooMany);
            let RankState::Killed { docs, resume } = &s.anchors[&0].back().unwrap().ranks[0] else { panic!() };
            assert_eq!((docs.len(), *resume), (21, (0, 21)), "{text}");
        }
    }

    #[test]
    fn a_paused_match_ends_with_the_same_answer() {
        // two common words that meet once
        let mut lines: Vec<(u64, String)> =
            (0..3000).map(|i| (1, if i % 2 == 0 { format!("left x{i}") } else { format!("right y{i}") })).collect();
        lines.push((1, "left right meeting here".into()));
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        for segments in [1, 3] {
            let lib = lib(&lines, segments);
            let mut s = lib.index.completion(CompletionOptions { work_limit: 300, ..Default::default() });
            s.set_text("left right ");
            let mut pauses = 0;
            while s.next(&lib.index, None).unwrap() == CompletionStep::Paused {
                pauses += 1;
            }
            assert!(pauses > 3, "{pauses}");
            assert_eq!(words(&run(&lib, &mut s, "left right me")).as_deref(), Some("meeting here"));
        }
    }

    #[test]
    fn an_opening_quote_after_a_space_leaves_the_word_finished() {
        let lib = lib(&[(1, "aa red fox jumps over"), (1, "aa red foxes run")], 1);
        for text in ["aa red fox ", "aa red fox \"", "aa red fox (", "aa red fox '"] {
            let mut s = lib.index.completion(CompletionOptions::default());
            assert_eq!(words(&run(&lib, &mut s, text)).as_deref(), Some("jumps over"), "{text}");
        }
    }

    #[test]
    fn paired_readings_and_words_too_long_for_the_index() {
        let long = format!("red fox {} end", "a".repeat(140));
        let lib = lib(&[(1, "aa bb (xa) [xb] cc dd"), (2, &long), (2, "red fox aab")], 1);
        let o = || CompletionOptions { line_limit: usize::MAX, ..Default::default() };
        for text in ["aa bb ", "aa bb x", "aa bb xb"] {
            assert_eq!(words(&run(&lib, &mut lib.index.completion(o()), text)).as_deref(), Some("xb cc dd"), "{text}");
        }
        assert_eq!(words(&run(&lib, &mut lib.index.completion(o()), "aa bb (xa) [xb] c")).as_deref(), Some("cc dd"));
        let mut s = lib.index.completion(o());
        for text in ["red fox ", "red fox a"] {
            let fresh = run(&lib, &mut lib.index.completion(o()), text);
            assert_eq!(run(&lib, &mut s, text), fresh, "{text}");
        }
        // the other place goes on with a word that is not offered: no single continuation
        assert_eq!(run(&lib, &mut lib.index.completion(o()), "red fox "), CompletionStep::Open);
    }

    #[test]
    fn the_second_reading_is_the_one_compared() {
        for texts in [["aa bb (xa) [xb] cc dd", "aa bb xa cc dd ee"], ["aa bb (xa) [xb] cc dd ee ff", "aa bb xa cc dd"]] {
            let lib = lib(&[(1, texts[0]), (1, texts[1])], 1);
            assert_eq!(run(&lib, &mut lib.index.completion(CompletionOptions::default()), "aa bb "), CompletionStep::Open);
        }
    }

    #[test]
    fn a_divine_name_matches_in_any_spelling() {
        // the names as code points (never written out): the full forms in the text,
        // the placeholder forms typed
        let full = "\u{05D9}\u{05D4}\u{05D5}\u{05D4}";
        let he_geresh = "\u{05D4}'";
        let elohim = "\u{05D0}\u{05DC}\u{05D4}\u{05D9}\u{05DD}";
        let elokim_vav = "\u{05D0}\u{05DC}\u{05D5}\u{05E7}\u{05D9}\u{05DD}";
        let lib = lib(&[(1, &format!("aa {full} bb cc dd")), (2, &format!("ee {elohim} ff gg hh"))], 1);
        let words = |text: &str| words(&run(&lib, &mut lib.index.completion(CompletionOptions::default()), text));
        assert_eq!(words(&format!("aa {he_geresh} ")).as_deref(), Some("bb cc dd"));
        assert_eq!(words(&format!("ee {elokim_vav} ")).as_deref(), Some("ff gg hh"));
        // a prefix letter stays: vav + he-geresh finds vav + the full form
        assert!(name_forms(&format!("\u{05D5}{he_geresh}")).contains(&format!("\u{05D5}{full}")));
        // the names as a writer's filter shows them: hyphens inside the name joined
        let elohim_nb = "\u{05D0}\u{2011}\u{05DC}\u{05D4}\u{05D9}\u{05DD}";
        assert_eq!(words(&format!("ee {elohim_nb} ")).as_deref(), Some("ff gg hh"));
        let full_nb = "\u{05D9}\u{2011}\u{05D4}\u{2011}\u{05D5}\u{2011}\u{05D4}";
        assert_eq!(words(&format!("aa {full_nb} ")).as_deref(), Some("bb cc dd"));
        assert_eq!(join_name_hyphens("\u{05D0}-\u{05DC}\u{05D4}\u{05D9}\u{05DD} x"), format!("{elohim} x"));
        // a plain hyphen in another word stays
        assert_eq!(join_name_hyphens("\u{05D1}-\u{05D2}"), "\u{05D1}-\u{05D2}");
        // shin + the dalet form is another word: never read as the name, never offered
        let dalet_form = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
        assert!(name_forms(&format!("\u{05E9}{dalet_form}")).is_empty());
        assert!(!name_forms(&format!("\u{05E9}{he_geresh}")).contains(&format!("\u{05E9}{dalet_form}")));
    }

    #[test]
    fn deleted_lines_marks_and_position_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: true }).unwrap();
        let texts = ["בָּרָא אֶחָד שָׁלוֹם", "ברא אחד שלום", "ברא אחד דבר", "ברא אחד סוף"];
        let mut w = index.writer(60_000_000, 1).unwrap();
        let line = |i: usize| LineDoc { line_id: i as u64 + 1, position: i as u64, book_id: 1, text: texts[i].into(), scope_key: None, no_cross: false, extra: Vec::new() };
        for i in 0..4 {
            w.add(&line(i)).unwrap();
        }
        w.commit(None).unwrap();
        w.delete(3);
        w.commit(None).unwrap();
        drop(w);
        let lib = Lib { _dir: dir, index, texts: texts.iter().enumerate().map(|(i, t)| (i as u64 + 1, t.to_string())).collect() };
        let rank = |a, b| vec![CompletionRank { books: None, position_ranges: Some(vec![(a, b)]) }];
        let ask = |ranks| run(&lib, &mut lib.index.completion(CompletionOptions { ranks, ..Default::default() }), "ברא אחד ");
        assert_eq!(words(&ask(rank(0, 2))).as_deref(), Some("שלום"));
        assert_eq!(words(&ask(rank(3, 3))).as_deref(), Some("סוף"));
        assert_eq!(ask(rank(2, 2)), CompletionStep::None);
        assert_eq!(ask(vec![CompletionRank::default()]), CompletionStep::Open);
    }

    /// Typing letter by letter, with deletes, answers as a new session does.
    #[test]
    fn typing_on_equals_matching_afresh() {
        let vocab = ["aa", "ab", "ba", "abc", "b\"c", "bc"];
        let mut seed = 7u64;
        let mut draw = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let lines: Vec<(u64, String)> =
            (0..300).map(|i| (i / 60, (0..9).map(|_| vocab[draw(vocab.len())]).collect::<Vec<_>>().join(" "))).collect();
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        for segments in [1, 3] {
            let lib = lib(&lines, segments);
            for limit in [3, 25, 1000] {
                let o = CompletionOptions { ranks: ranks(&[&[3], &[0, 1]]), line_limit: limit, ..Default::default() };
                let mut typed = lib.index.completion(o.clone());
                let mut text = String::new();
                for _ in 0..400 {
                    if draw(4) == 0 || text.len() > 40 {
                        for _ in 0..=draw(5) {
                            text.pop();
                        }
                    } else {
                        text.push(['a', 'b', 'c', ' ', ' '][draw(5)]);
                    }
                    let fresh = run(&lib, &mut lib.index.completion(o.clone()), &text);
                    assert_eq!(run(&lib, &mut typed, &text), fresh, "{text:?} limit {limit}");
                }
            }
        }
    }

    /// The answer read straight off every line, with no index and no state:
    /// the longest start first, then the ranks in order.
    fn scan(lines: &[(u64, &str)], ranks: &[CompletionRank], text: &str, max_words: usize) -> CompletionStep {
        let clean = |w: &str| w.replace('"', "");
        let half = !text.is_empty() && !text.ends_with(' ');
        let mut typed: Vec<&str> = text.split_whitespace().collect();
        let prefix = if half { typed.pop().unwrap_or("") } else { "" };
        for start in typed.len().saturating_sub(MAX_ANCHORS + 1)..typed.len().saturating_sub(1) {
            let phrase = &typed[start..];
            for (rank, r) in ranks.iter().enumerate() {
                let mut tails: Vec<(u64, Vec<&str>)> = Vec::new();
                for (i, (book, line)) in lines.iter().enumerate() {
                    if r.books.as_ref().is_some_and(|b| !b.contains(book)) {
                        continue;
                    }
                    let w: Vec<&str> = line.split_whitespace().collect();
                    for p in 0..w.len() {
                        let fits = phrase.iter().enumerate().all(|(k, t)| w.get(p + k).is_some_and(|f| f == t || clean(f) == *t))
                            && (prefix.is_empty() || w.get(p + phrase.len()).is_some_and(|f| clean(f).starts_with(&clean(prefix))));
                        if fits {
                            tails.push((i as u64 + 1, w[p + phrase.len()..].iter().take(max_words).copied().collect()));
                        }
                    }
                }
                if tails.is_empty() {
                    continue;
                }
                let most = tails.iter().map(|t| t.1.len()).max().unwrap();
                let (_, best) = tails.iter().find(|t| t.1.len() == most).unwrap();
                let count = (0..most).take_while(|&k| tails.iter().all(|t| t.1.get(k).is_none_or(|w| clean(w) == clean(best[k])))).count();
                if count == 0 || (count == 1 && !prefix.is_empty() && clean(best[0]) == clean(prefix)) {
                    return CompletionStep::Open;
                }
                let line_id = tails.iter().find(|t| t.1.len() == most).unwrap().0;
                return CompletionStep::Found {
                    completion: Completion {
                        line_id,
                        rank,
                        utf16_start: 0,
                        utf16_end: 0,
                        words: best[..count].iter().map(|w| w.to_string()).collect(),
                        places: tails.len(),
                    },
                };
            }
        }
        CompletionStep::None
    }

    #[test]
    fn equals_a_plain_scan_of_the_lines() {
        let vocab = ["aa", "ab", "ba", "abc", "b\"c", "bc", "cab", "cb"];
        let mut seed = 99u64;
        let mut draw = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let lines: Vec<(u64, String)> =
            (0..300).map(|i| (i / 60, (0..9).map(|_| vocab[draw(vocab.len())]).collect::<Vec<_>>().join(" "))).collect();
        let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let ranks = ranks(&[&[3], &[0, 1]]);
        for segments in [1, 3] {
            let lib = lib(&lines, segments);
            let (mut found, mut open) = (0, 0);
            for _ in 0..1500 {
                // a piece of a line, its last word cut somewhere, at times after other words
                let line: Vec<&str> = lines[draw(lines.len())].1.split(' ').collect();
                let from = draw(6);
                let mut text = if draw(4) == 0 { "zz aa ".to_string() } else { String::new() };
                text.push_str(&line[from..from + 2 + draw(2)].join(" "));
                for _ in 0..draw(3) {
                    text.pop();
                }
                if draw(3) == 0 {
                    text.push(' ');
                }
                let o = CompletionOptions { ranks: ranks.clone(), line_limit: 10_000, ..Default::default() };
                let mut got = run(&lib, &mut lib.index.completion(o), &text);
                if let CompletionStep::Found { completion } = &mut got {
                    (completion.utf16_start, completion.utf16_end) = (0, 0);
                    found += 1;
                }
                open += (got == CompletionStep::Open) as u32;
                assert_eq!(got, scan(&lines, &ranks, &text, 8), "{text:?}");
            }
            assert!(found > 100 && open > 100, "{found} {open}");
        }
    }
}

//! User regex queries `/.../`: Otzaria's `user_regex.rs` (its `parse`,
//! `fold_pattern` and the `Word` / `Sequence` kinds), as FST walks.
//!
//! - Detection (Otzaria's Dart `UserRegexQuery._isWrapped`): the trimmed
//!   query is longer than 2 chars, starts and ends with `/`, and has no inner
//!   slash next to a space (`/a/ /b/` is two words, not a regex).
//! - The inner pattern is folded the way the index folds text: Hebrew marks
//!   (U+0591..U+05C7) dropped, maqaf / paseq a space, geresh and typographic
//!   single quotes `'`, gershayim and typographic double quotes `"`. At most
//!   [`MAX_PATTERN_CHARS`] chars, a safety bound only (a host's own limit,
//!   e.g. Otzaria's 300, is the host's check).
//! - Parsed case-insensitively in the Rust `regex` dialect (classes, `\w`,
//!   `{m,n}`, alternation, Unicode classes; no lookaround, no
//!   backreferences). Word boundaries, empty items and whitespace at the
//!   edges are dropped; a term pattern is whole-term (implicitly `\A...\z`).
//!   An edge `^` / `$` (Otzaria 7.0.0) anchors the LINE: the pattern becomes
//!   a line pattern, `^` also holding past leading numbering such as `(x) `
//!   and `$` before a closing `{x}` (`line_regex`); an anchor on the wrong
//!   edge (`/$a/`, `/a^/`) is invalid.
//! - The top level is split on whitespace separators into words, each
//!   Otzaria's `Word` (a term set). Several words are AND-ed like plain
//!   words (a named difference from Otzaria's `Sequence`, an adjacent ordered
//!   phrase): distance and order come only from the search's distance
//!   options. Each word compiles as Otzaria's `prepare_term_part`:
//!   classes narrowed to its term alphabet, lazy made greedy, long bounded
//!   repeats unbounded, an anchored dense DFA (its `term_automaton`) and a
//!   verifier when relaxing let in more terms. The DFA is walked over the
//!   term dictionary, quote transparent (Otzaria's `QuoteTransparent`),
//!   capped shortest first like every other walk here, with the
//!   matched-terms sink.
//! - Otzaria's third kind, `Line` (a pattern crossing spaces explicitly,
//!   inner anchors / `\b`, or a word made only of wildcards among several),
//!   is matched on each line's TEXT: `parse` reports it as
//!   [`UserRegexError::LineKind`] and [`parse_line`] compiles it (`crate::search::_regex::line`).

use std::sync::{Arc, OnceLock};

use regex::{Regex, RegexBuilder};
use regex_automata::dfa::{dense, Automaton as _, StartKind};
use regex_automata::nfa::thompson::{self, WhichCaptures};
use regex_automata::util::primitives::StateID;
use regex_automata::util::start;
use regex_automata::{Anchored, MatchKind};
use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir, HirKind, Look, Repetition};
use tantivy::query::{EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight};
use tantivy::schema::Field;
use tantivy_fst::Automaton;

use crate::search::term_expansion::ignore_quotes::QuoteFree;
use crate::search::term_expansion::options_automaton::DEFAULT_MAX_EXPANDED_TERMS;

/// Otzaria's `MAX_BOUNDED_REPEAT`: a bounded repetition above it is
/// unbounded for the walk (the verifier keeps the bound).
const MAX_BOUNDED_REPEAT: u32 = 7;
/// Otzaria's `TERM_COST_LIMIT` / `REGEX_COST_LIMIT`.
const TERM_COST_LIMIT: u64 = 2_000;
const REGEX_COST_LIMIT: u64 = 20_000;
/// Otzaria's `LINE_REGEX_SIZE_LIMIT` (the verifier's limits).
const VERIFY_SIZE_LIMIT: usize = 8 << 20;
/// Otzaria's `term_automaton` limits.
const NFA_SIZE_LIMIT: usize = 10 << 20;
const DFA_SIZE_LIMIT: usize = 32 << 20;
const DETERMINIZE_SIZE_LIMIT: usize = 64 << 20;

/// The inner pattern's length limit: a safety bound against a host passing
/// a whole text by mistake, far above any typed pattern. The compile's own
/// size limits bound the work a pattern may cause; a host's limit for its
/// users (Otzaria's `MAX_PATTERN_CHARS`, 300) is checked by the host.
pub const MAX_PATTERN_CHARS: usize = 10_000;

/// Why a wrapped query is not a term regex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserRegexError {
    /// Longer than [`MAX_PATTERN_CHARS`], empty, a syntax error, only
    /// anchors / spaces, or too complex to compile (Otzaria: kind `Invalid`;
    /// the app then searches the query as plain text).
    Invalid(String),
    /// Otzaria's `Line` kind (`CrossSpace`): matched on the line text, not
    /// on dictionary terms. Compiled by [`parse_line`].
    LineKind,
}

impl std::fmt::Display for UserRegexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UserRegexError::Invalid(r) => write!(f, "invalid user regex: {r}"),
            UserRegexError::LineKind => write!(
                f,
                "user regex crosses spaces or uses inner anchors (Otzaria's line kind): matched on the line text (parse_line)"
            ),
        }
    }
}

/// True when `query` is a wrapped regex `/.../` (Otzaria's `_isWrapped`):
/// trimmed, longer than 2 (UTF-16) chars, starts and ends with `/`, and no
/// slash next to a space between the outer slashes.
pub fn is_wrapped(query: &str) -> bool {
    let q = query.trim();
    if q.encode_utf16().count() <= 2 || !q.starts_with('/') || !q.ends_with('/') {
        return false;
    }
    let inner: Vec<char> = q[1..q.len() - 1].chars().collect();
    !inner
        .windows(2)
        .any(|w| (w[0].is_whitespace() && w[1] == '/') || (w[0] == '/' && w[1].is_whitespace()))
}

/// What a query is, as Otzaria's `parse_user_regex` reports it: `"none"`
/// (not wrapped in `/.../`), `"invalid"` (searched as plain text),
/// `"word"` (one word), `"words"` (several, each a word walk, AND-ed), or `"line"` (Otzaria's line kind, matched on the line
/// text).
pub fn classify(query: &str) -> &'static str {
    if !is_wrapped(query) {
        return "none";
    }
    match parse(query) {
        Ok(re) if re.words.len() == 1 => "word",
        Ok(_) => "words",
        // a line pattern that cannot compile is invalid (Otzaria's line_plan error)
        Err(UserRegexError::LineKind) if parse_line(query).is_ok() => "line",
        Err(UserRegexError::LineKind) => "invalid",
        Err(UserRegexError::Invalid(_)) => "invalid",
    }
}

/// Folds the pattern as the index folds text (Otzaria's `fold_pattern`):
/// marks dropped (the U+0591..U+05C7 block and every word mark), maqaf and
/// paseq a space, Hebrew and typographic quotes as ASCII, presentation forms
/// decomposed (their marks dropped), invisible chars dropped.
pub fn fold_pattern(raw: &str) -> String {
    use crate::tokenizer::character_classifier::{fold_presentation_form, is_invisible, is_word_mark};
    let dropped_mark =
        |c: char| (matches!(c, '\u{0591}'..='\u{05C7}') && !matches!(c, '\u{05BE}' | '\u{05C0}')) || is_word_mark(c);
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if dropped_mark(c) || is_invisible(c) {
            continue;
        }
        match c {
            '\u{05F3}' | '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{05F4}' | '\u{201C}' | '\u{201D}' => out.push('"'),
            '\u{05BE}' | '\u{05C0}' => out.push(' '),
            _ => match fold_presentation_form(c) {
                Some(folded) => out.extend(folded.chars().filter(|c| !is_word_mark(*c))),
                None => out.push(c),
            },
        }
    }
    out
}

/// A parsed term regex: one whole-term pattern per word, in order.
#[derive(Debug, Clone)]
pub struct UserRegex {
    /// Each word's exact pattern (printed from the parsed, case-folded HIR);
    /// [`HebrewRegexQuery::new`] takes one.
    pub words: Vec<String>,
    /// The same words compiled (once, by [`parse`]): [`HebrewRegexQuery::compiled`]
    /// takes one without compiling it again.
    pub compiled: Vec<RegexWord>,
}

/// One word of a term regex, compiled (Otzaria's `prepare_term_part`): its
/// exact pattern and the walk's automaton. Compiled once per request
/// ([`parse`]) and handed to the query ([`HebrewRegexQuery::compiled`]);
/// nothing keeps it after the request (no process-wide cache).
#[derive(Clone)]
pub struct RegexWord {
    pattern: String,
    part: Arc<TermPart>,
}

impl RegexWord {
    /// Compiles one word pattern of [`UserRegex::words`].
    pub fn compile(pattern: &str) -> Result<RegexWord, UserRegexError> {
        Ok(RegexWord { pattern: pattern.to_string(), part: build_term_part(pattern)? })
    }

    /// The word's exact pattern.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }
}

impl std::fmt::Debug for RegexWord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RegexWord").field(&self.pattern).finish()
    }
}

/// Otzaria's `strip_captures` (its `relax` makes lazy quantifiers greedy
/// for the walk: a whole term has one match either way).
fn strip_captures(hir: Hir) -> Hir {
    match hir.into_kind() {
        // a multi-line anchor is a plain one: a searched line has no line break
        HirKind::Look(Look::StartLF | Look::StartCRLF) => Hir::look(Look::Start),
        HirKind::Look(Look::EndLF | Look::EndCRLF) => Hir::look(Look::End),
        HirKind::Capture(capture) => strip_captures(*capture.sub),
        HirKind::Concat(subs) => Hir::concat(subs.into_iter().map(strip_captures).collect()),
        HirKind::Alternation(subs) => Hir::alternation(subs.into_iter().map(strip_captures).collect()),
        HirKind::Repetition(rep) => Hir::repetition(Repetition {
            sub: Box::new(strip_captures(*rep.sub)),
            ..rep
        }),
        kind => rebuild(kind),
    }
}

fn rebuild(kind: HirKind) -> Hir {
    match kind {
        HirKind::Empty => Hir::empty(),
        HirKind::Literal(lit) => Hir::literal(lit.0),
        HirKind::Class(class) => Hir::class(class),
        HirKind::Look(look) => Hir::look(look),
        HirKind::Repetition(rep) => Hir::repetition(rep),
        HirKind::Capture(capture) => Hir::capture(capture),
        HirKind::Concat(subs) => Hir::concat(subs),
        HirKind::Alternation(subs) => Hir::alternation(subs),
    }
}

/// Otzaria's `top_elements`: the top-level concatenation, every literal
/// split into its characters (a merged literal may hold a space).
fn top_elements(hir: Hir) -> Vec<Hir> {
    let subs = match hir.into_kind() {
        HirKind::Concat(subs) => subs,
        kind => vec![rebuild(kind)],
    };
    let mut out = Vec::with_capacity(subs.len());
    for sub in subs {
        match sub.kind() {
            HirKind::Literal(lit) => match std::str::from_utf8(&lit.0) {
                Ok(text) => {
                    for c in text.chars() {
                        let mut buf = [0u8; 4];
                        out.push(Hir::literal(c.encode_utf8(&mut buf).as_bytes().to_vec()));
                    }
                }
                Err(_) => out.push(sub),
            },
            _ => out.push(sub),
        }
    }
    out
}

pub(crate) fn literal_text(hir: &Hir) -> Option<&str> {
    match hir.kind() {
        HirKind::Literal(lit) => std::str::from_utf8(&lit.0).ok(),
        _ => None,
    }
}

/// Otzaria's `is_separator`: whitespace and nothing else, at least once.
pub(crate) fn is_separator(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Literal(_) => literal_text(hir).is_some_and(|t| t.chars().all(char::is_whitespace)),
        HirKind::Class(Class::Unicode(class)) => {
            !class.ranges().is_empty()
                && class.ranges().iter().all(|r| (r.start()..=r.end()).all(char::is_whitespace))
        }
        HirKind::Repetition(rep) => rep.min >= 1 && is_separator(&rep.sub),
        _ => false,
    }
}

fn class_contains(class: &ClassUnicode, c: char) -> bool {
    class.ranges().iter().any(|r| r.start() <= c && c <= r.end())
}

/// Otzaria's `has_explicit_whitespace`: a literal space, or a class with a
/// space and no letter (`[ ,]`, `\W`); `.` and `[^x]` have letters too.
fn has_explicit_whitespace(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Literal(_) => literal_text(hir).is_some_and(|t| t.chars().any(char::is_whitespace)),
        HirKind::Class(Class::Unicode(class)) => {
            class_contains(class, ' ') && !class_contains(class, '\u{05D0}') && !class_contains(class, 'a')
        }
        HirKind::Class(Class::Bytes(_)) | HirKind::Empty | HirKind::Look(_) => false,
        HirKind::Repetition(rep) => has_explicit_whitespace(&rep.sub),
        HirKind::Capture(capture) => has_explicit_whitespace(&capture.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().any(has_explicit_whitespace),
    }
}

/// Otzaria's `is_wildcard_word`: a word that names no letter of its own
/// (`.*`, `\S+`).
fn is_wildcard_word(hir: &Hir) -> bool {
    fn literal_free(hir: &Hir) -> bool {
        match hir.kind() {
            HirKind::Literal(_) => false,
            HirKind::Class(Class::Unicode(class)) => class_contains(class, '\u{05D0}'),
            HirKind::Class(Class::Bytes(_)) => true,
            HirKind::Empty | HirKind::Look(_) => true,
            HirKind::Repetition(rep) => literal_free(&rep.sub),
            HirKind::Capture(capture) => literal_free(&capture.sub),
            HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().all(literal_free),
        }
    }
    literal_free(hir)
}

/// Parses a wrapped query (Otzaria's `parse`) into a term regex.
pub fn parse(query: &str) -> Result<UserRegex, UserRegexError> {
    let (_, parts, spans_space) = split(query)?;
    if spans_space {
        return Err(UserRegexError::LineKind);
    }
    let mut words = Vec::with_capacity(parts.len());
    let mut compiled = Vec::with_capacity(parts.len());
    for part in &parts {
        let word = RegexWord::compile(&part.to_string())?;
        words.push(word.pattern.clone());
        compiled.push(word);
    }
    Ok(UserRegex { words, compiled })
}

/// Otzaria's `UserRegexKind` (its `parse_user_regex` API).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRegexKind {
    Invalid,
    SingleWord,
    WordSequence,
    CrossSpace,
}

/// Otzaria's `UserRegexPlan`: the kind, the whole folded pattern (an edge `^` / `$`
/// printed as `\A` / `\z`), each word's pattern (none for `CrossSpace`), and why
/// it is `Invalid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRegexPlan {
    pub kind: UserRegexKind,
    pub pattern: String,
    pub words: Vec<String>,
    pub reason: Option<String>,
}

/// Otzaria's `parse_user_regex`: [`parse`] / [`parse_line`] as one classification.
pub fn plan(query: &str) -> UserRegexPlan {
    let invalid = |reason: String| UserRegexPlan {
        kind: UserRegexKind::Invalid,
        pattern: String::new(),
        words: Vec::new(),
        reason: Some(reason),
    };
    let reason = |e: UserRegexError| match e {
        UserRegexError::Invalid(r) => r,
        other => other.to_string(),
    };
    let (elements, parts, spans_space) = match split(query) {
        Ok(split) => split,
        Err(e) => return invalid(reason(e)),
    };
    let pattern = Hir::concat(elements.clone()).to_string();
    if spans_space {
        return match crate::search::_regex::line::LinePlan::new(&elements) {
            Ok(_) => UserRegexPlan { kind: UserRegexKind::CrossSpace, pattern, words: Vec::new(), reason: None },
            Err(e) => invalid(e),
        };
    }
    let mut words = Vec::with_capacity(parts.len());
    for part in &parts {
        let word = part.to_string();
        if let Err(e) = build_term_part(&word) {
            return invalid(reason(e));
        }
        words.push(word);
    }
    let kind = if words.len() == 1 { UserRegexKind::SingleWord } else { UserRegexKind::WordSequence };
    UserRegexPlan { kind, pattern, words, reason: None }
}

/// A whole-term matcher of one word pattern of a plan ([`UserRegexPlan::words`]):
/// matches a term only as a whole, case-insensitively (linear time, unlike a
/// backtracking host regex).
#[derive(Debug, Clone)]
pub struct WholeTermRegex(regex::Regex);

impl WholeTermRegex {
    pub fn new(word: &str) -> Result<WholeTermRegex, String> {
        regex::RegexBuilder::new(&format!(r"\A(?:{word})\z"))
            .case_insensitive(true)
            .build()
            .map(WholeTermRegex)
            .map_err(|e| e.to_string())
    }

    /// True when the whole `term` matches.
    pub fn is_match(&self, term: &str) -> bool {
        self.0.is_match(term)
    }
}

/// Parses a wrapped query of Otzaria's `Line` kind into its line plan
/// (Otzaria's `parse` + `line_plan`). `Err(Invalid)` when it is a term regex
/// (a `Word` / `Sequence`) or cannot compile.
pub fn parse_line(query: &str) -> Result<crate::search::_regex::line::LinePlan, UserRegexError> {
    let (elements, _, spans_space) = split(query)?;
    if !spans_space {
        return Err(UserRegexError::Invalid("not a line pattern".into()));
    }
    crate::search::_regex::line::LinePlan::new(&elements).map_err(UserRegexError::Invalid)
}

/// Otzaria's `parse` up to the kind: the top-level elements (edge
/// separators, word boundaries and empty items dropped; an edge `^` / `$`
/// kept, which makes the pattern a line pattern, Otzaria 7.0.0), the words they split into, and whether the
/// pattern spans a space (the `Line` kind).
fn split(query: &str) -> Result<(Vec<Hir>, Vec<Hir>, bool), UserRegexError> {
    let trimmed = query.trim();
    let inner = trimmed
        .strip_prefix('/')
        .and_then(|rest| rest.strip_suffix('/'))
        .ok_or_else(|| UserRegexError::Invalid("not wrapped in /.../".into()))?;
    if inner.chars().count() > MAX_PATTERN_CHARS {
        return Err(UserRegexError::Invalid(format!("longer than {MAX_PATTERN_CHARS} characters")));
    }
    let folded = fold_pattern(inner);
    if folded.trim().is_empty() {
        return Err(UserRegexError::Invalid("empty pattern".into()));
    }
    let hir = regex_syntax::ParserBuilder::new()
        .case_insensitive(true)
        .unicode(true)
        .utf8(true)
        .nest_limit(40)
        .build()
        .parse(&folded)
        .map_err(|e| match e {
            regex_syntax::Error::Parse(e) => UserRegexError::Invalid(format!("syntax: {}", e.kind())),
            regex_syntax::Error::Translate(e) => UserRegexError::Invalid(format!("syntax: {}", e.kind())),
            other => UserRegexError::Invalid(format!("syntax: {other}")),
        })?;
    let mut elements = top_elements(strip_captures(hir));
    // Otzaria 7.0.0: an edge `^` / `$` anchors the line (kept, the pattern
    // becomes a line pattern); one on the wrong edge can never hold.
    let (mut line_start, mut line_end) = (false, false);
    loop {
        let edge = |e: &Hir| matches!(e.kind(), HirKind::Look(_) | HirKind::Empty) || is_separator(e);
        let is_look = |e: &Hir, want: Look| matches!(e.kind(), HirKind::Look(l) if *l == want);
        if elements.first().is_some_and(|e| is_look(e, Look::Start)) {
            line_start = true;
            elements.remove(0);
        } else if elements.last().is_some_and(|e| is_look(e, Look::End)) {
            line_end = true;
            elements.pop();
        } else if elements.first().is_some_and(|e| is_look(e, Look::End))
            || elements.last().is_some_and(|e| is_look(e, Look::Start))
        {
            return Err(UserRegexError::Invalid("anchor on the wrong edge".into()));
        } else if elements.first().is_some_and(edge) {
            elements.remove(0);
        } else if elements.last().is_some_and(edge) {
            elements.pop();
        } else {
            break;
        }
    }
    if elements.is_empty() {
        return Err(UserRegexError::Invalid("matches only anchors or spaces".into()));
    }
    let inner_looks = elements.iter().any(|e| !e.properties().look_set().is_empty());
    let mut parts: Vec<Vec<Hir>> = vec![Vec::new()];
    for element in &elements {
        if is_separator(element) {
            if parts.last().is_some_and(|p| !p.is_empty()) {
                parts.push(Vec::new());
            }
        } else {
            parts.last_mut().expect("one part at least").push(element.clone());
        }
    }
    let parts: Vec<Hir> = parts.into_iter().map(Hir::concat).collect();
    // An edge `^` or `$` is kept: only a line pattern can tell where a line starts or ends.
    if line_start {
        elements.insert(0, Hir::look(Look::Start));
    }
    if line_end {
        elements.push(Hir::look(Look::End));
    }
    let spans_space = line_start
        || line_end
        || inner_looks
        || parts.iter().any(has_explicit_whitespace)
        || (parts.len() > 1 && parts.iter().any(is_wildcard_word));
    Ok((elements, parts, spans_space))
}

/// A line pattern's word atom (letters and letter classes, `pattern`) as
/// a whole-term automaton, quote transparent: any text before it unless
/// `start`, after it unless `end` ([`fragment_automaton`] for a pattern).
pub fn pattern_automaton(pattern: &Hir, start: bool, end: bool) -> Result<QuoteFree<RegexTermAutomaton>, String> {
    let any = || {
        Hir::repetition(Repetition {
            min: 0,
            max: None,
            greedy: true,
            sub: Box::new(Hir::class(Class::Unicode(ClassUnicode::new([ClassUnicodeRange::new('\0', char::MAX)])))),
        })
    };
    let mut parts = Vec::with_capacity(3);
    if !start {
        parts.push(any());
    }
    parts.push(pattern.clone());
    if !end {
        parts.push(any());
    }
    let dfa = build_dfa(&Hir::concat(parts))?;
    Ok(QuoteFree::new(RegexTermAutomaton(Arc::new(TermPart { dfa, verify: None })), true))
}

/// A line pattern's candidate clause as a whole-term automaton, quote
/// transparent (Otzaria's `contains_part` / `glued_part`): the term is
/// `fragment`, with any text before it unless `start` and after it unless
/// `end` (`.*fragment.*` when neither).
pub fn fragment_automaton(fragment: &str, start: bool, end: bool) -> Result<QuoteFree<RegexTermAutomaton>, String> {
    pattern_automaton(&Hir::literal(fragment.as_bytes().to_vec()), start, end)
}

/// Otzaria's `TERM_ALPHABET`: letters, digits and quotes that index terms
/// are made of. Classes are narrowed to it for the walk.
fn term_alphabet() -> &'static ClassUnicode {
    static A: OnceLock<ClassUnicode> = OnceLock::new();
    A.get_or_init(|| {
        ClassUnicode::new([
            ClassUnicodeRange::new('"', '"'),
            ClassUnicodeRange::new('\'', '\''),
            ClassUnicodeRange::new('0', '9'),
            ClassUnicodeRange::new('a', 'z'),
            ClassUnicodeRange::new('\u{05D0}', '\u{05EA}'),
            ClassUnicodeRange::new('\u{05F0}', '\u{05F2}'),
        ])
    })
}

/// Otzaria's `cost`: roughly the automaton states compiling `hir` takes.
pub(crate) fn cost(hir: &Hir) -> u64 {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => 1,
        HirKind::Literal(lit) => lit.0.len() as u64,
        HirKind::Class(Class::Unicode(class)) => 1 + class.ranges().len() as u64,
        HirKind::Class(Class::Bytes(class)) => 1 + class.ranges().len() as u64,
        HirKind::Repetition(rep) => {
            let copies = u64::from(rep.max.unwrap_or(rep.min).max(rep.min)).max(1) + 1;
            cost(&rep.sub).saturating_mul(copies)
        }
        HirKind::Capture(capture) => cost(&capture.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => {
            subs.iter().fold(0u64, |acc, sub| acc.saturating_add(cost(sub)))
        }
    }
}

fn has_bounded_repetition(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Repetition(rep) => rep.max.is_some_and(|max| max > 1) || has_bounded_repetition(&rep.sub),
        HirKind::Capture(capture) => has_bounded_repetition(&capture.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().any(has_bounded_repetition),
        _ => false,
    }
}

/// Otzaria's `narrow`: every class narrowed to the term alphabet.
fn narrow(hir: &Hir) -> Hir {
    match hir.kind() {
        HirKind::Class(Class::Unicode(class)) => {
            let mut narrowed = class.clone();
            narrowed.intersect(term_alphabet());
            Hir::class(Class::Unicode(narrowed))
        }
        HirKind::Repetition(rep) => Hir::repetition(Repetition { sub: Box::new(narrow(&rep.sub)), ..rep.clone() }),
        HirKind::Capture(capture) => narrow(&capture.sub),
        HirKind::Concat(subs) => Hir::concat(subs.iter().map(narrow).collect()),
        HirKind::Alternation(subs) => Hir::alternation(subs.iter().map(narrow).collect()),
        _ => hir.clone(),
    }
}

/// Otzaria's `relax`: classes narrowed, lazy made greedy, long (or, when
/// `aggressive`, every) bounded repetitions unbounded. The flag says the
/// result accepts terms the pattern does not (the verifier then decides).
fn relax(hir: &Hir, aggressive: bool) -> (Hir, bool) {
    match hir.kind() {
        HirKind::Class(Class::Unicode(class)) => {
            let mut narrowed = class.clone();
            narrowed.intersect(term_alphabet());
            (Hir::class(Class::Unicode(narrowed)), false)
        }
        HirKind::Repetition(rep) => {
            let (sub, changed) = relax(&rep.sub, aggressive);
            let limit = if aggressive { 1 } else { MAX_BOUNDED_REPEAT };
            // A bounded count of bounded counts multiplies the DFA's states.
            let nested = rep.max.is_some_and(|max| max > 1) && has_bounded_repetition(&sub);
            let long = nested || rep.min > limit || rep.max.is_some_and(|max| max > limit);
            let (min, max) = if long { (rep.min.min(limit), None) } else { (rep.min, rep.max) };
            (Hir::repetition(Repetition { min, max, greedy: true, sub: Box::new(sub) }), changed || long)
        }
        HirKind::Capture(capture) => relax(&capture.sub, aggressive),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => {
            let mut changed = false;
            let relaxed: Vec<Hir> = subs
                .iter()
                .map(|sub| {
                    let (r, c) = relax(sub, aggressive);
                    changed |= c;
                    r
                })
                .collect();
            let hir = if matches!(hir.kind(), HirKind::Concat(_)) {
                Hir::concat(relaxed)
            } else {
                Hir::alternation(relaxed)
            };
            (hir, changed)
        }
        _ => (hir.clone(), false),
    }
}

/// Otzaria's `term_automaton::TermDfa`: one anchored dense DFA (a match is
/// decided on the end-of-input transition: whole-term).
#[derive(Debug)]
struct TermDfa {
    dfa: dense::DFA<Vec<u32>>,
    start: StateID,
}

/// Otzaria's `build_dfa` (+ its `check_supported`, which `relax` satisfies).
fn build_dfa(hir: &Hir) -> Result<TermDfa, String> {
    let nfa = thompson::Compiler::new()
        .configure(thompson::Config::new().nfa_size_limit(Some(NFA_SIZE_LIMIT)).which_captures(WhichCaptures::None))
        .build_from_hir(hir)
        .map_err(|e| format!("regex too large: {e}"))?;
    let dfa = dense::Builder::new()
        .configure(
            dense::Config::new()
                .match_kind(MatchKind::All)
                .start_kind(StartKind::Anchored)
                .minimize(false)
                .dfa_size_limit(Some(DFA_SIZE_LIMIT))
                .determinize_size_limit(Some(DETERMINIZE_SIZE_LIMIT)),
        )
        .build_from_nfa(&nfa)
        .map_err(|e| format!("regex DFA too large: {e}"))?;
    let start = dfa
        .start_state(&start::Config::new().anchored(Anchored::Yes))
        .map_err(|e| format!("DFA start state: {e}"))?;
    Ok(TermDfa { dfa, start })
}

/// One compiled regex word: the walk's DFA over the relaxed pattern, and the
/// verifier when relaxing let in terms the pattern rejects.
#[derive(Debug)]
struct TermPart {
    dfa: TermDfa,
    verify: Option<Regex>,
}

type Compiled = Result<Arc<TermPart>, UserRegexError>;

/// Otzaria's `term_automaton::check_supported`, after `relax`: a byte class
/// (`(?-u:...)`) is not a term regex (Otzaria: invalid, searched as text).
fn check_supported(hir: &Hir) -> Result<(), String> {
    match hir.kind() {
        HirKind::Look(_) => Err("empty-width assertions are not supported in term regexes".into()),
        HirKind::Class(Class::Bytes(_)) => Err("byte classes are not supported in term regexes".into()),
        HirKind::Repetition(rep) => check_supported(&rep.sub),
        HirKind::Capture(cap) => check_supported(&cap.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().try_for_each(check_supported),
        HirKind::Empty | HirKind::Literal(_) | HirKind::Class(_) => Ok(()),
    }
}

/// Otzaria's `prepare_term_part` (Otzaria also keeps its DFAs in a
/// process-wide cache; here a request compiles each word once and keeps it
/// only while it runs: [`RegexWord`]).
fn build_term_part(pattern: &str) -> Compiled {
    let exact = regex_syntax::Parser::new()
        .parse(pattern)
        .map_err(|e| UserRegexError::Invalid(format!("syntax: {e}")))?;
    let mut last_error = String::from("too large");
    for aggressive in [false, true] {
        let (relaxed, changed) = relax(&exact, aggressive);
        if cost(&relaxed) > TERM_COST_LIMIT {
            continue;
        }
        match check_supported(&relaxed).and_then(|()| build_dfa(&relaxed)) {
            Ok(dfa) => {
                let verify = if changed {
                    // Terms are made of the narrowed alphabet: the narrowed
                    // exact pattern decides them alike, and compiles smaller.
                    let narrowed = narrow(&exact);
                    if cost(&narrowed) > REGEX_COST_LIMIT {
                        return Err(UserRegexError::Invalid("too complex: bounded repetitions too large".into()));
                    }
                    Some(
                        RegexBuilder::new(&format!(r"\A(?:{narrowed})\z"))
                            .case_insensitive(true)
                            .size_limit(VERIFY_SIZE_LIMIT)
                            .dfa_size_limit(VERIFY_SIZE_LIMIT)
                            .build()
                            .map_err(|e| UserRegexError::Invalid(format!("too complex: {e}")))?,
                    )
                } else {
                    None
                };
                return Ok(Arc::new(TermPart { dfa, verify }));
            }
            Err(e) => last_error = e,
        }
    }
    Err(UserRegexError::Invalid(format!("too complex: {last_error}")))
}

/// The walk's automaton for one regex word. With a verifier the state also
/// carries the bytes read, and a match must pass it (Otzaria verifies each
/// collected term the same way; inside [`QuoteFree`] the quote-free run
/// reads the term without its quotes, as Otzaria's `verifies`).
#[derive(Debug, Clone)]
pub struct RegexTermAutomaton(Arc<TermPart>);

impl Automaton for RegexTermAutomaton {
    type State = (StateID, Option<ReadBytes>);

    fn start(&self) -> Self::State {
        (self.0.dfa.start, self.0.verify.as_ref().map(|_| ReadBytes::default()))
    }

    fn is_match(&self, state: &Self::State) -> bool {
        let dfa = &self.0.dfa.dfa;
        dfa.is_match_state(dfa.next_eoi_state(state.0))
            && match (&self.0.verify, &state.1) {
                (Some(v), Some(bytes)) => std::str::from_utf8(&bytes.to_vec()).is_ok_and(|t| v.is_match(t)),
                _ => true,
            }
    }

    fn can_match(&self, state: &Self::State) -> bool {
        !self.0.dfa.dfa.is_dead_state(state.0)
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        let next = self.0.dfa.dfa.next_state(state.0, byte);
        (next, state.1.as_ref().map(|b| b.push(byte)))
    }
}

/// The term bytes a verifier reads, kept while the walk steps: a shared
/// list, newest byte first, so a step adds one link and copies nothing
/// (a copied buffer made a term's walk quadratic in its length, issue #55
/// item 65); the bytes are put in order only when a state is tested.
#[derive(Debug, Clone, Default)]
pub struct ReadBytes(Option<Arc<ReadLink>>);

#[derive(Debug)]
struct ReadLink {
    byte: u8,
    len: usize,
    prev: Option<Arc<ReadLink>>,
}

impl ReadBytes {
    fn push(&self, byte: u8) -> ReadBytes {
        let len = self.0.as_ref().map_or(0, |l| l.len) + 1;
        ReadBytes(Some(Arc::new(ReadLink { byte, len, prev: self.0.clone() })))
    }

    fn to_vec(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.0.as_ref().map_or(0, |l| l.len)];
        let mut at = self.0.as_deref();
        let mut i = out.len();
        while let Some(link) = at {
            i -= 1;
            out[i] = link.byte;
            at = link.prev.as_deref();
        }
        out
    }
}

/// One regex word as a walk over the term dictionary: whole-term, quote
/// transparent, capped at [`DEFAULT_MAX_EXPANDED_TERMS`] across all segments,
/// shortest first.
#[derive(Debug, Clone)]
pub struct HebrewRegexQuery {
    field: Field,
    automaton: RegexTermAutomaton,
    matched_terms_sink: Option<MatchedTermsSink>,
    max_expansions: usize,
    /// The search's cancel flag: a cancelled search ends the dictionary walk.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The scope the cap counts terms in (see [`Self::set_term_scope`]).
    term_scope: Option<tantivy::query::TermScope>,
    /// The index keeps marks in its terms: they are read as zero width.
    marked_terms: bool,
}

impl HebrewRegexQuery {
    /// `pattern` is one word of [`UserRegex::words`] (compiled here).
    pub fn new(field: Field, pattern: &str) -> Result<HebrewRegexQuery, UserRegexError> {
        Ok(HebrewRegexQuery::compiled(field, &RegexWord::compile(pattern)?))
    }

    /// `word` (compiled already, [`UserRegex::compiled`]) or, when None,
    /// `pattern` compiled here.
    pub fn of(field: Field, pattern: &str, word: Option<&RegexWord>) -> Result<HebrewRegexQuery, UserRegexError> {
        match word {
            Some(word) => Ok(HebrewRegexQuery::compiled(field, word)),
            None => HebrewRegexQuery::new(field, pattern),
        }
    }

    /// The query of a word compiled already ([`UserRegex::compiled`]).
    pub fn compiled(field: Field, word: &RegexWord) -> HebrewRegexQuery {
        HebrewRegexQuery {
            field,
            automaton: RegexTermAutomaton(word.part.clone()),
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
            cancel: None,
            term_scope: None,
            marked_terms: false,
        }
    }

    /// The index keeps marks in its terms (`keep_marks`): the folded pattern
    /// (marks dropped) then reads them as zero width
    /// ([`crate::search::term_expansion::ignore_nikud::MarkFree`]), matching what it matches on the
    /// mark-stripped index.
    pub fn set_marked_terms(&mut self, marked_terms: bool) {
        self.marked_terms = marked_terms;
    }

    /// Collects the matched forms into `sink` during the search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// Overrides the expansion cap.
    pub fn set_max_expansions(&mut self, cap: usize) {
        self.max_expansions = cap;
    }

    /// Ends the dictionary walk once `cancel` is cancelled (the search then
    /// reports [`crate::Error::Cancelled`]); None = not cancellable.
    pub fn set_cancel(&mut self, cancel: Option<&crate::CancelToken>) {
        self.cancel = cancel.map(|t| t.flag());
    }

    /// Under the cap, only the terms with a document in `scope` are kept and
    /// counted (the cap and truncation of a filtered search, NE-013).
    pub fn set_term_scope(&mut self, scope: tantivy::query::TermScope) {
        self.term_scope = Some(scope);
    }

    /// The automaton the walk runs.
    pub fn automaton(&self) -> QuoteFree<RegexTermAutomaton> {
        QuoteFree::new(self.automaton.clone(), true)
    }

    fn plan<'s>(&'s self, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search::term_expansion::ignore_nikud::WeightPlan<'s> {
        crate::search::term_expansion::ignore_nikud::WeightPlan {
            field: self.field,
            cancel: self.cancel.clone(),
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            scope: self.term_scope.clone(),
            segments,
            pinned: Vec::new(),
            marked_terms: self.marked_terms,
            mark_free: self.marked_terms,
            rank: None,
        }
    }

    /// This word as a span slot, capped across all segments.
    pub fn span_slot(&self, searcher: &tantivy::Searcher) -> tantivy::Result<Arc<dyn SpanTermSource>> {
        Ok(self.plan(Some(searcher.segment_readers())).span(self.automaton()))
    }
}

impl Query for HebrewRegexQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(self.plan(enable_scoring.searcher().map(|s| s.segment_readers())).boxed(self.automaton()))
    }
}

pub mod line {
//! Otzaria's `Line` kind of user regex (`user_regex.rs`: `line_plan`,
//! `required_clauses`, `LineView`, `LinePlan::is_match` / `find`), ported
//! as Otzaria does it: a pattern that spans a space explicitly (an explicit
//! space class such as `[ ,]`, inner anchors or `\b`, a wildcard-only word in
//! a sequence) is matched on each line's TEXT, not on dictionary terms.
//!
//! - [`LinePlan`]: the regex with a word boundary implied on each edge that
//!   can be a word character, a prefilter without word-boundary assertions
//!   (the regex crate runs it as a DFA; a Unicode `\b` forces its slow
//!   engines), and the pattern's required fixed words as AND-ed clauses (an
//!   OR of fragments each). The engine turns the selective clauses into
//!   candidate lines from the index; the host supplies their texts.
//! - [`LineView`]: a line as the pattern sees it (Otzaria's app
//!   `cleanLineForSearch` plus the index foldings), with a map from every
//!   view byte to the UTF-16 range of the source it came from, so matches
//!   come back as UTF-16 ranges into the host's text (for highlighting).
//! - Line anchors (Otzaria 7.0.0): a pattern that asserts `^` (`\A`) or `$`
//!   (`\z`) also runs on the line without its leading (trailing) numbering
//!   (`crate::search::_cross_line::edges::content_range`: `(x) ` / `[x] ` at the start, `{x}`
//!   at the end), so `^` holds past an enumerator and `$` before a closing
//!   one; a `[x]` glued to the word is part of it and is not skipped. One
//!   match per anchor: where the pattern holds past the enumerator, the match
//!   that needs the anchor at the raw edge is dropped (Otzaria's `find`).

use regex::{Regex, RegexBuilder};
use regex_automata::{meta::Regex as LineRegex, Input};
use regex_syntax::hir::{Class, Hir, HirKind, Look, Repetition};

use crate::tokenizer::character_classifier::{fold_presentation_form, is_indexable_len, is_invisible, is_quote, is_transparent, is_word_mark};
use crate::tokenizer::html_tokenizer::tag_breaks_word;
use crate::tokenizer::html_tokenizer::skip_entity;
use crate::tokenizer::html_tokenizer::LINE_PART_BREAK;
use crate::search::_regex::{cost, literal_text};

/// Otzaria's `LINE_REGEX_SIZE_LIMIT`.
const LINE_REGEX_SIZE_LIMIT: usize = 8 << 20;
/// Otzaria's `REGEX_COST_LIMIT`.
const REGEX_COST_LIMIT: u64 = 20_000;

/// Otzaria's `CLAUSE_POSTINGS_CAP`: a clause whose terms cover more postings
/// than this narrows nothing worth reading (dropped).
pub const CLAUSE_POSTINGS_CAP: u64 = 3_000_000;
/// Otzaria's `CLAUSE_MAX_TERMS`: a partial fragment matching more terms than
/// this is not selective (dropped).
pub const CLAUSE_MAX_TERMS: usize = 50_000;

static CAP_TERMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(CLAUSE_MAX_TERMS);
static CAP_POSTINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(CLAUSE_POSTINGS_CAP);

/// The caps a clause or word atom must stay within to narrow anything:
/// [`CLAUSE_MAX_TERMS`] / [`CLAUSE_POSTINGS_CAP`] unless a test lowered them.
pub(crate) fn clause_caps() -> (usize, u64) {
    (CAP_TERMS.load(std::sync::atomic::Ordering::Relaxed), CAP_POSTINGS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Tests only (process-wide): lower the clause caps so more fixed words
/// count as not selective (the dropped-word paths run on a small library).
#[doc(hidden)]
pub fn set_clause_caps_for_tests(terms: usize, postings: u64) {
    CAP_TERMS.store(terms, std::sync::atomic::Ordering::Relaxed);
    CAP_POSTINGS.store(postings, std::sync::atomic::Ordering::Relaxed);
}
/// Otzaria's `BREAKING_TAG_NAMES` (`hebrew_query.rs`): tags the line view
/// turns into a space; every other tag vanishes.
const BREAKING_TAG_NAMES: &[&str] = &[
    "address", "article", "aside", "blockquote", "br", "caption", "center", "dd", "div", "dl", "dt",
    "figcaption", "figure", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li", "main",
    "nav", "ol", "p", "pre", "section", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul",
];

/// A fixed word every match of a line pattern contains, as the index's
/// scanner makes it a term (Otzaria's `Fragment`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fragment {
    /// The term as indexed (lowercase, marks stripped), quotes removed.
    pub text: String,
    /// The line's term starts with `text` (a separator right before it);
    /// otherwise more letters may come first.
    pub start: bool,
    /// The line's term ends with `text`; otherwise more letters may follow.
    pub end: bool,
}

/// A compiled line pattern (Otzaria's `LinePlan`).
#[derive(Debug, Clone)]
pub struct LinePlan {
    regex: LineRegex,
    prefilter: Regex,
    /// Fixed words: every clause (an OR of fragments) holds in every matching line.
    pub clauses: Vec<Vec<Fragment>>,
    /// The pattern as word positions ([`crate::search::_line_shape`]): an OR
    /// of chains, one of which every matching line meets; empty when none
    /// bounds a word.
    pub shapes: Vec<crate::search::_line_shape::Shape>,
    /// Every match spans the whole line (`^...$` on every path) and holds
    /// at most this many words: the line's `line_last` is at most this (its
    /// leading enumerator words, which `^` may skip, counted in).
    pub max_words: Option<u32>,
    /// The pattern asserts `\A` (`\z`) somewhere: it also holds after a
    /// leading (before a trailing) enumerator such as `(x) `.
    starts_line: bool,
    ends_line: bool,
    /// Every matching path requires this anchor: no dependency search is needed.
    requires_start: bool,
    requires_end: bool,
}

impl LinePlan {
    /// Otzaria's `line_plan`, from the parsed top-level elements.
    pub fn new(elements: &[Hir]) -> Result<LinePlan, String> {
        let whole = Hir::concat(elements.to_vec());
        if cost(&whole) > REGEX_COST_LIMIT {
            return Err("too complex: bounded repetitions too large".to_string());
        }
        let pattern = whole.to_string();
        let (first_word, _) = edge_chars(&whole, true);
        let (last_word, _) = edge_chars(&whole, false);
        let source = format!(
            "{}(?:{pattern}){}",
            if first_word { r"\b{start-half}" } else { "" },
            if last_word { r"\b{end-half}" } else { "" },
        );
        // `elements` come from the case-insensitive parse: their classes are
        // folded already, so folding again (`.`: every Unicode char, a large
        // part of a query's setup) changes nothing
        let build = |source: &str| {
            RegexBuilder::new(source)
                .case_insensitive(false)
                .size_limit(LINE_REGEX_SIZE_LIMIT)
                .dfa_size_limit(LINE_REGEX_SIZE_LIMIT)
                .build()
                .map_err(|e| format!("too complex: {e}"))
        };
        let looks = whole.properties().look_set();
        let requires_start = whole.properties().look_set_prefix().contains(Look::Start);
        let requires_end = whole.properties().look_set_suffix().contains(Look::End);
        let max_words = if requires_start && requires_end {
            crate::search::_line_shape::span(&whole)
                .max_starts()
                .map(|n| n.saturating_add(crate::search::_line_shape::EDGE_MARKER_WORDS))
        } else {
            None
        };
        Ok(LinePlan {
            max_words,
            regex: build_line_regex(&source)?,
            prefilter: build(&without_word_looks(&whole).to_string())?,
            clauses: required_clauses(elements),
            shapes: crate::search::_line_shape::compile(elements),
            starts_line: looks.contains(Look::Start),
            ends_line: looks.contains(Look::End),
            requires_start,
            requires_end,
        })
    }

    /// Otzaria's `LinePlan::edges`: `[0, content start, len, content end]`
    /// of `view`; the content edges stay at the line's edges unless the
    /// pattern is anchored there.
    fn edges(&self, view: &str) -> [usize; 4] {
        let mut edges = [0, 0, view.len(), view.len()];
        if self.starts_line || self.ends_line {
            let content = crate::search::_cross_line::edges::content_range(view);
            // The index keeps `[x]` glued to a word inside that word's term: skip it only spaced.
            let (lead, tail) = (&view[..content.start], &view[content.end..]);
            if self.starts_line && !lead.ends_with(']') {
                edges[1] = content.start;
            }
            if self.ends_line && !tail.starts_with('[') {
                edges[3] = content.end;
            }
        }
        edges
    }

    /// Otzaria's `LinePlan::windows`: the parts of `view` the pattern runs
    /// on: the whole line, and for an anchored pattern also the line without
    /// its edge enumerators, so `\A` and `\z` hold at either edge.
    fn windows(edges: [usize; 4]) -> impl Iterator<Item = std::ops::Range<usize>> {
        [(0, 2), (1, 2), (0, 3), (1, 3)].into_iter().filter_map(move |(s, e)| {
            let fresh = (s == 0 || edges[1] != edges[0]) && (e == 2 || edges[3] != edges[2]);
            (fresh && edges[s] < edges[e]).then(|| edges[s]..edges[e])
        })
    }

    /// True when the line view holds a non-empty match.
    pub fn is_match(&self, view: &str) -> bool {
        Self::windows(self.edges(view)).any(|w| {
            let part = &view[w];
            self.prefilter.is_match(part) && self.regex.find_iter(part).any(|m| !m.is_empty())
        })
    }

    /// Byte ranges of the non-empty matches in `view`, without overlaps
    /// (Otzaria's `LinePlan::find`).
    pub fn find(&self, view: &str) -> Vec<std::ops::Range<usize>> {
        use std::ops::Range;
        let edges = self.edges(view);
        if edges[0] == edges[1] && edges[2] == edges[3] {
            return self.regex.find_iter(view).filter(|m| !m.is_empty()).map(|m| m.range()).collect();
        }
        // Each match keeps its window, so each anchor can be tested on its
        // own without changing the text a consuming alternative sees.
        let mut found: Vec<(Range<usize>, Range<usize>)> = Self::windows(edges)
            .flat_map(|w| {
                self.regex
                    .find_iter(&view[w.clone()])
                    .filter(|m| !m.is_empty())
                    .map(move |m| (w.start + m.start()..w.start + m.end(), w.clone()))
            })
            .collect();
        let padded = format!("\n{view}\n");
        // True when the match `r` found in window `w` needs the anchor on
        // that side: the same search with only that absolute anchor disabled
        // (a sentinel line break past the window edge; the span keeps the
        // match inside the window) does not find it.
        let depends_on = |r: &Range<usize>, w: &Range<usize>, start: bool| {
            if (start && self.requires_start) || (!start && self.requires_end) {
                return true;
            }
            let m = if start {
                self.regex
                    .find(Input::new(&padded[..w.end + 1]).span(r.start + 1..w.end + 1))
                    .map(|m| m.start() - 1..m.end() - 1)
            } else {
                self.regex
                    .find(Input::new(&padded[w.start + 1..]).span(r.start - w.start..w.end - w.start))
                    .map(|m| w.start + m.start()..w.start + m.end())
            };
            m.as_ref() != Some(r)
        };
        // Prefer the content edge only over matches depending on the SAME anchor.
        if edges[1] > 0 && found.iter().any(|(r, w)| r.start == edges[1] && depends_on(r, w, true)) {
            found.retain(|(r, w)| r.start >= edges[1] || !depends_on(r, w, true));
        }
        if edges[3] < edges[2] && found.iter().any(|(r, w)| r.end == edges[3] && depends_on(r, w, false)) {
            found.retain(|(r, w)| r.end <= edges[3] || !depends_on(r, w, false));
        }
        // The windows overlap: keep the leftmost, longest match of each place.
        found.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        let mut end = 0;
        found.retain(|(r, _)| {
            let keep = r.start >= end;
            if keep {
                end = r.end;
            }
            keep
        });
        found.into_iter().map(|(range, _)| range).collect()
    }

    /// The matches of `source` (a line's text, markup included) as UTF-16
    /// `(start, end)` ranges into it; empty when the line does not match.
    /// `view` is scratch space, reused across lines.
    pub fn match_ranges(&self, source: &str, view: &mut LineView) -> Vec<(u32, u32)> {
        view.fill(source, false);
        if !self.is_match(&view.text) {
            return Vec::new();
        }
        view.fill(source, true);
        self.find(&view.text).iter().map(|r| view.source_range(r)).collect()
    }
}

/// Otzaria's `build_line_regex`: the same meta engine and limits as
/// `regex::RegexBuilder`, with bounded search inputs exposed so disabling an
/// anchor cannot let a consuming alternative eat the sentinel.
fn build_line_regex(source: &str) -> Result<LineRegex, String> {
    LineRegex::builder()
        .configure(
            LineRegex::config()
                .match_kind(regex_automata::MatchKind::LeftmostFirst)
                .utf8_empty(true)
                .nfa_size_limit(Some(LINE_REGEX_SIZE_LIMIT))
                .hybrid_cache_capacity(LINE_REGEX_SIZE_LIMIT),
        )
        // the source is a printed folded Hir ([`LinePlan::new`]): no second fold
        .syntax(regex_automata::util::syntax::Config::new().case_insensitive(false).utf8(true))
        .build(source)
        .map_err(|e| format!("too complex: {e}"))
}

fn without_word_looks(hir: &Hir) -> Hir {
    match hir.kind() {
        HirKind::Look(look) if !matches!(look, Look::Start | Look::End) => Hir::empty(),
        HirKind::Repetition(rep) => {
            Hir::repetition(Repetition { sub: Box::new(without_word_looks(&rep.sub)), ..rep.clone() })
        }
        HirKind::Capture(capture) => without_word_looks(&capture.sub),
        HirKind::Concat(subs) => Hir::concat(subs.iter().map(without_word_looks).collect()),
        HirKind::Alternation(subs) => Hir::alternation(subs.iter().map(without_word_looks).collect()),
        _ => hir.clone(),
    }
}

/// Otzaria's `WORD_CLASS` (`\w`).
fn word_class() -> &'static regex_syntax::hir::ClassUnicode {
    static W: std::sync::OnceLock<regex_syntax::hir::ClassUnicode> = std::sync::OnceLock::new();
    W.get_or_init(|| match regex_syntax::parse(r"\w").map(Hir::into_kind) {
        Ok(HirKind::Class(Class::Unicode(class))) => class,
        _ => regex_syntax::hir::ClassUnicode::empty(),
    })
}

/// Otzaria's `edge_chars`: whether the first (or last) character of a match
/// can be a word character, and whether a match can be empty there.
fn edge_chars(hir: &Hir, first: bool) -> (bool, bool) {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => (false, true),
        HirKind::Literal(_) => {
            let text = literal_text(hir).unwrap_or_default();
            let c = if first { text.chars().next() } else { text.chars().next_back() };
            (c.is_some_and(is_word_char), false)
        }
        HirKind::Class(Class::Unicode(class)) => {
            let mut word = class.clone();
            word.intersect(word_class());
            (!word.ranges().is_empty(), false)
        }
        HirKind::Class(Class::Bytes(_)) => (true, false),
        HirKind::Repetition(rep) => {
            let (word, empty) = edge_chars(&rep.sub, first);
            (word, empty || rep.min == 0)
        }
        HirKind::Capture(capture) => edge_chars(&capture.sub, first),
        HirKind::Alternation(subs) => subs.iter().fold((false, false), |acc, sub| {
            let (w, e) = edge_chars(sub, first);
            (acc.0 || w, acc.1 || e)
        }),
        HirKind::Concat(subs) => {
            let mut word = false;
            let ordered: Box<dyn Iterator<Item = &Hir>> =
                if first { Box::new(subs.iter()) } else { Box::new(subs.iter().rev()) };
            for sub in ordered {
                let (w, e) = edge_chars(sub, first);
                word |= w;
                if !e {
                    return (word, false);
                }
            }
            (word, true)
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_word_mark(c)
}

/// A view char that continues a term in the scanner: a word char, a quote
/// (inside a term or around it) or a transparent char (dropped inside a
/// term, `.` in `a.b`). Every other view char comes from the same source
/// char, or is the space of a separator, so the scanner ends a word there.
fn continues_term(c: char) -> bool {
    crate::tokenizer::character_classifier::is_word_char(c) || is_quote(c) || is_transparent(c)
}

/// True when every char `hir` can match in the view ends a term in the
/// scanner (a separator the pattern names, such as ` `, `,` or `[ ,]`), at
/// least once: the line has a word boundary there in the index too.
fn ends_terms(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Literal(_) => literal_text(hir).is_some_and(|t| !t.is_empty() && !t.chars().any(continues_term)),
        HirKind::Class(Class::Unicode(class)) => {
            !class.ranges().is_empty() && class.ranges().iter().all(|r| !(r.start()..=r.end()).any(continues_term))
        }
        HirKind::Repetition(rep) => rep.min >= 1 && ends_terms(&rep.sub),
        HirKind::Capture(capture) => ends_terms(&capture.sub),
        HirKind::Alternation(subs) => subs.iter().all(ends_terms),
        _ => false,
    }
}

/// The fixed words of the top level (Otzaria's `required_clauses`, with the
/// superset fix of Otzaria PR 66): AND-ed clauses whose candidate terms are
/// guaranteed to name every line the pattern matches. A run of literal
/// chars that continue a term is cut into terms by the index's own scanner;
/// a term is anchored at an edge only where the pattern puts a separator
/// ([`ends_terms`]) right there. A pattern edge or a wildcard leaves the edge
/// open: the line may glue more letters there (`x.ab`, `x"ab`, `\u{00B2}ab`).
/// A top-level group whose every branch is a fixed word contributes their OR.
fn required_clauses(elements: &[Hir]) -> Vec<Vec<Fragment>> {
    fn flush(run: &mut String, left: bool, right: bool, clauses: &mut Vec<Vec<Fragment>>) {
        for fragment in fragments(run, left, right) {
            if !clauses.iter().any(|c| c.len() == 1 && c[0] == fragment) {
                clauses.push(vec![fragment]);
            }
        }
        run.clear();
    }
    let mut clauses: Vec<Vec<Fragment>> = Vec::new();
    let mut run = String::new();
    let mut left_bounded = false;
    for element in elements {
        if let Some(text) = literal_text(element) {
            for c in text.chars() {
                if continues_term(c) {
                    run.push(c);
                } else {
                    flush(&mut run, left_bounded, true, &mut clauses);
                    left_bounded = true;
                }
            }
            continue;
        }
        // a line anchor is a scanner boundary too (Otzaria 7.0.0)
        let bounding = ends_terms(element) || matches!(element.kind(), HirKind::Look(Look::Start | Look::End));
        flush(&mut run, left_bounded, bounding, &mut clauses);
        left_bounded = bounding;
        if !bounding {
            if let Some(any) = alternatives(element) {
                clauses.push(any);
            }
        }
    }
    flush(&mut run, left_bounded, false, &mut clauses);
    clauses
}

/// Otzaria's `alternatives`: the literal branches of a group required at
/// least once, each its longest term, open on both edges.
fn alternatives(hir: &Hir) -> Option<Vec<Fragment>> {
    match hir.kind() {
        HirKind::Repetition(rep) if rep.min >= 1 => alternatives(&rep.sub),
        HirKind::Capture(capture) => alternatives(&capture.sub),
        HirKind::Alternation(subs) => subs
            .iter()
            .map(|sub| {
                let text: String = literal_text(sub)?.chars().map(|c| if continues_term(c) { c } else { ' ' }).collect();
                fragments(&text, false, false).into_iter().max_by_key(|f| f.text.chars().count())
            })
            .collect(),
        _ => None,
    }
}

/// The terms the index makes of `run` (the scanner itself: quotes, `''`,
/// transparent chars, case and marks as in the index), quotes removed (the
/// walk reads quotes zero-width). `left` / `right`: the run is bounded there
/// by a separator; inside the run the scanner's own cuts bound the terms. A
/// term of fewer than two letters narrows nothing; one too long to be
/// indexed is no term at all (its lines come from the long-word flag).
fn fragments(run: &str, left: bool, right: bool) -> Vec<Fragment> {
    let mut words: Vec<(String, bool)> = Vec::new();
    crate::tokenizer::html_tokenizer::scan_with(run, false, |word, span| {
        words.push((word.chars().filter(|c| !is_quote(*c)).collect(), is_indexable_len(span.term_bytes)));
    });
    let last = words.len().saturating_sub(1);
    words
        .into_iter()
        .enumerate()
        .filter(|(_, (text, indexed))| *indexed && text.chars().count() >= 2)
        .map(|(i, (text, _))| Fragment { text, start: left || i > 0, end: right || i < last })
        .collect()
}

/// What the view deletes: the marks the scanner keeps inside a word and
/// strips from its term (nikud, cantillation, combining accents). Maqaf,
/// paseq, sof pasuq and nun hafukha end a word in the scanner, so the view
/// turns them into a space (`cleanLineForSearch` deletes sof pasuq, which
/// would glue two words the index keeps apart).
fn is_dropped_mark(c: char) -> bool {
    is_word_mark(c)
}

/// Otzaria's `is_breaking_tag_name` on the text between `<` and `>`.
pub(crate) fn is_breaking_tag_name(body: &str) -> bool {
    let body = body.strip_prefix('/').unwrap_or(body);
    let len = body.bytes().take_while(u8::is_ascii_alphanumeric).count();
    (1..=10).contains(&len) && BREAKING_TAG_NAMES.iter().any(|name| name.eq_ignore_ascii_case(&body[..len]))
}

/// A line as a line pattern sees it (Otzaria's `LineView`, with the word
/// breaks of the index's scanner, so the candidate terms always name every
/// matching line): markup removed (a tag that ends a word in the scanner and
/// every entity become a space, other tags vanish), nikud and cantillation
/// removed, maqaf, paseq, sof pasuq, nun hafukha and `|` as a space,
/// whitespace collapsed and trimmed, quotes as ASCII, presentation forms
/// decomposed, invisible characters dropped, lowercase. With a map, every
/// byte of `text` knows the UTF-16 range of the source it came from.
/// A part break (U+001F) stays in the view as a char (a separator); with
/// [`Self::set_parts`] (a line of an index of lines built of parts) no tag
/// runs across it, as the index's scanner reads such a line (`scan_parts`).
#[derive(Default, Debug)]
pub struct LineView {
    pub text: String,
    starts: Vec<u32>,
    ends: Vec<u32>,
    parts: bool,
}

impl LineView {
    pub fn of(source: &str, map: bool) -> Self {
        let mut view = LineView::default();
        view.fill(source, map);
        view
    }

    /// The lines filled next are built of parts (`LineFields::text_parts`):
    /// a tag ends at its part's end, as in the index's scanner.
    pub fn set_parts(&mut self, parts: bool) {
        self.parts = parts;
    }

    pub fn fill(&mut self, source: &str, map: bool) {
        self.text.clear();
        self.starts.clear();
        self.ends.clear();
        let bytes = source.as_bytes();
        let mut pending: Option<(u32, u32)> = None;
        let mut has_tag_end = true;
        let mut sup_transparent = false;
        let mut byte = 0usize;
        let mut utf16 = 0u32;
        let units = |text: &str| if map { text.encode_utf16().count() as u32 } else { 0 };
        while byte < bytes.len() {
            let b = bytes[byte];
            if b == b'<' && has_tag_end {
                let rest = &source[byte..];
                // a text of parts: a tag ends within its part
                let part = if self.parts { rest.find(LINE_PART_BREAK).map_or(rest, |at| &rest[..at]) } else { rest };
                if let Some(close) = part.find('>') {
                    let end16 = utf16 + units(&rest[..=close]);
                    if tag_breaks_word(source, byte, byte + close, &mut sup_transparent) {
                        pending = Some(pending.map_or((utf16, end16), |(s, _)| (s, end16)));
                    }
                    byte += close + 1;
                    utf16 = end16;
                    continue;
                }
                has_tag_end = false;
            } else if b == b'&' {
                // As the scanner: an entity (a name of at most 10 units, then
                // `;`) or a bare `&` is a separator, here a space.
                let (mut end, mut unused) = (byte, 0usize);
                skip_entity(bytes, &mut end, &mut unused);
                let end16 = utf16 + units(&source[byte..=end]);
                pending = Some(pending.map_or((utf16, end16), |(s, _)| (s, end16)));
                byte = end + 1;
                utf16 = end16;
                continue;
            }
            if b < 0x80 {
                byte += 1;
                if self.parts && char::from(b) == LINE_PART_BREAK {
                    // a part break: the next part's tags are its own (the
                    // scanner's `scan_parts`); the break stays a char
                    has_tag_end = true;
                    sup_transparent = false;
                }
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C | b'|') {
                    pending = Some(pending.map_or((utf16, utf16 + 1), |(s, _)| (s, utf16 + 1)));
                } else {
                    self.flush_space(&mut pending, map);
                    self.push(char::from(b.to_ascii_lowercase()), utf16, utf16 + 1, map);
                }
                utf16 += 1;
                continue;
            }
            if !map && b == 0xD7 && bytes.get(byte + 1).is_some_and(|x| (0x90..=0xAA).contains(x)) {
                // a run of Hebrew letters (the bulk of a line): copied as it
                // is, as the char-by-char path below would push each
                self.flush_space(&mut pending, map);
                let mut end = byte + 2;
                while end + 1 < bytes.len() && bytes[end] == 0xD7 && (0x90..=0xAA).contains(&bytes[end + 1]) {
                    end += 2;
                }
                self.text.push_str(&source[byte..end]);
                byte = end;
                continue;
            }
            let c = source[byte..].chars().next().expect("not at the end");
            byte += c.len_utf8();
            let next16 = utf16 + c.len_utf16() as u32;
            if ('\u{05D0}'..='\u{05EA}').contains(&c) {
                self.flush_space(&mut pending, map);
                self.push(c, utf16, next16, map);
            } else if is_dropped_mark(c) {
                // A mark is painted with the letter it sits on.
                if map && pending.is_none() {
                    if let Some(last) = self.text.chars().next_back() {
                        let n = self.ends.len();
                        self.ends[n - last.len_utf8()..].fill(next16);
                    }
                }
            } else if c.is_whitespace() || matches!(c, '\u{05BE}' | '\u{05C0}' | '\u{05C3}' | '\u{05C6}') {
                pending = Some(pending.map_or((utf16, next16), |(s, _)| (s, next16)));
            } else if !is_invisible(c) {
                self.flush_space(&mut pending, map);
                match c {
                    '\u{05F3}' | '\u{2018}' | '\u{2019}' => self.push('\'', utf16, next16, map),
                    '\u{05F4}' | '\u{201C}' | '\u{201D}' => self.push('"', utf16, next16, map),
                    _ => match fold_presentation_form(c) {
                        Some(folded) => {
                            for f in folded.chars().filter(|f| !is_word_mark(*f)) {
                                self.push(f, utf16, next16, map);
                            }
                        }
                        None if c.is_uppercase() => {
                            for l in c.to_lowercase() {
                                self.push(l, utf16, next16, map);
                            }
                        }
                        None => self.push(c, utf16, next16, map),
                    },
                }
            }
            utf16 = next16;
        }
    }

    /// Emits a pending whitespace run as one space, unless the view is still empty.
    fn flush_space(&mut self, pending: &mut Option<(u32, u32)>, map: bool) {
        if let Some((s, e)) = pending.take() {
            if !self.text.is_empty() {
                self.push(' ', s, e, map);
            }
        }
    }

    fn push(&mut self, c: char, start: u32, end: u32, map: bool) {
        self.text.push(c);
        if map {
            self.starts.extend(std::iter::repeat_n(start, c.len_utf8()));
            self.ends.extend(std::iter::repeat_n(end, c.len_utf8()));
        }
    }

    /// The UTF-16 source range of the view's byte range (non-empty; the
    /// view must have been filled with a map).
    pub fn source_range(&self, range: &std::ops::Range<usize>) -> (u32, u32) {
        (self.starts[range.start], self.ends[range.end - 1])
    }
}

/// A line pattern over the whole library (Otzaria's `run_line_search`, as
/// candidates the host's texts decide): see [`LineIndex::line_regex_search`].
pub mod library {
use std::collections::BTreeSet;
use std::sync::Arc;

use tantivy::query::{AllQuery, BooleanQuery, EnableScoring, Occur, Query};
use tantivy::{DocId, Searcher};

use super::{clause_caps, Fragment, LinePlan};
use crate::index::fm_index::FmIndex;
use crate::index::lines::{LineIndex, LINE_FLAG_LONG_WORD};
use crate::search::_same_section::DocSetQuery;
use crate::search::searcher::streamed_hits::{MergePart, Source};
use crate::search::searcher::{CancelToken, HitScope, PlacedCollector, SearchResult};
use crate::search::snippets::session::{LineSearch, SnippetSession};
use crate::{Error, Result, ResultsOrder, SearchRequest};

/// Otzaria's `FEW_CANDIDATES` rule: once a clause names this few lines, the
/// clauses that walk the whole dictionary are skipped (fewer clauses give
/// more candidates, never fewer matches).
const FEW_POSTINGS: u64 = 10_000;

impl LineIndex {
    /// Otzaria's line kind of user regex over the library (its
    /// `run_line_search`). How the candidates are chosen: the pattern's
    /// selective fixed words ([`LinePlan::clauses`]) must all be in the line,
    /// and on an index with positions the words must also sit where the
    /// pattern puts them ([`LinePlan::shapes`], `crate::search::_line_shape`:
    /// the pattern compiled into word atoms with bounded position gaps, `^` /
    /// `$` near the line's edges, alternation as an OR). Every line the
    /// pattern matches meets that condition, so the candidates are a superset
    /// of the matches that the index narrows as far as it can (no selective
    /// word: every line in scope); the host's text check only CONFIRMS them.
    /// The hits stream in catalog order as CANDIDATES that the host's
    /// texts decide, as an index without positions streams its hits
    /// (`count_needs_text`): the session's locate gives the line's matches or
    /// None, `count_batch` counts the matching lines exactly. Book filters,
    /// position ranges, skip positions, resume and sources apply; the word
    /// options, distance, negative words and phrase alternatives do not (the
    /// whole query is the regex, as Otzaria).
    pub(crate) fn line_regex_search(
        &self,
        pattern: &str,
        request: &SearchRequest,
        peers: &[Arc<LineIndex>],
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        let plan = Arc::new(crate::search::_regex::parse_line(pattern).map_err(|e| Error::Unsupported(e.to_string()))?);
        let timing = crate::engine_timing();
        let t = std::time::Instant::now();
        // one snapshot per part, taken once: the search's searcher is these
        // (or their union) and each part's FM sidecar is its own snapshot's
        // (a reload in between must not pair a sidecar with another segment)
        let parts: Vec<(&LineIndex, Searcher)> =
            std::iter::once(self).chain(peers.iter().map(|p| p.as_ref())).map(|i| (i, i.reader.searcher())).collect();
        let searcher = match parts.as_slice() {
            [(_, one)] => one.clone(),
            _ => Searcher::union(&parts.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>())?,
        };
        let candidates = self.line_candidates(&plan, &searcher, &parts, cancel.as_ref())?;
        if timing {
            eprintln!(
                "  [timing] line regex candidates ({}): {:.1} ms",
                if candidates.is_some() { "narrowed" } else { "every line" },
                t.elapsed().as_secs_f64() * 1000.0
            );
        }
        CancelToken::check(cancel.as_ref())?;
        let query: Box<dyn Query> = candidates.unwrap_or_else(|| Box::new(AllQuery));
        let books = HitScope::of(request);
        let collector = PlacedCollector {
            fields: self.fields,
            scope: books.clone(),
            drop_sections: None,
            keep_docs: false,
            after: request.after_position,
        };
        let mut session = SnippetSession::for_line_regex(
            LineSearch { plan, term: pattern.trim().to_string(), parts: self.fields.text_parts },
            request.context_words,
            self.options.keep_marks,
            cancel.clone(),
        );
        session.count_needs_text = true;
        let weight: Arc<dyn tantivy::query::Weight> = Arc::from(query.weight(EnableScoring::disabled_from_searcher(&searcher))?);
        // catalog order (Otzaria sorts its line hits by catalogue): on an
        // index sorted by position each segment's scorer streams in catalog
        // order and several are merged by position, nothing collected ahead;
        // generation order, or an older index with no sort setting, collects
        // and sorts first (as every search in that order / on that index)
        let scan = |ord: usize, segment: &tantivy::SegmentReader| -> Result<Source> {
            let start = match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            let child = tantivy::collector::Collector::for_segment(&collector, ord as u32, segment)?;
            let ranges = match books.as_deref() {
                Some(scope) => Some(self.scope_doc_ranges(&searcher, segment, scope)?),
                None => None,
            };
            Ok(Source::scan(child, weight.scorer(segment, 1.0)?, segment, start, ranges))
        };
        let sorted = self.position_sorted();
        let segments = searcher.segment_readers();
        // generation order on the one catalog-ordered segment: streamed, one
        // scan per generation (its books' doc ranges), as a word search in
        // that order (issue #55 item 61)
        let groups = match segments {
            [one] if request.order == ResultsOrder::Generation && sorted && peers.is_empty() => {
                self.generation_groups(&searcher, one, books.as_ref(), &request.book_generations)?
            }
            _ => None,
        };
        let source = if let Some(groups) = groups {
            let segment = &segments[0];
            let start = match request.after_position {
                Some(after) => self.first_doc_after(segment, after)?,
                None => 0,
            };
            let first = crate::search::searcher::pool::search_pool().install(|| weight.scorer(segment, 1.0))?;
            Source::groups(weight.clone(), segment, &collector, groups, first, start, None)
        } else if request.order != ResultsOrder::Generation && sorted && peers.iter().all(|p| p.position_sorted()) {
            if let [one] = segments {
                scan(0, one)?
            } else {
                let mut parts = Vec::with_capacity(segments.len());
                for (ord, segment) in segments.iter().enumerate() {
                    parts.push(MergePart::new(scan(ord, segment)?, ord as u32));
                }
                Source::Merge { parts }
            }
        } else {
            let mut hits = Vec::new();
            for (ord, segment) in segments.iter().enumerate() {
                CancelToken::check(cancel.as_ref())?;
                let mut child = tantivy::collector::Collector::for_segment(&collector, ord as u32, segment)?;
                let alive = segment.alive_bitset();
                let mut scorer = weight.scorer(segment, 1.0)?;
                crate::search::searcher::drain_alive(scorer.as_mut(), alive, cancel.as_ref(), |doc, live| {
                    if live {
                        child.collect_doc(doc);
                    }
                    std::ops::ControlFlow::Continue(())
                })?;
                hits.extend(tantivy::collector::SegmentCollector::harvest(child));
            }
            let order = if request.order == ResultsOrder::Generation { ResultsOrder::Generation } else { ResultsOrder::Catalog };
            crate::search::order::sort_hits(&mut hits, |h| h, order, &request.book_generations);
            // docs are read only with positions, which a line search never uses
            let docs = hits.iter().map(|h| (h.line_id, 0, 0)).collect();
            Source::Hits { hits, docs, scores: None, at: 0, order: None }
        };
        let notices = if request.order == ResultsOrder::Relevance {
            vec![NOTICE_LINE_REGEX_CATALOG.to_string()]
        } else {
            Vec::new()
        };
        Ok(SearchResult::streamed_with(&self.threads, session, source, None, false, true)?.with_notices(notices))
    }

    /// Otzaria's `candidate_query`: the lines holding every selective clause
    /// (rarest first), plus the lines with a word too long to be a term (no
    /// clause can name it); None when no clause narrows the search, or
    /// the index has no line flags (a too-long word's lines are unknown).
    fn line_candidates(
        &self,
        plan: &LinePlan,
        searcher: &Searcher,
        parts: &[(&LineIndex, Searcher)],
        cancel: Option<&CancelToken>,
    ) -> Result<Option<Box<dyn Query>>> {
        // a fragment open at its start reads the FM sidecar (any place in a
        // term) when every part of the search has one; else it walks
        let sidecars = line_sidecars(searcher, parts, cancel)?;
        // each fragment's terms walked once in this call (the word clauses
        // and the position atoms often share them)
        let mut walked = Walked::new();
        // prefix walks (a fragment anchored at the term's start) first:
        // once one clause names few lines the costly ones are skipped
        let mut order: Vec<&Vec<Fragment>> = plan.clauses.iter().collect();
        order.sort_by_key(|clause| !clause.iter().all(|f| f.start));
        // each selective clause: its summed doc counts and its terms (none:
        // a fixed word no line holds)
        let mut clauses: Vec<(u64, TermSet)> = Vec::new();
        // clauses the caps dropped (too many terms or postings to be worth
        // reading while another condition may narrow; see below)
        let mut dropped: Vec<&Vec<Fragment>> = Vec::new();
        for clause in order {
            let cheap = clause.iter().all(|f| f.start);
            if !cheap && clauses.iter().any(|(postings, _)| *postings <= FEW_POSTINGS) {
                break;
            }
            let mut terms: TermSet = TermSet::default();
            let mut postings = 0u64;
            let mut selective = true;
            for fragment in clause {
                let key = (fragment.text.clone(), fragment.start, fragment.end);
                let found = match walked.get(&key) {
                    Some(found) => found.clone(),
                    None => {
                        let found = self.fragment_terms(fragment, searcher, sidecars.as_deref(), cancel, clause_caps())?.map(|(t, n)| (Arc::new(t), n));
                        walked.insert(key, found.clone());
                        found
                    }
                };
                match found {
                    Some((found, n)) => {
                        postings += n;
                        if terms.is_empty() {
                            terms = found;
                        } else {
                            Arc::make_mut(&mut terms).extend(found.iter().cloned());
                        }
                        if terms.len() >= clause_caps().0 || postings > clause_caps().1 {
                            selective = false;
                        }
                    }
                    None => selective = false,
                }
                if !selective {
                    break;
                }
            }
            if selective {
                clauses.push((if terms.is_empty() { 0 } else { postings }, terms));
            } else {
                dropped.push(clause);
            }
        }
        clauses.sort_by_key(|(postings, _)| *postings);
        // the words where the pattern puts them (index with positions): an
        // atom open at its start is walked here even when a clause above
        // named few lines and skipped its clause, since the positions need
        // its terms to narrow (`/אמר לו$/`: the words far apart in a line are
        // no candidate); the walk is shared through `walked` (issue #55 item 63)
        let shapes = self.shape_query(plan, searcher, sidecars.as_deref(), cancel, &mut walked)?;
        let mut must: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for (_, terms) in clauses {
            if terms.is_empty() {
                // a fixed word no line holds: no line matches (save the long words)
                must.push((Occur::Must, Box::new(tantivy::query::EmptyQuery)));
                continue;
            }
            // a clause the positions condition implies (every chain has an
            // atom whose terms are all the clause's: a line the chain names
            // holds one of them) names no line fewer: left out, its postings
            // are not read a second time
            if shapes.as_ref().is_some_and(|(_, chains)| chains.iter().all(|atoms| atoms.iter().any(|a| a.is_subset(&terms)))) {
                continue;
            }
            must.push((Occur::Must, Box::new(crate::ExactTermsQuery::new(self.fields.text, terms.iter().cloned().collect()))));
        }
        if let Some((shapes, _)) = shapes {
            must.push((Occur::Must, shapes));
        }
        // The caps only skip a costly condition while another one narrows:
        // when nothing is left, every line would be a candidate whose text
        // the host reads, so a dropped condition is read after all, walked up
        // to the library's line count in postings (past it, it cannot name
        // fewer lines than every line; issue #55 item 6)
        if must.is_empty() {
            if let Some(q) = self.capped_fallback(plan, &dropped, searcher, sidecars.as_deref(), cancel)? {
                must.push((Occur::Must, q));
            }
        }
        // a whole-line pattern of few words: lines of at most that many
        // (a fast-field range; long words take a position too)
        let short = match (plan.max_words, self.fields.line_last) {
            (Some(n), Some(field)) => {
                use std::ops::Bound;
                let bound = |v: u64| Bound::Included(tantivy::Term::from_field_u64(field, v));
                Some(Box::new(tantivy::query::RangeQuery::new(bound(0), bound(u64::from(n)))) as Box<dyn Query>)
            }
            _ => None,
        };
        if must.is_empty() {
            return Ok(short);
        }
        let narrowed: Box<dyn Query> = Box::new(BooleanQuery::new(must));
        let with_short = |q: Box<dyn Query>| -> Box<dyn Query> {
            match &short {
                Some(range) => Box::new(BooleanQuery::new(vec![(Occur::Must, q), (Occur::Must, range.box_clone())])),
                None => q,
            }
        };
        Ok(match long_word_lines(searcher, self.fields.line_flags, &self.long_word_docs)? {
            LongWords::Lines(long) => {
                Some(with_short(Box::new(BooleanQuery::new(vec![(Occur::Should, narrowed), (Occur::Should, Box::new(long))]))))
            }
            LongWords::NoLine => Some(with_short(narrowed)),
            // no flags column: a line's too-long word is unknown, so the
            // fixed words cannot narrow (every line a candidate, or the short ones)
            LongWords::Unknown => short,
        })
    }


    /// The narrowing [`line_candidates`](Self::line_candidates) falls back
    /// to when the caps dropped every condition: the dropped clause naming
    /// the fewest postings, else (an index with positions) the union over the
    /// pattern's chains of one atom's terms each (a matching line meets a
    /// chain, and holds a term of every atom of it). Each walk stops past the
    /// library's line count in postings (None then: it narrows nothing).
    fn capped_fallback(
        &self,
        plan: &LinePlan,
        dropped: &[&Vec<Fragment>],
        searcher: &Searcher,
        sidecars: Option<&[Arc<FmIndex>]>,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<Box<dyn Query>>> {
        let lines = searcher.num_docs();
        let caps = (usize::MAX, lines);
        let mut best: Option<(u64, BTreeSet<Vec<u8>>)> = None;
        'clauses: for clause in dropped {
            let mut terms = BTreeSet::new();
            let mut postings = 0u64;
            for fragment in clause.iter() {
                match self.fragment_terms(fragment, searcher, sidecars, cancel, caps)? {
                    Some((t, n)) => {
                        postings += n;
                        terms.extend(t);
                    }
                    None => continue 'clauses,
                }
                if postings > lines {
                    continue 'clauses;
                }
            }
            if best.as_ref().is_none_or(|(p, _)| postings < *p) {
                best = Some((postings, terms));
            }
        }
        if best.is_none() && self.options.positions && !plan.shapes.is_empty() {
            let mut terms = BTreeSet::new();
            let mut postings = 0u64;
            let mut all = true;
            for shape in &plan.shapes {
                // the chain's cheapest atom that stays under the bound
                let mut pick: Option<(u64, BTreeSet<Vec<u8>>)> = None;
                for atom in &shape.atoms {
                    let found = match &atom.text {
                        Some(text) => self.fragment_terms(
                            &Fragment { text: text.clone(), start: atom.start, end: atom.end },
                            searcher,
                            sidecars,
                            cancel,
                            caps,
                        )?,
                        None => {
                            let automaton = super::super::pattern_automaton(&atom.pattern, atom.start, atom.end).map_err(Error::Unsupported)?;
                            self.walk_terms(&automaton, searcher, cancel, caps)?
                        }
                    };
                    if let Some((t, n)) = found {
                        if pick.as_ref().is_none_or(|(p, _)| n < *p) {
                            pick = Some((n, t));
                        }
                    }
                }
                match pick {
                    Some((n, t)) => {
                        postings += n;
                        terms.extend(t);
                    }
                    None => {
                        all = false;
                        break;
                    }
                }
                if postings > lines {
                    all = false;
                    break;
                }
            }
            if all {
                best = Some((postings, terms));
            }
        }
        Ok(best.map(|(_, terms)| -> Box<dyn Query> {
            if terms.is_empty() {
                Box::new(tantivy::query::EmptyQuery)
            } else {
                Box::new(crate::ExactTermsQuery::new(self.fields.text, terms.into_iter().collect()))
            }
        }))
    }

    /// The pattern's word-position condition ([`LinePlan::shapes`]) as a
    /// query: an OR of [`ShapeQuery`]s, each chain with the atoms that name
    /// few enough terms and postings (the rest dropped, the gaps around them
    /// widened). None when the index has no positions or some chain keeps
    /// no atom (it bounds nothing); an empty query when no chain can match.
    /// On an index of lines built of parts each chain is taken
    /// [`Shape::across_parts`](crate::search::_line_shape::Shape::across_parts).
    /// With the query, each chain's kept atoms' terms (the chains that can
    /// match: a line the query names holds, for every chain it meets, one
    /// term of each of that chain's atoms).
    #[allow(clippy::type_complexity)]
    fn shape_query(
        &self,
        plan: &LinePlan,
        searcher: &Searcher,
        sidecars: Option<&[Arc<FmIndex>]>,
        cancel: Option<&CancelToken>,
        walked: &mut Walked,
    ) -> Result<Option<(Box<dyn Query>, Vec<Vec<TermSet>>)>> {
        use crate::search::_line_shape::{without, ShapeQuery};
        if !self.options.positions || plan.shapes.is_empty() {
            return Ok(None);
        }
        let line_last = self.fields.line_last.map(|f| searcher.schema().get_field_name(f).to_string());
        let mut known: std::collections::HashMap<String, Option<TermSet>> = std::collections::HashMap::new();
        let mut alternatives: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        let mut chains: Vec<Vec<TermSet>> = Vec::new();
        let mut trivial = 0;
        for shape in &plan.shapes {
            // a text built of parts: the pattern runs on the joined text,
            // whose positions jump at each part break
            let parts_shape;
            let shape = if self.fields.text_parts {
                parts_shape = shape.across_parts();
                &parts_shape
            } else {
                shape
            };
            let mut keep = Vec::with_capacity(shape.atoms.len());
            let mut terms = Vec::new();
            let mut sets = Vec::new();
            let mut impossible = false;
            for atom in &shape.atoms {
                let key = format!("{:?}|{}|{}", atom.pattern, atom.start, atom.end);
                if !known.contains_key(&key) {
                    let found = self.atom_terms(atom, searcher, sidecars, cancel, walked)?;
                    known.insert(key.clone(), found.map(|(t, _)| t));
                }
                match &known[&key] {
                    Some(t) if t.is_empty() => impossible = true,
                    Some(t) => {
                        keep.push(true);
                        terms.push(t.iter().cloned().collect::<Vec<_>>());
                        sets.push(t.clone());
                    }
                    None => keep.push(false),
                }
            }
            if impossible {
                // a word no line holds: this chain matches no line
                continue;
            }
            let Some(kept) = without(shape, &keep) else {
                return Ok(None);
            };
            if kept.atoms.len() == 1 && kept.start_max.is_none() && kept.end_slack.is_none() {
                trivial += 1;
            }
            alternatives.push((Occur::Should, Box::new(ShapeQuery { field: self.fields.text, line_last: line_last.clone(), shape: kept, terms })));
            chains.push(sets);
        }
        // positions add nothing to a lone word with no edge bound: the word
        // clauses already ask for it, without reading positions
        if trivial == plan.shapes.len() {
            return Ok(None);
        }
        let query: Box<dyn Query> = match alternatives.len() {
            0 => Box::new(tantivy::query::EmptyQuery),
            1 => alternatives.pop().expect("one").1,
            _ => Box::new(BooleanQuery::new(alternatives)),
        };
        Ok(Some((query, chains)))
    }

    /// An atom's index terms ([`Self::fragment_terms`] for a spelled-out
    /// word, a dictionary walk of its pattern otherwise); None when it names
    /// too many to narrow anything.
    fn atom_terms(
        &self,
        atom: &crate::search::_line_shape::Atom,
        searcher: &Searcher,
        sidecars: Option<&[Arc<FmIndex>]>,
        cancel: Option<&CancelToken>,
        walked: &mut Walked,
    ) -> Result<Option<(TermSet, u64)>> {
        match &atom.text {
            // the word clauses may have walked the same fragment
            Some(text) => {
                let key = (text.clone(), atom.start, atom.end);
                if let Some(found) = walked.get(&key) {
                    return Ok(found.clone());
                }
                let found = self
                    .fragment_terms(&Fragment { text: text.clone(), start: atom.start, end: atom.end }, searcher, sidecars, cancel, clause_caps())?
                    .map(|(t, n)| (Arc::new(t), n));
                walked.insert(key, found.clone());
                Ok(found)
            }
            None => {
                let automaton = super::super::pattern_automaton(&atom.pattern, atom.start, atom.end).map_err(Error::Unsupported)?;
                Ok(self.walk_terms(&automaton, searcher, cancel, clause_caps())?.map(|(t, n)| (Arc::new(t), n)))
            }
        }
    }

    /// The index terms `automaton` accepts (marks zero width on an index
    /// that keeps them), walking the dictionary, and their summed doc
    /// counts; None when it names too many to narrow anything.
    fn walk_terms(
        &self,
        automaton: &crate::search::term_expansion::ignore_quotes::QuoteFree<super::super::RegexTermAutomaton>,
        searcher: &Searcher,
        cancel: Option<&CancelToken>,
        caps: (usize, u64),
    ) -> Result<Option<(BTreeSet<Vec<u8>>, u64)>> {
        let mut found = BTreeSet::new();
        let mut postings = 0u64;
        let mut seen = 0u64;
        for segment in searcher.segment_readers() {
            let inverted = segment.inverted_index(self.fields.text)?;
            let dict = inverted.terms();
            macro_rules! walk {
                ($a:expr) => {{
                    let mut stream = dict.search($a).into_stream()?;
                    while stream.advance() {
                        seen += 1;
                        if seen % 4096 == 0 {
                            CancelToken::check(cancel)?;
                        }
                        // summed over the segments (a term in several counts in each)
                        postings += u64::from(stream.value().doc_freq);
                        if !found.contains(stream.key()) {
                            found.insert(stream.key().to_vec());
                        }
                        if found.len() >= caps.0 || postings > caps.1 {
                            return Ok(None);
                        }
                    }
                }};
            }
            if self.options.keep_marks {
                walk!(crate::MarkFree::new(automaton));
            } else {
                walk!(automaton);
            }
        }
        Ok(Some((found, postings)))
    }

    /// The index terms `fragment` names (quote transparent, marks zero
    /// width on an index that keeps them) and their summed doc counts; None
    /// when it names too many to narrow anything.
    fn fragment_terms(
        &self,
        fragment: &Fragment,
        searcher: &Searcher,
        sidecars: Option<&[Arc<FmIndex>]>,
        cancel: Option<&CancelToken>,
        caps: (usize, u64),
    ) -> Result<Option<(BTreeSet<Vec<u8>>, u64)>> {
        let automaton = super::super::fragment_automaton(&fragment.text, fragment.start, fragment.end).map_err(Error::Unsupported)?;
        let accepts = |term: &[u8]| {
            if self.options.keep_marks {
                crate::search::term_expansion::options_automaton::run(
                    &crate::MarkFree::new(&automaton),
                    term,
                )
            } else {
                crate::search::term_expansion::options_automaton::run(&automaton, term)
            }
        };
        let field = self.fields.text;
        let mut found = BTreeSet::new();
        let mut postings = 0u64;
        let mut seen = 0u64;
        let mut keep = |term: &[u8], doc_freq: u32, found: &mut BTreeSet<Vec<u8>>| -> Result<bool> {
            seen += 1;
            if seen % 4096 == 0 {
                CancelToken::check(cancel)?;
            }
            // summed over the segments (a term in several counts in each)
            postings += u64::from(doc_freq);
            if !found.contains(term) {
                found.insert(term.to_vec());
            }
            Ok(found.len() < caps.0 && postings <= caps.1)
        };
        for (i, segment) in searcher.segment_readers().iter().enumerate() {
            let inverted = segment.inverted_index(field)?;
            let dict = inverted.terms();
            match sidecars.filter(|_| !fragment.start) {
                Some(fms) => {
                    let core = crate::index::fm_index::file::text_form(&fragment.text);
                    let mut buf = Vec::new();
                    for rowid in fms[i].find_row_ids(&core, fragment.end) {
                        buf.clear();
                        if !dict.ord_to_term(u64::from(rowid) - 1, &mut buf)? || !accepts(&buf) {
                            continue;
                        }
                        let doc_freq = dict.get(&buf)?.map_or(0, |i| i.doc_freq);
                        if !keep(&buf, doc_freq, &mut found)? {
                            return Ok(None);
                        }
                    }
                }
                None => {
                    macro_rules! walk {
                        ($a:expr) => {{
                            let mut stream = dict.search($a).into_stream()?;
                            while stream.advance() {
                                if !keep(stream.key(), stream.value().doc_freq, &mut found)? {
                                    return Ok(None);
                                }
                            }
                        }};
                    }
                    if self.options.keep_marks {
                        walk!(crate::MarkFree::new(&automaton));
                    } else {
                        walk!(&automaton);
                    }
                }
            }
        }
        Ok(Some((found, postings)))
    }
}

/// Every searched segment's FM sidecar, aligned with the searcher's
/// segments (each part's from that part's own snapshot, its segment the
/// searcher's segment of the same id); None when a part has more than one
/// segment or no sidecar (the fragments then walk).
fn line_sidecars(searcher: &Searcher, parts: &[(&LineIndex, Searcher)], cancel: Option<&CancelToken>) -> Result<Option<Vec<Arc<FmIndex>>>> {
    let segments = searcher.segment_readers();
    if segments.len() != parts.len() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(parts.len());
    for ((index, own), segment) in parts.iter().zip(segments) {
        let [mine] = own.segment_readers() else { return Ok(None) };
        if mine.segment_id() != segment.segment_id() {
            return Ok(None);
        }
        let (Some(fm), _) = index.fm_sidecar_for(own, cancel) else { return Ok(None) };
        CancelToken::check(cancel)?;
        out.push(fm);
    }
    Ok(Some(out))
}

/// Notice: a line regex is in catalog order (relevance asked).
pub const NOTICE_LINE_REGEX_CATALOG: &str = "line_regex_catalog_order";

/// The terms (and summed doc counts) of the fragments walked in one
/// `line_candidates` call, by (text, start, end); None: too many.
/// A fragment's terms (shared: a clause, an atom and a chain read one set,
/// never a copy of it, issue #55 item 64) and their summed doc counts.
type TermSet = Arc<BTreeSet<Vec<u8>>>;
type Walked = std::collections::HashMap<(String, bool, bool), Option<(TermSet, u64)>>;

/// The lines with a word too long to be a term ([`long_word_lines`]).
enum LongWords {
    /// None in any segment.
    NoLine,
    /// These, live, per segment.
    Lines(DocSetQuery),
    /// A segment has no flags column: which lines hold one is unknown.
    Unknown,
}

/// A segment's lines flagged as holding a word too long to be a term, by
/// segment: kept on the index that searched them (`LineIndex::long_word_docs`).
pub(crate) type LongWordDocs = std::collections::HashMap<tantivy::index::SegmentId, Arc<Vec<DocId>>>;

/// The docs below `max_doc` whose flags hold the bit `flag`, ascending. Read in blocks: a
/// value with the bit is at least `flag`, so the column names the few docs from there up,
/// whatever higher bits exist, and only their bit is checked one by one. (Public for the tests.)
#[doc(hidden)]
pub fn docs_with_flag(column: &tantivy::columnar::Column<u64>, max_doc: DocId, flag: u64) -> Vec<DocId> {
    const BLOCK: DocId = 16 * 1024;
    let mut found = Vec::new();
    if column.max_value() < flag {
        return found;
    }
    let mut block = Vec::new();
    for start in (0..max_doc).step_by(BLOCK as usize) {
        block.clear();
        column.get_docids_for_value_range(flag..=u64::MAX, start..max_doc.min(start + BLOCK), &mut block);
        found.extend(block.iter().copied().filter(|&doc| column.first(doc).is_some_and(|f| f & flag != 0)));
    }
    found
}

/// The lines with a word too long to be a term (`LINE_FLAG_LONG_WORD`),
/// live, per segment. A segment's flags never change: its flagged docs
/// are read once and kept in `cache` (a few docs per segment; the leading
/// index's, so they go with it); deletes are applied per search.
fn long_word_lines(
    searcher: &Searcher,
    flags: Option<tantivy::schema::Field>,
    cache: &std::sync::Mutex<LongWordDocs>,
) -> Result<LongWords> {
    let mut docs: Vec<Vec<DocId>> = Vec::with_capacity(searcher.segment_readers().len());
    let mut any = false;
    for segment in searcher.segment_readers() {
        let known = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&segment.segment_id()).cloned();
        let flagged = match known {
            Some(flagged) => flagged,
            None => {
                let Ok(column) = crate::index::lines::fast_u64_opt(segment, flags) else {
                    return Ok(LongWords::Unknown);
                };
                let flagged = Arc::new(docs_with_flag(&column, segment.max_doc(), LINE_FLAG_LONG_WORD));
                let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
                if map.len() >= 64 {
                    map.clear(); // segments come and go: keep the map small
                }
                map.insert(segment.segment_id(), flagged.clone());
                flagged
            }
        };
        let alive = segment.alive_bitset();
        let found: Vec<DocId> = flagged.iter().copied().filter(|&doc| alive.is_none_or(|a| a.is_alive(doc))).collect();
        any |= !found.is_empty();
        docs.push(found);
    }
    Ok(if any { LongWords::Lines(DocSetQuery::new(searcher, docs)) } else { LongWords::NoLine })
}
}
}

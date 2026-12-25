//! A search's matcher saved as bytes, and opened again with no index
//! ([`SnippetSession::save_matcher`], [`Highlighter`]): a host that keeps a
//! finished search's hits locates and marks the texts of the rows it shows
//! without searching again, after the index was updated, closed or deleted.
//!
//! The bytes hold what the text path of the locate calls reads, no more: the
//! ways of matching with their matched terms, the text-level negatives, the
//! line pattern, and how lines are read (marks kept, parts, spans in words).
//! The locator is the session's own ([`SnippetSession::try_locate_pairs`]).

use serde::{Deserialize, Serialize};

use crate::search::snippets::query_groups::PreparedTermParts;
use crate::search::snippets::session::{
    LineSearch, Matcher, NegativeFilter, Snippet, SnippetSession, TermTable,
};
use crate::{
    Error, MatchMode, MatchedTerm, PreparedQueryGroups, Proximity, Result, SnippetWindowLocator,
};

/// The format's version. Bump it on any change to the bytes or to what they
/// mean (the locator's rules, how the tokenizer writes a term).
const VERSION: u32 = 1;
const MAGIC: [u8; 4] = *b"SESM";
/// Magic, version, checksum of the rest.
const HEADER: usize = 16;

#[derive(Serialize, Deserialize)]
struct Saved {
    matchers: Vec<SavedMatcher>,
    negatives: Vec<SavedNegative>,
    /// `SnippetSession::unmarked`, sorted.
    unmarked: Vec<MatchedTerm>,
    cross_line: bool,
    keep_marks: bool,
    text_parts: bool,
    word_span: bool,
    /// A line regex: the pattern as typed and `LineSearch::parts`.
    line: Option<(MatchedTerm, bool)>,
}

#[derive(Serialize, Deserialize)]
struct SavedMatcher {
    terms: Vec<PreparedTermParts>,
    group_count: usize,
    original_group_count: usize,
    require_ordered: bool,
    /// None: no limit.
    max_word_distance: Option<usize>,
    min_groups: usize,
    proximity: Option<Proximity>,
    cross_proximity: Option<Proximity>,
}

#[derive(Serialize, Deserialize)]
struct SavedNegative {
    terms: Vec<PreparedTermParts>,
    group_count: usize,
    max_word_distance: Option<usize>,
    require_ordered: bool,
    proximity: Option<Proximity>,
    vocalized: bool,
    required: bool,
}

/// FNV-1a: a changed byte is noticed (not a guard against a forged file).
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn unreadable(what: impl std::fmt::Display) -> Error {
    Error::SavedMatcher(format!("saved matcher: {what}"))
}

fn limit(max: usize) -> Option<usize> {
    (max != usize::MAX).then_some(max)
}

impl SnippetSession {
    /// Everything the locate calls need to read a text, as bytes with a
    /// version of their own ([`Highlighter::open`] reads them back): the
    /// matched terms are the search's, so the answer stays this search's
    /// whatever happens to the index. The matcher is whole as soon as the
    /// search call returned (a streamed search too); the context words and the
    /// match mode are not in it, nor are ids of the term table.
    pub fn save_matcher(&self) -> Result<Vec<u8>> {
        let mut unmarked: Vec<MatchedTerm> = self.unmarked.iter().cloned().collect();
        unmarked.sort_unstable();
        let saved = Saved {
            matchers: self
                .matchers
                .iter()
                .map(|m| {
                    let (terms, group_count) = m.prepared.parts();
                    SavedMatcher {
                        terms,
                        group_count,
                        original_group_count: m.original_group_count,
                        require_ordered: m.require_ordered,
                        max_word_distance: limit(m.max_word_distance),
                        min_groups: m.min_groups,
                        proximity: m.proximity.clone(),
                        cross_proximity: m.cross_proximity.clone(),
                    }
                })
                .collect(),
            negatives: self
                .negative
                .iter()
                .map(|n| {
                    let (terms, group_count) = n.prepared.parts();
                    SavedNegative {
                        terms,
                        group_count,
                        max_word_distance: limit(n.max_word_distance),
                        require_ordered: n.require_ordered,
                        proximity: n.proximity.clone(),
                        vocalized: n.vocalized,
                        required: n.required,
                    }
                })
                .collect(),
            unmarked,
            cross_line: self.cross_line,
            keep_marks: self.keep_marks,
            text_parts: self.locator.reads_parts(),
            word_span: self.word_span,
            line: self.line.as_ref().map(|l| (l.term.clone(), l.parts)),
        };
        let mut out = vec![0u8; HEADER];
        rmp_serde::encode::write(&mut out, &saved)
            .map_err(|e| Error::Io(std::io::Error::other(e)))?;
        let sum = checksum(&out[HEADER..]);
        out[..4].copy_from_slice(&MAGIC);
        out[4..8].copy_from_slice(&VERSION.to_le_bytes());
        out[8..HEADER].copy_from_slice(&sum.to_le_bytes());
        Ok(out)
    }
}

/// The locate calls of a finished search opened from its saved matcher
/// ([`SnippetSession::save_matcher`]), with no index: the texts of the rows
/// to show in, each row's snippet out. Holds the matched terms and its term
/// table; no position of a hit and no text. One per thread.
pub struct Highlighter {
    session: SnippetSession,
}

impl Highlighter {
    /// Opens saved bytes: `context_words` a side, `mode` as
    /// [`SnippetSession::set_match_mode`]. [`Error::SavedMatcher`] for bytes
    /// that are damaged, cut short or of another version; what is allocated
    /// follows the length of `bytes`.
    pub fn open(bytes: &[u8], context_words: usize, mode: MatchMode) -> Result<Highlighter> {
        if bytes.len() < HEADER || bytes[..4] != MAGIC {
            return Err(unreadable("not a saved matcher"));
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != VERSION {
            return Err(unreadable(format!(
                "format {version}, this engine reads {VERSION}"
            )));
        }
        if checksum(&bytes[HEADER..]) != u64::from_le_bytes(bytes[8..HEADER].try_into().unwrap()) {
            return Err(unreadable("damaged (checksum)"));
        }
        let saved: Saved = rmp_serde::from_slice(&bytes[HEADER..])
            .map_err(|e| unreadable(format!("damaged ({e})")))?;
        let prepared = |terms, group_count| {
            PreparedQueryGroups::from_parts(terms, group_count)
                .map(std::sync::Arc::new)
                .ok_or_else(|| unreadable("damaged (terms)"))
        };
        let matchers = saved
            .matchers
            .into_iter()
            .map(|m| {
                Ok(Matcher {
                    prepared: prepared(m.terms, m.group_count)?,
                    original_group_count: m.original_group_count,
                    require_ordered: m.require_ordered,
                    max_word_distance: m.max_word_distance.unwrap_or(usize::MAX),
                    min_groups: m.min_groups,
                    proximity: m.proximity,
                    cross_proximity: m.cross_proximity,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let negative = saved
            .negatives
            .into_iter()
            .map(|n| {
                Ok(NegativeFilter {
                    prepared: prepared(n.terms, n.group_count)?,
                    max_word_distance: n.max_word_distance.unwrap_or(usize::MAX),
                    require_ordered: n.require_ordered,
                    proximity: n.proximity,
                    vocalized: n.vocalized,
                    required: n.required,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let line = match saved.line {
            Some((term, parts)) => {
                let plan = crate::search::_regex::parse_line(&term)
                    .map_err(|e| unreadable(format!("line pattern: {e}")))?;
                Some(LineSearch {
                    plan: std::sync::Arc::new(plan),
                    term,
                    parts,
                })
            }
            None => None,
        };
        let mut locator = if saved.keep_marks {
            SnippetWindowLocator::keeping_marks(context_words)
        } else {
            SnippetWindowLocator::new(context_words)
        }
        .reading_parts(saved.text_parts);
        locator.set_word_span(saved.word_span);
        let mut session = SnippetSession {
            matchers,
            original_group_count: 0,
            require_ordered: false,
            max_word_distance: usize::MAX,
            min_groups: 0,
            context_words,
            keep_marks: saved.keep_marks,
            negative,
            terms: TermTable::default(),
            locator,
            pool: Vec::new(),
            count_needs_text: false,
            cancel: None,
            cross_line: saved.cross_line,
            positions: None,
            force_positions: false,
            unmarked: saved.unmarked.into_iter().collect(),
            group_terms: Vec::new(),
            match_mode: MatchMode::BestWindow,
            word_span: saved.word_span,
            word_windows: false,
            line,
        };
        session.set_match_mode(mode);
        Ok(Highlighter { session })
    }

    /// Each row's snippet, as [`SnippetSession::try_locate_pairs`] gives it
    /// (the same call): a row is a hit's line and, for a hit with
    /// `next_line_id`, its next line's text. None: the text does not match.
    /// Term ids are this highlighter's own, from 0 in the order it first
    /// meets them ([`take_new_terms`](Self::take_new_terms)).
    pub fn highlight(&mut self, rows: &[(&str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        self.session.try_locate_pairs(rows)
    }

    /// Terms added to the term table since the previous call, in id order.
    pub fn take_new_terms(&mut self) -> Vec<MatchedTerm> {
        self.session.take_new_terms()
    }
}

//! The public face of the Otzaria helpers: what otzaria_search_engine 7.2.0's
//! `api::search_engine` exposes for them (`sanitize_query`, `parse_user_regex`,
//! `prepare_user_regex_matcher`), step for step. The user regex reuses this crate's own
//! port of Otzaria's parser ([`hebrew_fts::user_regex`], [`hebrew_fts::line_regex`]).
//! Otzaria's display highlight patterns (`generate_*highlight_pattern`) are not here:
//! hosts highlight from the engine's own marks (snippet / locate offsets), as
//! KitveiHakodesh does (user, 2026-12-20).

use super::gap_phrase::Proximity;
use super::hebrew_query;
use super::highlight_matcher::{Match, PreparedHighlightMatcher};

/// Otzaria's `sanitize_query`.
pub fn sanitize_query(query: &str) -> String {
    hebrew_query::sanitize_query(query)
}

// Splitting a typed query into words is frontend syntax (user, 2026-12-20): no
// `split_query_words` / `query_word_spans` here; the app splits its own query.

/// A UTF-16 range (Otzaria's `HighlightRange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightRange {
    pub start: u32,
    pub end: u32,
}

/// One match (Otzaria's `HighlightMatch`): word ranges relative to `start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightMatch {
    pub start: u32,
    pub end: u32,
    pub word_ranges: Vec<HighlightRange>,
}

/// Otzaria's `convert_highlight_matches`: a match whose offsets do not fit u32 is dropped.
fn convert(matches: Vec<Match>) -> Vec<HighlightMatch> {
    matches
        .into_iter()
        .filter_map(|m| {
            Some(HighlightMatch {
                start: m.start.try_into().ok()?,
                end: m.end.try_into().ok()?,
                word_ranges: m
                    .word_ranges
                    .into_iter()
                    .map(|r| {
                        Some(HighlightRange {
                            start: r.start.try_into().ok()?,
                            end: r.end.try_into().ok()?,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            })
        })
        .collect()
}

/// The book-view matcher of a user regex (the bare pattern, no slashes) (Otzaria's `user_regex::DisplayMatcher`):
/// matches in displayed text (markup included), in UTF-16 units.
pub struct UserRegexMatcher(DisplayMatcher);

enum DisplayMatcher {
    Terms(PreparedHighlightMatcher),
    Line(hebrew_fts::line_regex::LinePlan),
}

impl UserRegexMatcher {
    /// Otzaria's `prepare_user_regex_matcher` on the bare pattern (the app
    /// strips its `/.../`): `None` when the pattern is not valid.
    pub fn prepare(pattern: &str) -> Option<Self> {
        match hebrew_fts::user_regex::parse(pattern) {
            Ok(regex) => {
                let branches = regex
                    .words
                    .iter()
                    .map(|p| vec![(String::new(), p.clone(), String::new())])
                    .collect();
                let n = regex.words.len();
                PreparedHighlightMatcher::new(branches, Proximity::adjacent(n), vec![true; n])
                    .ok()
                    .map(|m| UserRegexMatcher(DisplayMatcher::Terms(m)))
            }
            Err(hebrew_fts::user_regex::UserRegexError::LineKind) => {
                hebrew_fts::user_regex::parse_line(pattern)
                    .ok()
                    .map(|p| UserRegexMatcher(DisplayMatcher::Line(p)))
            }
            Err(_) => None,
        }
    }

    /// Otzaria's `UserRegexMatcher::find_matches`.
    pub fn find_matches(&self, data: &str) -> Vec<HighlightMatch> {
        convert(match &self.0 {
            DisplayMatcher::Terms(matcher) => matcher.find_matches(data, &[]),
            DisplayMatcher::Line(plan) => {
                let view = hebrew_fts::line_regex::LineView::of(data, true);
                plan.find(&view.text)
                    .iter()
                    .map(|range| {
                        let (start, end) = view.source_range(range);
                        let (start, end) = (start as usize, end as usize);
                        Match {
                            start,
                            end,
                            word_ranges: vec![super::highlight_matcher::Range {
                                start: 0,
                                end: end - start,
                            }],
                        }
                    })
                    .collect()
            }
        })
    }
}

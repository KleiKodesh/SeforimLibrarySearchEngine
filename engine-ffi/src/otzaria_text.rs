//! C ABI of Otzaria's text and query helpers (`otzaria_compat::text`, ported from
//! otzaria_search_engine 7.2.0): the pure text calls, the user-regex display matcher and
//! the library book `textHash`. Otzaria's display highlight patterns are not exposed:
//! hosts highlight from the engine's own marks (snippet / locate offsets).

use std::ffi::c_char;
use std::ptr;

use otzaria_compat::text::{self as otzaria, BookNoteRow, HighlightMatch, UserRegexMatcher};
use hebrew_fts::user_regex::{self, UserRegexKind};

use crate::{guard, in_value, in_value_or_default, out_value, str_arg};

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum TextRequest {
    SanitizeQuery { query: String },
    UserRegexPlan { pattern: String },
}

/// Otzaria's pure text helpers. `request` is JSON `{"op": ..., ...}`:
/// - `sanitize_query` `{query}` -> string (`sanitizeQuery`)
/// - `user_regex_plan` `{pattern}` (bare, no slashes) -> {kind: invalid|single_word|word_sequence|cross_space,
///   pattern, words, reason} (`parseUserRegex`)
///
/// Returns a JSON string (free with `se_string_free`), null on error.
///
/// # Safety
/// `request` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_text_helper(request: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let request: TextRequest = in_value(request, len)?;
        out_value(&text_helper(request))
    })
}

/// `se_text_helper`'s reply (shared with the simple ABI).
#[derive(serde::Serialize)]
#[serde(untagged)]
pub(crate) enum TextReply {
    Text(String),
    Plan { kind: &'static str, pattern: String, words: Vec<String>, reason: Option<String> },
}

pub(crate) fn text_helper(request: TextRequest) -> TextReply {
    match request {
        TextRequest::SanitizeQuery { query } => TextReply::Text(otzaria::sanitize_query(&query).into()),
        TextRequest::UserRegexPlan { pattern } => {
            let plan = user_regex::plan(&pattern);
            let kind = match plan.kind {
                UserRegexKind::Invalid => "invalid",
                UserRegexKind::SingleWord => "single_word",
                UserRegexKind::WordSequence => "word_sequence",
                UserRegexKind::CrossSpace => "cross_space",
            };
            TextReply::Plan { kind, pattern: plan.pattern, words: plan.words, reason: plan.reason }
        }
    }
}

/// A matcher from its request (None = nothing to match).
pub(crate) fn open_matcher(request: MatcherRequest) -> Option<DisplayMatcher> {
    match request {
        MatcherRequest::UserRegex { pattern } => UserRegexMatcher::prepare(&pattern).map(DisplayMatcher::UserRegex),
    }
}

/// Otzaria's book content fingerprint over row slices and note rows.
pub(crate) fn book_fingerprint<'a>(rows: impl Iterator<Item = &'a [u8]>, notes: Vec<NoteArg>) -> Option<u64> {
    let notes: Vec<BookNoteRow> = notes
        .into_iter()
        .map(|NoteArg(line_index, char_pos, has_marker, body)| BookNoteRow { line_index, char_pos, has_marker, body })
        .collect();
    otzaria::book_content_fingerprint(rows, &notes)
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum MatcherRequest {
    /// `prepareUserRegexMatcher` on the bare pattern (no slashes).
    UserRegex { pattern: String },
}

/// A prepared display matcher (`se_matcher_open`).
pub enum DisplayMatcher {
    UserRegex(UserRegexMatcher),
}

/// `[[start, end, [[word_start, word_end], ...]], ...]`.
pub(crate) fn matches_out(ms: Vec<HighlightMatch>) -> impl serde::Serialize {
    ms.into_iter().map(|m| (m.start, m.end, m.word_ranges.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>())).collect::<Vec<_>>()
}

/// Prepares a display matcher. `request` is JSON with `kind`:
/// - `user_regex` `{pattern}` (bare, no slashes)
///
/// `*out_info` gets a JSON string (free with `se_string_free`): `{}`, and `null` when
/// there is nothing to match (Otzaria's `None`; the handle is then null too). On error:
/// null handle, `*out_info` untouched, `se_last_error`. Free the handle with
/// `se_matcher_free`.
///
/// # Safety
/// `request` must be valid for `len` bytes; `out_info` a valid pointer.
#[no_mangle]
pub unsafe extern "C" fn se_matcher_open(request: *const u8, len: usize, out_info: *mut *mut c_char) -> *mut DisplayMatcher {
    guard(ptr::null_mut(), || {
        if out_info.is_null() {
            return Err("null out_info".into());
        }
        let request: MatcherRequest = in_value(request, len)?;
        let matcher = match request {
            MatcherRequest::UserRegex { pattern } => UserRegexMatcher::prepare(&pattern).map(DisplayMatcher::UserRegex),
        };
        #[derive(serde::Serialize)]
        struct NoInfo {}
        *out_info = match &matcher {
            None => out_value(&())?,
            Some(DisplayMatcher::UserRegex(_)) => out_value(&NoInfo {})?,
        };
        Ok(matcher.map_or(ptr::null_mut(), |m| Box::into_raw(Box::new(m))))
    })
}

/// The matches of `data` (displayed text, markup included): JSON
/// `[[start, end, [[word_start, word_end], ...]], ...]` in UTF-16 units, word ranges
/// relative to `start`. `word_matches`, `bounds` and `n_bounds` are unused (kept for the
/// signature). Free with `se_string_free`; null on error.
///
/// # Safety
/// `matcher` from `se_matcher_open`; `data` valid for `len` bytes, `bounds` for `n_bounds`.
#[no_mangle]
pub unsafe extern "C" fn se_matcher_find(
    matcher: *const DisplayMatcher,
    data: *const u8,
    len: usize,
    word_matches: i32,
    bounds: *const u8,
    n_bounds: usize,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let matcher = matcher.as_ref().ok_or("null matcher")?;
        let data = str_arg(data, len)?;
        let _ = (word_matches, bounds, n_bounds);
        let found = match matcher {
            DisplayMatcher::UserRegex(m) => m.find_matches(data),
        };
        out_value(&matches_out(found))
    })
}

/// Frees a matcher from `se_matcher_open`.
///
/// # Safety
/// `matcher` from `se_matcher_open`, freed once.
#[no_mangle]
pub unsafe extern "C" fn se_matcher_free(matcher: *mut DisplayMatcher) {
    if !matcher.is_null() {
        drop(Box::from_raw(matcher));
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct NoteArg(i64, i64, bool, String);

/// Otzaria's `libraryBookContentFingerprint` after the read (`textHash`, byte-identical to
/// otzaria_search_engine 7.2.0): `rows` is the book's stored rows in `lineIndex, id` order
/// concatenated (`row_lens[i]` bytes each; zstd frames decoded, a TEXT value's own bytes,
/// NULL empty), `notes` JSON `[[lineIndex, charPos (-1 none), hasMarker, body], ...]` in
/// `lineIndex, noteIndex` order (library DB with `line_note` only; NULL bodies left out).
/// Returns 1 with `*out` set, 0 when the book has no text (no rows or empty: Otzaria's
/// `None`), -1 on error.
///
/// # Safety
/// `rows` valid for the sum of `row_lens` (`n_rows` entries), `notes` for `notes_len`.
#[no_mangle]
pub unsafe extern "C" fn se_book_content_fingerprint(
    rows: *const u8,
    row_lens: *const u64,
    n_rows: usize,
    notes: *const u8,
    notes_len: usize,
    out: *mut u64,
) -> i32 {
    guard(-1, || {
        if out.is_null() {
            return Err("null out".into());
        }
        let lens: &[u64] = if n_rows == 0 { &[] } else { std::slice::from_raw_parts(row_lens, n_rows) };
        let total: u64 = lens.iter().sum();
        let data: &[u8] = if total == 0 { &[] } else { std::slice::from_raw_parts(rows, total as usize) };
        let notes: Vec<NoteArg> = in_value_or_default(notes, notes_len)?;
        let notes: Vec<BookNoteRow> = notes
            .into_iter()
            .map(|NoteArg(line_index, char_pos, has_marker, body)| BookNoteRow { line_index, char_pos, has_marker, body })
            .collect();
        let mut at = 0usize;
        let slices = lens.iter().map(|&n| {
            let s = &data[at..at + n as usize];
            at += n as usize;
            s
        });
        Ok(match otzaria::book_content_fingerprint(slices, &notes) {
            Some(hash) => {
                *out = hash;
                1
            }
            None => 0,
        })
    })
}

//! C ABI of the engine's user-regex analysis and matchers, for a host that shows a
//! `/.../` query's matches in a line's text: the query's plan (its kind and folded
//! patterns, `seforim_engine::search_regex::plan`), a whole-term matcher of one word
//! pattern (`search_regex::WholeTermRegex`) and the line matcher of a pattern that spans
//! spaces (`search_regex::parse_line` + `search_regex_line::LineView`).

use std::ffi::c_char;
use std::ptr;

use seforim_engine::search_regex_line::{LinePlan, LineView};
use seforim_engine::search_regex::{self, UserRegexKind, WholeTermRegex};

use crate::{guard, out_value, str_arg};

/// The plan of a user regex query (`/.../`, as the engine reads it in search): JSON
/// `{kind, pattern, words, reason}`. `kind`: `invalid` (`reason` says why), `word` (one
/// word, `words` = its pattern), `words` (several words, each a word pattern) or `line`
/// (spans spaces: match it on a line's text with `se_line_regex_open`). `pattern` is
/// the whole folded pattern (Rust regex syntax; an edge `^` / `$` printed `\A` / `\z`).
/// Returns a JSON string (free with `se_string_free`), null on error.
///
/// # Safety
/// `query` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_regex_plan(query: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let plan = search_regex::plan(str_arg(query, len)?);
        let kind = match plan.kind {
            UserRegexKind::Invalid => "invalid",
            UserRegexKind::SingleWord => "word",
            UserRegexKind::WordSequence => "words",
            UserRegexKind::CrossSpace => "line",
        };
        #[derive(serde::Serialize)]
        struct Plan {
            kind: &'static str,
            pattern: String,
            words: Vec<String>,
            reason: Option<String>,
        }
        out_value(&Plan { kind, pattern: plan.pattern, words: plan.words, reason: plan.reason })
    })
}

/// The line matcher of a user regex query of kind `line` (see `se_regex_plan`). Null
/// (with `se_last_error`) for any other kind or a pattern that cannot compile. Free
/// with `se_line_regex_free`.
///
/// # Safety
/// `query` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_open(query: *const u8, len: usize) -> *mut LinePlan {
    guard(ptr::null_mut(), || {
        let plan = search_regex::parse_line(str_arg(query, len)?).map_err(|e| e.to_string())?;
        Ok(Box::into_raw(Box::new(plan)))
    })
}

/// The matches of a line matcher in `text` (a line's text, markup included): JSON
/// `[[start, end], ...]`, UTF-16 offsets into `text`. Returns a JSON string (free with
/// `se_string_free`), null on error.
///
/// # Safety
/// `matcher` must come from `se_line_regex_open`; `text` valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_find(matcher: *const LinePlan, text: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let plan = matcher.as_ref().ok_or("null matcher")?;
        let view = LineView::of(str_arg(text, len)?, true);
        let found: Vec<(u32, u32)> = plan.find(&view.text).iter().map(|r| view.source_range(r)).collect();
        out_value(&found)
    })
}

/// Frees a line matcher (null is ignored).
///
/// # Safety
/// `matcher` must come from `se_line_regex_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_free(matcher: *mut LinePlan) {
    if !matcher.is_null() {
        drop(Box::from_raw(matcher));
    }
}

/// A whole-term matcher of one word pattern of a plan (`se_regex_plan` `words`):
/// a term matches only as a whole, case-insensitively, in linear time. Null (with
/// `se_last_error`) when the pattern does not compile. Free with `se_term_regex_free`.
///
/// # Safety
/// `pattern` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_open(pattern: *const u8, len: usize) -> *mut WholeTermRegex {
    guard(ptr::null_mut(), || {
        let regex = WholeTermRegex::new(str_arg(pattern, len)?)?;
        Ok(Box::into_raw(Box::new(regex)))
    })
}

/// 1 when the whole `term` matches, 0 when not, -1 on error.
///
/// # Safety
/// `matcher` must come from `se_term_regex_open`; `term` valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_is_match(matcher: *const WholeTermRegex, term: *const u8, len: usize) -> i32 {
    guard(-1, || {
        let regex = matcher.as_ref().ok_or("null matcher")?;
        Ok(i32::from(regex.is_match(str_arg(term, len)?)))
    })
}

/// Frees a whole-term matcher (null is ignored).
///
/// # Safety
/// `matcher` must come from `se_term_regex_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_free(matcher: *mut WholeTermRegex) {
    if !matcher.is_null() {
        drop(Box::from_raw(matcher));
    }
}

//! Test support (appendix H): the unit tests write queries in FtsLib's
//! syntax and search on the words + flags the test-only crate
//! `ftslib-syntax` parses. That crate links its own copy of this crate, so
//! its words cross over as JSON.

use crate::{SearchOptions, WordOptions, WordSpec};

fn cross(t: &[ftslib_syntax::WordSpecOf]) -> Vec<WordSpec> {
    serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap()
}

/// A search on the words of `q` ([`ftslib_syntax::opts`]).
pub(crate) fn opts(q: &str) -> SearchOptions {
    let o = ftslib_syntax::opts(q);
    SearchOptions { terms: cross(&o.terms), line_regex: o.line_regex, ..Default::default() }
}

/// [`ftslib_syntax::opts_plain`]: a wrapped `/re/` as plain text.
pub(crate) fn opts_plain(q: &str) -> SearchOptions {
    SearchOptions { terms: cross(&ftslib_syntax::opts_plain(q).terms), ..Default::default() }
}

/// [`opts_plain`] on `q` plus the words of `neg` as negative words (the
/// flag form of `query: q` with `exclude.query: neg`).
pub(crate) fn opts_neg(q: &str, neg: &str) -> SearchOptions {
    let mut o = opts_plain(q);
    o.terms.extend(negative(neg));
    o
}

/// [`ftslib_syntax::negative`]: the words of `q` as negative words.
pub(crate) fn negative(q: &str) -> Vec<WordSpec> {
    cross(&ftslib_syntax::negative(q))
}

/// [`ftslib_syntax::set_word`]: sets on `word` the fields `over` sets.
pub(crate) fn set_word(word: &mut WordSpec, over: &WordOptions) {
    let mut base = serde_json::to_value(&word.options).unwrap();
    let serde_json::Value::Object(over) = serde_json::to_value(over).unwrap() else { unreachable!() };
    for (k, v) in over {
        if !(v.is_null() || v.as_array().is_some_and(|a| a.is_empty())) {
            base[k] = v;
        }
    }
    word.options = serde_json::from_value(base).unwrap();
}

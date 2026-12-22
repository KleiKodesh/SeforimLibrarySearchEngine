//! The tests of `seforim_engine::search::_regex`, over the public API.

mod library;
mod line_fuzz;
mod line;

use seforim_engine::search::_regex::*;
use seforim_engine::Automaton;

fn accepts(pattern: &str, term: &str) -> bool {
    let a = HebrewRegexQuery::new(tantivy::schema::Field::from_field_id(0), pattern).unwrap().automaton();
    let mut s = a.start();
    for &b in term.as_bytes() {
        s = a.accept(&s, b);
    }
    a.is_match(&s)
}

#[test]
fn detection() {
    assert!(is_wrapped("/ab+/"));
    assert!(is_wrapped("  /a b/ "));
    // only slashes INSIDE the outer pair count (Otzaria): edge spaces are fine
    assert!(is_wrapped("/ ab/"));
    assert!(is_wrapped("/ab /"));
    assert!(!is_wrapped("/a/ /b/"));
    assert!(!is_wrapped("//"));
    assert!(!is_wrapped("ab"));
}

#[test]
fn kinds() {
    assert_eq!(parse("/ab+c/").unwrap().words.len(), 1);
    assert_eq!(parse("/ab c/").unwrap().words.len(), 2);
    // an edge anchor makes a line pattern (Otzaria 7.0.0)
    assert_eq!(parse("/^ab c$/").unwrap_err(), UserRegexError::LineKind);
    assert_eq!(parse("/ab  +c/").unwrap().words.len(), 2);
    assert_eq!(parse("/a\\sb/").unwrap().words.len(), 2); // \s separates words (Otzaria)
    assert_eq!(parse("/a[ ,]b/").unwrap_err(), UserRegexError::LineKind);
    // a merged Hebrew literal with a space is split into two words
    assert_eq!(parse("/\u{05D0}\u{05D1} \u{05D2}\u{05D3}/").unwrap().words.len(), 2);
    assert_eq!(parse("/a\\bb/").unwrap_err(), UserRegexError::LineKind);
    assert_eq!(parse("/ab .* cd/").unwrap_err(), UserRegexError::LineKind);
    assert!(matches!(parse("/a(b/"), Err(UserRegexError::Invalid(_))));
    // a byte class is not a term regex (Otzaria's check_supported)
    assert!(matches!(parse("/(?-u:\\w)+/"), Err(UserRegexError::Invalid(_))));
    assert!(matches!(parse("/^ $/"), Err(UserRegexError::Invalid(_))));
}

#[test]
fn whole_term_case_folded_quote_transparent() {
    let w = &parse("/AB.D/").unwrap().words[0];
    assert!(accepts(w, "abxd"));
    assert!(!accepts(w, "abxdz"));
    // Hebrew: shin lamed vav? mem-sofit; marks in the pattern are dropped
    let w = &parse("/\u{05E9}\u{05B8}\u{05DC}\u{05D5}?\u{05DD}/").unwrap().words[0];
    assert!(accepts(w, "\u{05E9}\u{05DC}\u{05DD}"));
    assert!(accepts(w, "\u{05E9}\u{05DC}\u{05D5}\u{05DD}"));
    // a quote in the term is transparent
    let w = &parse("/\u{05E8}\u{05DE}\u{05D1}\u{05DD}/").unwrap().words[0];
    assert!(accepts(w, "\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}"));
    // lazy quantifiers are walked greedy (Otzaria's relax)
    let w = &parse("/ab+?c/").unwrap().words[0];
    assert!(accepts(w, "abbbc"));
    // Unicode classes are narrowed to the term alphabet; bounded repeats
    // above 7 are unbounded for the walk and the verifier keeps the bound
    let w = &parse("/\\w{2,5}/").unwrap().words[0];
    assert!(accepts(w, "ab"));
    assert!(accepts(w, "\u{05D0}\u{05D1}\u{05D2}"));
    assert!(!accepts(w, "abcdef"));
    let w = &parse("/\\w{1,30}\u{05D5}\u{05EA}/").unwrap().words[0];
    assert!(accepts(w, "\u{05D0}\u{05D5}\u{05EA}"));
    let long: String = std::iter::repeat('\u{05D0}').take(31).chain("\u{05D5}\u{05EA}".chars()).collect();
    assert!(!accepts(w, &long));
    // a quote in the term is transparent under the verifier too
    assert!(accepts(w, "\u{05D0}\"\u{05D5}\u{05EA}"));
    // gershayim in the pattern folds to the index quote
    assert_eq!(fold_pattern("\u{05D0}\u{05F4}\u{05D1}"), "\u{05D0}\"\u{05D1}");
}

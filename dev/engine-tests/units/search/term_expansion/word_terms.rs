//! The tests of `seforim_engine::search::term_expansion::word_terms`, over the public API.

use seforim_engine::search::term_expansion::word_terms::*;

const SHALOM: &str = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";

#[test]
fn kinds_and_sub_words() {
    let plain = word_terms(&format!("a5\u{05BE}{SHALOM}"), WordKind::Plain, false);
    assert_eq!(plain, vec![Some(QueryTerm::Word("a5".into())), Some(QueryTerm::Word(SHALOM.into()))]);
    let wild = word_terms("\u{05D0}.\u{05D1}* \u{05D2}", WordKind::Wildcard, false);
    assert_eq!(wild, vec![Some(QueryTerm::Wildcard("\u{05D0}\u{05D1}*".into())), Some(QueryTerm::Word("\u{05D2}".into()))]);
    let g = word_terms(SHALOM, WordKind::Grammar { prefixes: true, suffixes: false }, false);
    assert_eq!(g, vec![Some(QueryTerm::Grammar { word: SHALOM.into(), prefixes: true, suffixes: false })]);
    assert!(word_terms(",", WordKind::Plain, false).is_empty());
    let long = "\u{05D0}".repeat(64); // 128 bytes
    assert_eq!(word_terms(&long, WordKind::Plain, false), vec![Some(QueryTerm::Unindexed(long.clone()))]);
    // marks kept on an index that keeps them
    let marked = "\u{05EA}\u{05BC}\u{05D5}\u{05B9}\u{05E8}\u{05B8}\u{05D4}";
    assert_eq!(word_terms(marked, WordKind::Plain, true), vec![Some(QueryTerm::Word(marked.into()))]);
}

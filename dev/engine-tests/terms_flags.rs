//! Appendix H: the word flags' own semantics (gap_to_next, exclude, phrase
//! ids, regex per word, JSON shape); FtsLib-syntax words come from the
//! dev/ parser `ftslib_query_syntax::terms`.
//! Queries hold Hebrew: they are read from the parity files or written as
//! `\u` escapes, never printed.

use seforim_engine::search::options::{GroupSpec, ProximitySpec};
use seforim_engine::{SearchOptions, WordSpec};

const A: &str = "\u{05D0}\u{05D1}\u{05D2}";
const B: &str = "\u{05D3}\u{05D4}\u{05D5}";
const C: &str = "\u{05D6}\u{05D7}\u{05D8}";
const D: &str = "\u{05D9}\u{05DB}\u{05DC}";

/// `a >1 b`: in typed order with at most one word between; a pair without
/// `gap_to_next` has no limit (`NO_LIMIT`), still in order.
#[test]
fn gap_to_next_lowers_to_ordered_gaps() {
    let r = SearchOptions { terms: ftslib_query_syntax::terms(&format!("{A} >1 {B}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, Some(ProximitySpec::Ordered { gaps: vec![1] }));
    let r = SearchOptions { terms: ftslib_query_syntax::terms(&format!("{A} {B} >2 {C}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, Some(ProximitySpec::Ordered { gaps: vec![ProximitySpec::NO_LIMIT, 2] }));
    // no gap anywhere: no proximity (FtsLib's default)
    let r = SearchOptions { terms: ftslib_query_syntax::terms(&format!("{A} {B}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, None);
    // a gap on the last word, or with `proximity`: refused
    let mut last = ftslib_query_syntax::terms(&format!("{A} {B}"));
    last[1].options.gap_to_next = Some(1);
    assert!(SearchOptions { terms: last, ..Default::default() }.to_request(false).is_err());
    let both = SearchOptions {
        terms: ftslib_query_syntax::terms(&format!("{A} >1 {B}")),
        proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
        ..Default::default()
    };
    assert!(both.to_request(false).is_err());
}

/// A negative word keeps its own flags (here its wildcard).
#[test]
fn exclude_flag_keeps_its_own_wildcard() {
    let terms = ftslib_query_syntax::terms(&format!("{A} -{B}* {C}"));
    let r = SearchOptions { terms, ..Default::default() }.to_request(false).unwrap();
    assert_eq!(r.groups.len(), 2);
    let ex = r.exclude.expect("negative query");
    assert!(matches!(&ex.groups[..], [GroupSpec::Wildcard { pattern, .. }] if pattern == &format!("{B}*")));
    let r = SearchOptions {
        terms: ftslib_query_syntax::terms(&format!("{A} -{B}* {C}")),
        exclude: Some(seforim_engine::ExcludeOptions { same_section: true, ..Default::default() }),
        ..Default::default()
    }
    .to_request(false)
    .unwrap();
    assert!(r.exclude.unwrap().same_section);
}

/// Phrase ids: the words with one id are a quoted phrase (= `"..."`).
#[test]
fn phrase_ids_are_quoted_phrases() {
    let mut terms: Vec<WordSpec> = [A, B, C, D].iter().map(|w| WordSpec::new(*w)).collect();
    terms[0].options.phrase = Some(7);
    terms[1].options.phrase = Some(7);
    terms[2].options.phrase = Some(3);
    terms[3].options.phrase = Some(3);
    let by_terms = SearchOptions { terms, ..Default::default() };
    let by_syntax = SearchOptions { terms: ftslib_query_syntax::terms(&format!("\"{A} {B}\" \"{C} {D}\"")), ..Default::default() };
    assert_eq!(format!("{:?}", by_syntax.to_request(false).unwrap()), format!("{:?}", by_terms.to_request(false).unwrap()));
    let r = by_terms.to_request(false).unwrap();
    assert_eq!(r.required_phrases.len(), 2);
}

/// A word's regex: one regex walk per word.
#[test]
fn regex_per_word() {
    let by_terms = SearchOptions { terms: ftslib_query_syntax::terms("/ab.c d+/"), ..Default::default() };
    let t = by_terms.to_request(false).unwrap();
    assert!(t.groups.iter().all(|g| matches!(g, GroupSpec::Regex { .. })));
    assert_eq!(t.groups.len(), 2);
    // a regex word next to plain words, and an invalid / several-word regex refused
    let mut terms = vec![WordSpec::new(A), WordSpec::new("x")];
    terms[1].options.regex = Some("ab.c".into());
    let r = SearchOptions { terms, ..Default::default() }.to_request(false).unwrap();
    assert!(matches!(&r.groups[1], GroupSpec::Regex { .. }));
    for bad in ["a b", "(", "^ab"] {
        let mut w = WordSpec::new("x");
        w.options.regex = Some(bad.into());
        assert!(SearchOptions { terms: vec![w], ..Default::default() }.to_request(false).is_err(), "{bad}");
    }
}

/// JSON: `terms` with flags, alternatives as strings or words.
#[test]
fn terms_json() {
    let json = r#"{"terms":[{"text":"ab","wildcard":"ab*","gap_to_next":0},{"text":"cd","alternatives":["ef",{"text":"gh","fuzzy_distance":1}]},{"text":"x","exclude":true,"ftslib_grammar":{"prefixes":true}}]}"#;
    let o: SearchOptions = serde_json::from_str(json).unwrap();
    assert_eq!(o.terms.len(), 3);
    let r = o.to_request(false).unwrap();
    assert_eq!(r.proximity, Some(ProximitySpec::Ordered { gaps: vec![0] }));
    assert!(matches!(&r.exclude.unwrap().groups[0], GroupSpec::Grammar { prefixes: true, .. }));
    let GroupSpec::Any { alternatives } = &r.groups[1] else { panic!("{:?}", r.groups[1]) };
    assert!(matches!(&alternatives[2], GroupSpec::Fuzzy { distance: 1, .. }));
}

/// A word's fuzzy distance reaches its marked alternatives only, never the
/// unmarked ones.
#[test]
fn fuzzy_distance_skips_unmarked_alternatives() {
    fn unmarked_fuzzy(g: &GroupSpec, inside: bool) -> bool {
        match g {
            GroupSpec::Fuzzy { .. } => inside,
            GroupSpec::Any { alternatives } => alternatives.iter().any(|a| unmarked_fuzzy(a, inside)),
            GroupSpec::Unmarked { group } => unmarked_fuzzy(group, true),
            GroupSpec::Capped { group, .. } | GroupSpec::Lexical { group } => unmarked_fuzzy(group, inside),
            _ => false,
        }
    }
    let w = seforim_engine::WordOptions {
        fuzzy_distance: Some(1),
        alternatives: vec![B.into()],
        unmarked_alternatives: vec![C.into(), WordSpec::new(D).into()],
        ..Default::default()
    };
    let by_terms = SearchOptions { terms: vec![WordSpec { text: A.into(), options: w }], ..Default::default() };
    for o in [&by_terms] {
        let r = o.to_request(false).unwrap();
        assert!(!unmarked_fuzzy(&r.groups[0], false), "{:?}", r.groups[0]);
        let GroupSpec::Any { alternatives } = &r.groups[0] else { panic!() };
        assert!(matches!(&alternatives[1], GroupSpec::Fuzzy { .. }), "marked alternative stays fuzzy");
    }
}

/// A regex word cannot sit in a phrase.
#[test]
fn regex_in_phrase_is_refused() {
    let mut w = WordSpec::new("x");
    w.options.regex = Some("ab.c".into());
    w.options.phrase = Some(0);
    let mut v = WordSpec::new(A);
    v.options.phrase = Some(0);
    assert!(SearchOptions { terms: vec![w, v], ..Default::default() }.to_request(false).is_err());
}

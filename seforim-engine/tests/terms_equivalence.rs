//! Appendix H step 1: the `terms` path (words + flags) lowers to the SAME
//! request as the transitional `query` path for FtsLib-syntax queries (the
//! test-support parser `ftslib_syntax::terms` gives the words), plus the new
//! flags' own semantics (gap_to_next, exclude, phrase ids, regex per word).
//! Queries hold Hebrew: they are read from the parity files or written as
//! `\u` escapes, never printed.

use seforim_engine::search::{GroupSpec, ProximitySpec};
use seforim_engine::{SearchOptions, WordSpec};

const A: &str = "\u{05D0}\u{05D1}\u{05D2}";
const B: &str = "\u{05D3}\u{05D4}\u{05D5}";
const C: &str = "\u{05D6}\u{05D7}\u{05D8}";
const D: &str = "\u{05D9}\u{05DB}\u{05DC}";

fn lowered(o: &SearchOptions, keep_marks: bool) -> String {
    match o.to_request(keep_marks) {
        Ok(r) => format!("{r:?}"),
        Err(e) => format!("error: {e}"),
    }
}

/// The parity query files: one query per line, `#` comments, optional TAB
/// + max word distance.
fn parity_queries() -> Vec<(String, Option<usize>)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/parity");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !(name.starts_with("queries") && name.ends_with(".txt")) {
            continue;
        }
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let q = parts.next().unwrap().to_string();
            let d = parts.next().and_then(|d| d.trim().parse().ok());
            out.push((q, d));
        }
    }
    assert!(out.len() > 100, "parity queries found: {}", out.len());
    out
}

/// Extra syntax shapes: pipes, phrases, sub-words, operators, dropped words.
fn syntax_queries() -> Vec<String> {
    vec![
        format!("{A} | {B} {C}"),
        format!("{A} | , {B} {C}"),
        format!("\"{A} {B}\" {C}"),
        format!("\"{A} {B}\""),
        format!("{A}-{B}* {C}"),
        format!("{A}* ?{B} *{C}*"),
        format!("{A}~1 {B}~ {C}~2"),
        format!("%{A} {B}% %{C}%"),
        format!("{A} , {B}"),
        format!("{A}\u{05BE}{B} {C}"),
        format!("({A}) [{B}] {C}"),
        format!("{}", "\u{05D0}".repeat(80)),
        format!("{A} {} {B}", "\u{05D0}".repeat(80)),
    ]
}

#[test]
fn query_and_terms_lower_alike() {
    let mut checked = 0;
    let mut cases: Vec<(String, Option<usize>)> = parity_queries();
    cases.extend(syntax_queries().into_iter().map(|q| (q, None)));
    let mut failures = Vec::new();
    for (k, (q, distance)) in cases.iter().enumerate() {
        for keep_marks in [false, true] {
            for lexical_fuzzy in [false, true] {
                let base = SearchOptions { max_word_distance: *distance, lexical_fuzzy, ..Default::default() };
                let by_query = SearchOptions { query: q.clone(), ..base.clone() };
                let by_terms = SearchOptions { terms: ftslib_syntax::terms(q), ..base };
                assert!(by_query.to_request(keep_marks).is_ok(), "case {k} errors");
                if lowered(&by_query, keep_marks) != lowered(&by_terms, keep_marks) {
                    failures.push(format!("case {k} keep_marks={keep_marks} lexical_fuzzy={lexical_fuzzy}"));
                }
                checked += 1;
            }
        }
    }
    assert!(failures.is_empty(), "{} of {checked} differ: {failures:?}", failures.len());
}

/// Per-word options on the query path (`words`) = the same flags on the word.
#[test]
fn per_word_options_lower_alike() {
    let q = format!("{A} {B} {C}");
    let w = seforim_engine::WordOptions { advanced_suffixes: Some(true), max_expanded_terms: Some(7), ..Default::default() };
    let by_query = SearchOptions { query: q.clone(), words: [(1, w.clone())].into(), ..Default::default() };
    let mut terms = ftslib_syntax::terms(&q);
    terms[1].options = w;
    let by_terms = SearchOptions { terms, ..Default::default() };
    assert_eq!(lowered(&by_query, false), lowered(&by_terms, false));
}

/// `a >1 b`: in typed order with at most one word between; a pair without
/// `gap_to_next` has no limit (`NO_LIMIT`), still in order.
#[test]
fn gap_to_next_lowers_to_ordered_gaps() {
    let r = SearchOptions { terms: ftslib_syntax::terms(&format!("{A} >1 {B}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, Some(ProximitySpec::Ordered { gaps: vec![1] }));
    let r = SearchOptions { terms: ftslib_syntax::terms(&format!("{A} {B} >2 {C}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, Some(ProximitySpec::Ordered { gaps: vec![ProximitySpec::NO_LIMIT, 2] }));
    // = the query path with the same per-typed-word proximity
    let by_query = SearchOptions {
        query: format!("{A} {B}"),
        proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
        ..Default::default()
    };
    let by_terms = SearchOptions { terms: ftslib_syntax::terms(&format!("{A} >1 {B}")), ..Default::default() };
    assert_eq!(lowered(&by_query, false), lowered(&by_terms, false));
    // no gap anywhere: no proximity (FtsLib's default)
    let r = SearchOptions { terms: ftslib_syntax::terms(&format!("{A} {B}")), ..Default::default() }
        .to_request(false)
        .unwrap();
    assert_eq!(r.proximity, None);
    // a gap on the last word, or with `proximity`: refused
    let mut last = ftslib_syntax::terms(&format!("{A} {B}"));
    last[1].options.gap_to_next = Some(1);
    assert!(SearchOptions { terms: last, ..Default::default() }.to_request(false).is_err());
    let both = SearchOptions {
        terms: ftslib_syntax::terms(&format!("{A} >1 {B}")),
        proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
        ..Default::default()
    };
    assert!(both.to_request(false).is_err());
    // query and terms together: refused
    let both = SearchOptions { query: A.into(), terms: vec![WordSpec::new(B)], ..Default::default() };
    assert!(both.to_request(false).is_err());
}

/// A negative word keeps its own flags (here its wildcard) and = the query
/// path's `exclude.query` with the same word.
#[test]
fn exclude_flag_keeps_its_own_wildcard() {
    let terms = ftslib_syntax::terms(&format!("{A} -{B}* {C}"));
    let r = SearchOptions { terms, ..Default::default() }.to_request(false).unwrap();
    assert_eq!(r.groups.len(), 2);
    let ex = r.exclude.expect("negative query");
    assert!(matches!(&ex.groups[..], [GroupSpec::Wildcard { pattern, .. }] if pattern == &format!("{B}*")));
    let by_query = SearchOptions {
        query: format!("{A} {C}"),
        exclude: Some(seforim_engine::ExcludeOptions { query: format!("{B}*"), same_section: true, ..Default::default() }),
        ..Default::default()
    };
    let by_terms = SearchOptions {
        terms: ftslib_syntax::terms(&format!("{A} -{B}* {C}")),
        exclude: Some(seforim_engine::ExcludeOptions { same_section: true, ..Default::default() }),
        ..Default::default()
    };
    assert_eq!(lowered(&by_query, false), lowered(&by_terms, false));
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
    let by_query = SearchOptions { query: format!("\"{A} {B}\" \"{C} {D}\""), ..Default::default() };
    assert_eq!(lowered(&by_query, false), lowered(&by_terms, false));
    let r = by_terms.to_request(false).unwrap();
    assert_eq!(r.required_phrases.len(), 2);
}

/// A word's regex = the user regex word of the query path.
#[test]
fn regex_per_word() {
    let by_query = SearchOptions { query: "/ab.c d+/".into(), user_regex: true, ..Default::default() };
    let by_terms = SearchOptions { terms: ftslib_syntax::terms("/ab.c d+/"), ..Default::default() };
    let (q, t) = (by_query.to_request(false).unwrap(), by_terms.to_request(false).unwrap());
    assert_eq!(format!("{:?}", q.groups), format!("{:?}", t.groups));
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
/// unmarked ones (on both paths).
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
    let by_query = SearchOptions { query: A.into(), words: [(0, w.clone())].into(), ..Default::default() };
    let by_terms = SearchOptions { terms: vec![WordSpec { text: A.into(), options: w }], ..Default::default() };
    for o in [&by_query, &by_terms] {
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

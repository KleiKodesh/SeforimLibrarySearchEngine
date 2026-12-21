//! The tests of `seforim_engine::search::_regex::line`, over the public API.

use seforim_engine::search::_regex::line::*;
use seforim_engine::search::_regex::{classify, parse_line};

#[test]
fn plan_clauses_and_matching() {
    // Hebrew letters: Latin ones fold to [Aa] classes under the
    // case-insensitive parse (as in Otzaria), so they are no fragments.
    const AB: &str = "\u{05d0}\u{05d1}";
    const CD: &str = "\u{05d2}\u{05d3}";
    // "ab .* cd": two fixed words, each bounded by its space; the
    // pattern edges stay open (the line may glue `x.ab` into one term)
    let plan = parse_line(&format!("/{AB} .* {CD}/")).unwrap();
    assert_eq!(
        plan.clauses,
        vec![
            vec![Fragment { text: AB.into(), start: false, end: true }],
            vec![Fragment { text: CD.into(), start: true, end: false }]
        ]
    );
    let mut view = LineView::default();
    assert_eq!(plan.match_ranges(&format!("x {AB} y z {CD} w"), &mut view), vec![(2, 11)]);
    assert!(plan.match_ranges(&format!("x{AB} y {CD}"), &mut view).is_empty()); // implied word boundary
    // a fragment touching a wildcard is only contained in a term
    let plan = parse_line(&format!("/{AB}\\w+[ ,]{CD}/")).unwrap();
    assert_eq!(plan.clauses[0], vec![Fragment { text: AB.into(), start: false, end: false }]);
    // a quote inside a run is the scanner's: the term without its quotes;
    // `[ ,]ab"cd[ ,]` is bounded on both sides
    let plan = parse_line(&format!("/[ ,]{AB}\"{CD}[ ,]/")).unwrap();
    assert_eq!(plan.clauses, vec![vec![Fragment { text: format!("{AB}{CD}"), start: true, end: true }]]);
    // a transparent `.` continues the term (`ab.cd` is one term)
    let plan = parse_line(&format!("/[ ,]{AB}\\.{CD}[ ,]/")).unwrap();
    assert_eq!(plan.clauses, vec![vec![Fragment { text: format!("{AB}{CD}"), start: true, end: true }]]);
    assert_eq!(classify(&format!("/{AB} .* {CD}/")), "line");
}

#[test]
fn view_folds_markup_and_maps_utf16() {
    // a breaking tag is a space, an inline tag vanishes, marks are dropped
    let src = "A <b>b</b><br>c\u{05B8}d";
    let view = LineView::of(src, true);
    assert_eq!(view.text, "a b cd");
    let plan = parse_line("/b[ ,]cd/").unwrap();
    let mut v = LineView::default();
    let ranges = plan.match_ranges(src, &mut v);
    assert_eq!(ranges.len(), 1);
    let (s, e) = ranges[0];
    let units: Vec<u16> = src.encode_utf16().collect();
    assert_eq!(String::from_utf16(&units[s as usize..e as usize]).unwrap(), "b</b><br>c\u{05B8}d");
}

// Otzaria 7.0.0 line anchors (otzaria_search_engine 5babbce,
// `user_regex_tests.rs`: an_edge_line_anchor_makes_a_line_pattern,
// line_anchors_hold_at_the_line_edges_and_past_enumerators,
// a_bracket_enumerator_glued_to_the_word_is_part_of_it,
// an_end_anchor_preserves_an_independent_start_match,
// a_start_anchor_preserves_an_independent_end_match,
// a_consuming_alternative_keeps_the_other_anchored_match,
// anchored_fragments_keep_their_guaranteed_token_boundary,
// suppressing_an_anchor_keeps_an_independent_path_to_the_same_match),
// the same words as escapes.
const SEFER: &str = "\u{05e1}\u{05e4}\u{05e8}";
const SHEMA: &str = "\u{05e9}\u{05de}\u{05e2}";
const YISRAEL: &str = "\u{05d9}\u{05e9}\u{05e8}\u{05d0}\u{05dc}";
const VY: &str = "\u{05d5}\u{05d9}\u{05d0}\u{05de}\u{05e8}";
const EL: &str = "\u{05d0}\u{05dc}\u{05d4}\u{05d9}\u{05dd}";
const G: &str = "\u{05d2}";
const P: &str = "\u{05e4}";
const A: &str = "\u{05d0}";

fn matches(raw: &str, line: &str) -> Vec<String> {
    let units: Vec<u16> = line.encode_utf16().collect();
    parse_line(raw)
        .unwrap()
        .match_ranges(line, &mut LineView::default())
        .iter()
        .map(|&(s, e)| String::from_utf16(&units[s as usize..e as usize]).unwrap())
        .collect()
}

#[test]
fn an_edge_line_anchor_makes_a_line_pattern() {
    use seforim_engine::search::_regex::{parse, UserRegexError};
    for raw in [
        format!("/^{SEFER}/"),
        format!("/{SEFER}$/"),
        format!("/^{SEFER}$/"),
        format!("/^{SHEMA} {YISRAEL}/"),
        format!("/^{A}.*/"),
        format!(r"/^\b{SEFER}\b$/"),
        format!("/(?m)^{SEFER}/"),
        format!("/(?mR)^{SEFER}$/"),
    ] {
        assert_eq!(classify(&raw), "line", "{}", raw.escape_unicode());
    }
    // word boundaries and spaces at the edges are still dropped
    assert_eq!(classify(&format!(r"/\b{SEFER}\b/")), "word");
    assert_eq!(classify(&format!(r"/ \b{SHEMA} {YISRAEL}\b /")), "words");
    for raw in ["/^$/", "/^/", "/$/", "/^ $/", r"/^\b$/", "/(?m)^$/"] {
        assert_eq!(classify(raw), "invalid", "{raw}");
    }
    // an anchor that can never hold where it stands makes the pattern invalid
    for raw in [
        format!("/${A}/"),
        format!("/{A}^/"),
        format!("/^${A}/"),
        format!("/{A}^$/"),
        format!("/(?m)${A}/"),
        format!(r"/ \b${A}/"),
        format!(r"/{A}^\b /"),
    ] {
        assert_eq!(
            parse(&raw).err(),
            Some(UserRegexError::Invalid("anchor on the wrong edge".into())),
            "{}",
            raw.escape_unicode()
        );
    }
    // an anchor bounds the word next to it, which then narrows as a whole term
    let frag = |text: &str, start, end| vec![vec![Fragment { text: text.into(), start, end }]];
    assert_eq!(parse_line(&format!("/^{SHEMA} .*/")).unwrap().clauses, frag(SHEMA, true, true));
    assert_eq!(parse_line(&format!("/.* {YISRAEL}$/")).unwrap().clauses, frag(YISRAEL, true, true));
    assert_eq!(parse_line(&format!("/^{SEFER}$/")).unwrap().clauses, frag(SEFER, true, true));
    assert_eq!(parse_line(&format!("/^{SHEMA}.*/")).unwrap().clauses, frag(SHEMA, true, false));
    assert_eq!(parse_line(&format!("/{SEFER}$/")).unwrap().clauses, frag(SEFER, false, true));
    assert!(parse_line(&format!("/^{A}.*/")).unwrap().clauses.is_empty());
}

#[test]
fn line_anchors_hold_at_the_line_edges_and_past_enumerators() {
    let start = format!("/^{VY}/");
    let start = start.as_str();
    assert_eq!(matches(start, &format!("{VY} {EL}")), [VY]);
    assert_eq!(matches(start, &format!("({G}) {VY} {EL}")), [VY]);
    assert_eq!(matches(start, &format!("[\u{05d9}{A}] {VY} {EL}")), [VY]);
    assert_eq!(matches(start, &format!("{{{P}}} {VY}")), [VY]);
    let vocalized = "\u{05d5}\u{05b7}\u{05d9}\u{05b9}\u{05bc}\u{05d0}\u{05de}\u{05b6}\u{05e8}";
    assert_eq!(matches(start, &format!("<b>({G})</b> {vocalized} {EL}")), [vocalized]);
    assert!(matches(start, &format!("{A}\u{05d6} {VY} {EL}")).is_empty());
    assert!(matches(start, &format!("{VY}\u{05d5} {EL}")).is_empty());
    assert!(matches(start, &format!("(\u{05e9}\u{05dd} \u{05d4}{SEFER}) {VY}")).is_empty());
    assert_eq!(matches(&format!("/(?m)^{VY}/"), &format!("({G}) {VY}")), [VY]);
    assert_eq!(matches(&format!(r"/^\({G}\) {VY}/"), &format!("({G}) {VY} {EL}")), [format!("({G}) {VY}")]);
    // one match per anchor: past the enumerator when the pattern holds there
    assert_eq!(matches("/^.*/", &format!("({G}) {VY}")), [VY]);
    assert_eq!(matches(r"/^\S+/", &format!("({G}) {VY} {EL}")), [VY]);
    assert_eq!(matches(r"/\S+$/", &format!("{VY} {EL} {{{P}}}")), [EL]);
    assert_eq!(matches(r"/^\S+$/", &format!("({G}) {VY} {{{P}}}")), [VY]);
    // a match that needs no anchor is kept beside it
    let line = format!("({G}) {VY} {EL}");
    assert_eq!(matches(&format!(r"/^\({G}\)|{VY}/"), &line), [format!("({G})"), VY.into()]);
    assert_eq!(matches(&format!(r"/^\({G}\) {VY}|{VY}/"), &line), [format!("({G}) {VY}")]);
    assert_eq!(matches(&format!(r"/^{VY}|\({G}\)/"), &line), [format!("({G})"), VY.into()]);
    let line = format!("{VY} {EL} {{{P}}}");
    assert_eq!(matches(&format!(r"/{EL}$|\{{{P}\}}/"), &line), [EL.into(), format!("{{{P}}}")]);
    assert_eq!(matches(&format!("/^{VY} .*/"), &format!("({G}) {VY} {EL}")), [format!("{VY} {EL}")]);

    let end = format!("/{EL}$/");
    let end = end.as_str();
    assert_eq!(matches(end, &format!("{VY} {EL}")), [EL]);
    assert_eq!(matches(end, &format!("{VY} {EL} {{{P}}}")), [EL]);
    assert_eq!(matches(end, &format!("{VY} {EL} ({A}):")), [EL]);
    assert!(matches(end, &format!("{EL} {VY}")).is_empty());
    assert!(matches(end, &format!("{VY} {EL}:")).is_empty());
    let vayehi_ken = "\u{05d5}\u{05d9}\u{05d4}\u{05d9} \u{05db}\u{05df}";
    assert_eq!(matches(&format!("/^{vayehi_ken}$/"), &format!("(\u{05d6}) {vayehi_ken} {{{P}}}")), [vayehi_ken]);
    assert_eq!(matches(&format!("/^{SEFER}$/"), SEFER), [SEFER]);
    assert!(matches(&format!("/^{SEFER}$/"), &format!("{SEFER} \u{05ea}\u{05d5}\u{05e8}\u{05d4}")).is_empty());
    // a bracket enumerator glued to the word is part of it
    assert!(matches(start, &format!("[{A}]{VY} x")).is_empty());
    assert_eq!(matches(start, &format!("[{A}] {VY} x")), [VY]);
    assert!(matches(end, &format!("x {EL}[{A}]")).is_empty());
    assert_eq!(matches(end, &format!("x {EL} [{A}]")), [EL]);
}

#[test]
fn an_anchor_keeps_independent_matches() {
    // an end anchor preserves an independent start match, and the reverse
    assert_eq!(matches(&format!(r"/^\({G}\)|{EL}$/"), &format!("({G}) {EL}")), [format!("({G})"), EL.into()]);
    assert_eq!(matches(&format!(r"/^{VY}|\{{{P}\}}$/"), &format!("{VY} {{{P}}}")), [VY.into(), format!("{{{P}}}")]);
    // a consuming alternative keeps the other anchored match
    assert_eq!(
        matches(&format!(r"/\{{{P}\}}$|{EL}\W?/"), &format!("{VY} {EL} {{{P}}}")),
        [format!("{EL} "), format!("{{{P}}}")]
    );
    // suppressing an anchor keeps an independent path to the same match
    assert_eq!(
        matches(&format!(r"/^\({G}\)|\({G}\)|^{VY}/"), &format!("({G}) {VY}")),
        [format!("({G})"), VY.into()]
    );
    assert_eq!(
        matches(&format!(r"/{EL}$|\{{{P}\}}$|\{{{P}\}}/"), &format!("{VY} {EL} {{{P}}}")),
        [EL.into(), format!("{{{P}}}")]
    );
}

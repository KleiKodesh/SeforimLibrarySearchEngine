//! The tests of `seforim_engine::search::term_expansion::divine_name_placeholders`, over the public API.

use seforim_engine::search::term_expansion::divine_name_placeholders::*;

const FULL: &str = "\u{05D9}\u{05D4}\u{05D5}\u{05D4}";
const Q: &str = "\u{05D9}\u{05E7}\u{05D5}\u{05E7}";
const D: &str = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
const YY: &str = "\u{05D9}\u{05D9}";
const ELOHIM: &str = "\u{05D0}\u{05DC}\u{05D4}\u{05D9}\u{05DD}";
const ELOKIM: &str = "\u{05D0}\u{05DC}\u{05E7}\u{05D9}\u{05DD}";

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn tetragrammaton_spellings_give_the_others() {
    assert_eq!(divine_name_alternatives(Q), s(&[FULL, D, YY]));
    assert_eq!(divine_name_alternatives(D), s(&[FULL, Q, YY]));
    assert_eq!(divine_name_alternatives(FULL), s(&[Q, D, YY]));
    assert_eq!(divine_name_alternatives(YY), s(&[FULL, Q, D]));
}

/// Otzaria's smart_query cases: up to two prefixes, marks kept on their
/// letters, mixed letters and three prefixes are no name.
#[test]
fn prefixes_and_marks() {
    let v = '\u{05D5}';
    let l = '\u{05DC}';
    assert_eq!(divine_name_alternatives(&format!("{v}{Q}"))[0], format!("{v}{FULL}"));
    assert_eq!(divine_name_alternatives(&format!("{v}{l}{D}"))[0], format!("{v}{l}{FULL}"));
    assert!(divine_name_alternatives(&format!("{v}{v}{l}{Q}")).is_empty());
    let marked = format!("{l}\u{05B0}\u{05D9}\u{05E7}\u{05D5}\u{05E7}\u{05B8}");
    assert_eq!(divine_name_alternatives(&marked)[0], format!("{l}\u{05B0}\u{05D9}\u{05D4}\u{05D5}\u{05D4}\u{05B8}"));
    assert!(divine_name_alternatives("\u{05D9}\u{05E7}\u{05D5}\u{05D3}").is_empty());
    assert!(divine_name_alternatives("\u{05D9}\u{05DB}\u{05D5}\u{05DB}").is_empty());
    assert!(divine_name_alternatives(&format!("\u{05D0}{Q}")).is_empty());
    assert!(divine_name_alternatives("\u{05D9}\u{05E7}\u{05D5}").is_empty());
    assert!(divine_name_alternatives("\u{05D9}").is_empty());
}

/// Prefix + form pairs that are other words: excluded both ways.
#[test]
fn excluded_pairs() {
    let shin = '\u{05E9}';
    assert!(divine_name_alternatives(&format!("{shin}{D}")).is_empty());
    assert!(divine_name_alternatives(&format!("\u{05D5}{shin}{D}")).is_empty());
    assert_eq!(divine_name_alternatives(&format!("{shin}{FULL}")), s(&[&format!("{shin}{Q}"), &format!("{shin}{YY}")]));
    assert!(divine_name_alternatives(&format!("\u{05D4}{YY}")).is_empty());
    assert!(divine_name_alternatives(&format!("\u{05DB}{YY}")).is_empty());
    assert_eq!(divine_name_alternatives(&format!("\u{05D4}{Q}")).len(), 2);
    assert_eq!(divine_name_alternatives(&format!("\u{05DC}{YY}"))[0], format!("\u{05DC}{FULL}"));
}

#[test]
fn elohim_family() {
    assert_eq!(divine_name_alternatives(ELOHIM), s(&[ELOKIM]));
    assert_eq!(divine_name_alternatives(ELOKIM), s(&[ELOHIM]));
    // with vav, suffix nun-vav, prefix he
    assert_eq!(
        divine_name_alternatives("\u{05D4}\u{05D0}\u{05DC}\u{05D5}\u{05E7}\u{05D9}\u{05E0}\u{05D5}"),
        s(&["\u{05D4}\u{05D0}\u{05DC}\u{05D5}\u{05D4}\u{05D9}\u{05E0}\u{05D5}"])
    );
    // no suffix (construct form)
    assert_eq!(divine_name_alternatives("\u{05D0}\u{05DC}\u{05E7}\u{05D9}"), s(&["\u{05D0}\u{05DC}\u{05D4}\u{05D9}"]));
    // another suffix, another third letter, a missing yod: no name
    assert!(divine_name_alternatives("\u{05D0}\u{05DC}\u{05E7}\u{05D9}\u{05EA}").is_empty());
    assert!(divine_name_alternatives("\u{05D0}\u{05DC}\u{05D3}\u{05D9}\u{05DD}").is_empty());
    assert!(divine_name_alternatives("\u{05D0}\u{05DC}\u{05E7}\u{05DD}").is_empty());
    // marks stay on their letters
    assert_eq!(
        divine_name_alternatives("\u{05D0}\u{05B1}\u{05DC}\u{05D4}\u{05B4}\u{05D9}\u{05DD}"),
        s(&["\u{05D0}\u{05B1}\u{05DC}\u{05E7}\u{05B4}\u{05D9}\u{05DD}"])
    );
}

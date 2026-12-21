//! The tests of `seforim_engine::search::_wildcard`, over the public API.

use seforim_engine::Automaton;
use seforim_engine::search::_wildcard::*;

fn matches(pattern: &str, term: &str) -> bool {
    let a = WildcardAutomaton::new(WildcardPattern::parse(pattern).unwrap());
    let mut s = a.start();
    for &b in term.as_bytes() {
        if !a.can_match(&s) {
            return false;
        }
        s = a.accept(&s, b);
    }
    a.is_match(&s)
}

#[test]
fn stars_have_no_budget() {
    // appendix F: FtsLib's 3 / 4 / 7 limits are gone, the cap is the only limit
    assert!(matches("\u{05E9}\u{05DC}\u{05D5}*", "\u{05E9}\u{05DC}\u{05D5}"));
    assert!(matches("\u{05E9}\u{05DC}\u{05D5}*", "\u{05E9}\u{05DC}\u{05D5}\u{05DE}\u{05D9}\u{05D4}\u{05DD}\u{05D0}")); // +5
    assert!(matches("\u{05D0}\u{05D1}*", "\u{05D0}\u{05D1}\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D6}\u{05D7}\u{05D8}\u{05D9}")); // +8 trailing
    assert!(matches("*\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D6}\u{05D0}\u{05D1}")); // +5 leading
    assert!(matches("*\u{05D0}\u{05D1}*", "\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D0}\u{05D1}\u{05D6}\u{05D7}\u{05D8}\u{05D9}\u{05DB}")); // 4 + 5
    assert!(matches("\u{05D0}*\u{05D1}", "\u{05D0}\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D6}\u{05D1}")); // internal +5
    assert!(!matches("\u{05D0}*\u{05D1}", "\u{05D0}\u{05D2}\u{05D3}")); // the literal still counts
}

#[test]
fn one_letter_anchor_is_accepted() {
    assert!(matches("\u{05D0}*", "\u{05D0}"));
    assert!(matches("\u{05D0}*", "\u{05D0}\u{05D1}\u{05D2}\u{05D3}\u{05D4}\u{05D5}"));
    assert!(!matches("\u{05D0}*", "\u{05D1}\u{05D0}"));
    assert!(matches("*\u{05D0}", "\u{05D1}\u{05D2}\u{05D3}\u{05D4}\u{05D0}"));
    assert!(matches("*\u{05D0}*", "\u{05D1}\u{05D0}\u{05D2}"));
    assert!(!matches("*\u{05D0}*", "\u{05D1}\u{05D2}"));
    assert!(matches("\u{05D0}?\u{05D1}", "\u{05D1}")); // one required letter is enough
}
#[test]
fn literal_must_match() {
    assert!(!matches("שלו*", "של"));
    assert!(!matches("*לום", "שלוםם"));
    assert!(matches("*לום", "שלום"));
}

#[test]
fn optional_chars() {
    assert!(matches("שלו?ם", "שלום"));
    assert!(matches("שלו?ם", "שלם"));
    assert!(!matches("שלו?ם", "שלוום"));
    // a run of ?s is one toggle, not two
    assert!(!matches("אבגד??", "אב"));
    assert!(matches("אבגד??", "אבג"));
}

#[test]
fn rejections() {
    // only a pattern with no required letter is rejected
    for p in ["*", "?", "*?", "**", "\u{05D0}?*", "*\u{05D0}?"] {
        assert_eq!(WildcardPattern::parse(p).unwrap_err(), WildcardRejected::NoLetters, "{p}");
    }
    assert!(WildcardPattern::parse("*\u{05DC}").is_ok());
    assert!(WildcardPattern::parse("\u{05DE}*").is_ok());
    // any number of `?`s (FtsLib allowed 4)
    let many = "\u{05D0}?\u{05D1}?\u{05D2}?\u{05D3}?\u{05D4}?\u{05D5}?\u{05D6}";
    assert!(WildcardPattern::parse(many).is_ok());
    assert!(matches(many, "\u{05D6}"));
    assert!(matches(many, "\u{05D0}\u{05D2}\u{05D4}\u{05D6}"));
    assert!(matches(many, "\u{05D0}\u{05D1}\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D6}"));
    assert!(!matches(many, "\u{05D1}\u{05D0}\u{05D6}"));
    // ? at position 0 and after * are dropped (no-ops)
    assert!(WildcardPattern::parse("?\u{05E9}\u{05DC}\u{05D5}\u{05DD}").is_ok());
    assert!(WildcardPattern::parse("\u{05E9}\u{05DC}*?\u{05D5}\u{05DD}").is_ok());
    assert!(matches("\u{05E9}\u{05DC}*?\u{05D5}\u{05DD}", "\u{05E9}\u{05DC}\u{05D5}\u{05DD}"));
}

fn matches_ignoring_quotes(pattern: &str, term: &str) -> bool {
    let a = WildcardAutomaton::new(WildcardPattern::parse_ignoring_quotes(pattern).unwrap());
    let mut s = a.start();
    for &b in term.as_bytes() {
        if !a.can_match(&s) {
            return false;
        }
        s = a.accept(&s, b);
    }
    a.is_match(&s)
}

#[test]
fn quote_transparent_inside_literals() {
    assert!(!matches("*לום", "שלו\"ם")); // off: the quote breaks the literal
    assert!(matches_ignoring_quotes("*לום", "שלו\"ם"));
    assert!(matches_ignoring_quotes("*לום", "שלום"));
    assert!(matches_ignoring_quotes("רמב\"*", "רמבם")); // quote in the pattern dropped
    assert!(!matches_ignoring_quotes("*לום", "שלוםם"));
}

#[test]
fn trailing_geresh_is_zero_width_when_quotes_are_ignored() {
    // a trailing geresh is part of its word's term (Otzaria)
    assert!(matches_ignoring_quotes("\u{05E9}\u{05DC}\u{05D5}?\u{05DD}", "\u{05E9}\u{05DC}\u{05DD}'"));
    assert!(matches_ignoring_quotes("*\u{05DC}\u{05D5}\u{05DD}", "\u{05E9}\u{05DC}\u{05D5}\u{05DD}'"));
    assert!(!matches_ignoring_quotes("\u{05E9}\u{05DC}\u{05D5}?\u{05DD}", "\u{05E9}\u{05DC}\u{05DD}'\u{05D0}"));
}

/// A vocalized pattern (typed marks left, see
/// [`seforim_engine::search::term_expansion::options_automaton::required_marks_form`]) over marked terms.
fn matches_marked(pattern: &str, term: &str) -> bool {
    let p = WildcardPattern::parse(&seforim_engine::tokenizer::character_classifier::canonical_marks(pattern)).unwrap();
    assert!(p.requires_marks());
    WildcardAutomaton::new(p).accepts(seforim_engine::tokenizer::character_classifier::canonical_marks(term).as_bytes())
}

#[test]
fn typed_marks_are_required_on_typed_letters_only() {
    let (a, b, g, d, he) = ('\u{05D0}', '\u{05D1}', '\u{05D2}', '\u{05D3}', '\u{05D4}');
    let (qamatz, patah, dagesh, etnahta) = ('\u{05B8}', '\u{05B7}', '\u{05BC}', '\u{0591}');
    let w = |cs: &[char]| cs.iter().collect::<String>();
    let pat = format!("{}*", w(&[a, b, qamatz, g]));
    assert!(matches_marked(&pat, &w(&[a, b, qamatz, g])));
    // other marks are free, on typed letters and on star letters
    assert!(matches_marked(&pat, &w(&[a, patah, b, dagesh, qamatz, etnahta, g, qamatz, d, patah])));
    assert!(!matches_marked(&pat, &w(&[a, b, g])));
    assert!(!matches_marked(&pat, &w(&[a, b, patah, g])));
    // a star matches any number of letters, with any marks
    assert!(matches_marked(&pat, &w(&[a, b, qamatz, g, d, qamatz, he, patah, d, qamatz, he, etnahta])));
    assert!(matches_marked(&pat, &w(&[a, b, qamatz, g, d, qamatz, he, d, he, d])));
    // leading star
    let pat = format!("*{}", w(&[b, qamatz, g, d]));
    assert!(matches_marked(&pat, &w(&[he, patah, b, qamatz, g, d])));
    assert!(!matches_marked(&pat, &w(&[he, b, g, d])));
    // `?` drops its letter together with the letter's typed marks
    let pat = w(&[he, qamatz, '?', b, g]);
    assert!(matches_marked(&pat, &w(&[b, g])));
    assert!(matches_marked(&pat, &w(&[he, qamatz, b, patah, g])));
    assert!(!matches_marked(&pat, &w(&[he, b, g])));
    // te'amim alike: a typed taam is required, nikud free
    let pat = format!("{}*", w(&[a, etnahta, b]));
    assert!(matches_marked(&pat, &w(&[a, qamatz, etnahta, b, d])));
    assert!(!matches_marked(&pat, &w(&[a, qamatz, b, d])));
    // a required letter is a letter, not a mark
    assert!(WildcardPattern::parse(&format!("*{}", w(&[a, qamatz]))).is_ok());
    assert_eq!(WildcardPattern::parse(&format!("*{}?", w(&[a, qamatz]))).unwrap_err(), WildcardRejected::NoLetters);
}

#[test]
fn quotes_are_zero_width_for_a_star() {
    // רש"י via רש* : 2 letters + quote, budget counts letters only
    assert!(matches("רש*", "רש\"י"));
}

//! The tests of `seforim_engine::search::_grammar::forms`, over the public API.

use seforim_engine::search::_grammar::forms::*;

#[test]
fn bare_word_always_included() {
    for (p, s) in [(false, false), (true, false), (false, true), (true, true)] {
        assert!(build_candidates("תורה", p, s).contains("תורה"));
    }
}

#[test]
fn no_flags_only_bare_word() {
    let c = build_candidates("תורה", false, false);
    assert_eq!(c.len(), 1);
}

#[test]
fn prefix_only() {
    let c = build_candidates("תורה", true, false);
    assert_eq!(c.len(), 1 + PREFIXES.len());
    assert!(c.contains("התורה"));
    assert!(c.contains("ולכשתורה"));
}

#[test]
fn suffix_uses_sofit_normalized_stem() {
    let c = build_candidates("זקן", false, true);
    assert!(c.contains("זקן")); // bare word keeps sofit
    assert!(c.contains("זקנה")); // ן → נ before suffix
    assert!(!c.contains("זקןה"));
}

#[test]
fn full_expansion_prefix_keeps_original_word() {
    let c = build_candidates("זקן", true, true);
    assert!(c.contains("הזקן")); // prefix + original (sofit kept)
    assert!(c.contains("הזקנים")); // prefix + stem + suffix
    assert!(c.contains("זקנים")); // stem + suffix
    // counts: bare + prefixes + suffixes + prefix×suffix, minus overlaps
    assert!(c.len() <= 1 + PREFIXES.len() + SUFFIXES.len() + PREFIXES.len() * SUFFIXES.len());
}

#[test]
fn empty_word_no_candidates() {
    assert!(build_candidates("", true, true).is_empty());
}

//! The tests of `seforim_engine::search::term_substring_expansion`, over the public API.

mod substring_candidates;

use seforim_engine::search::term_substring_expansion::*;

#[test]
fn swap_is_one_edit() {
    let c = |s: &str| s.chars().collect::<Vec<_>>();
    assert_eq!(levenshtein_within(&c("abcd"), &c("bacd"), 2), Some(1));
    assert_eq!(levenshtein_within(&c("abcd"), &c("abdc"), 2), Some(1));
    assert_eq!(levenshtein_within(&c("abcd"), &c("badc"), 1), None);
    assert_eq!(levenshtein_within(&c("abcd"), &c("badc"), 2), Some(2));
    // optimal string alignment: no edit inside a swapped pair
    assert_eq!(levenshtein_within(&c("ca"), &c("abc"), 3), Some(3));
}

#[test]
fn levenshtein_is_ftslibs() {
    let c = |s: &str| s.chars().collect::<Vec<_>>();
    assert_eq!(levenshtein_within(&c("יצחק"), &c("יציק"), 1), Some(1));
    assert_eq!(levenshtein_within(&c("יצחק"), &c("קחצי"), 2), None); // reversed: two ends substituted, the middle swapped = 3
    assert_eq!(levenshtein_within(&c("שלום"), &c("שלומות"), 3), Some(3));
    assert_eq!(levenshtein_within(&c("אב"), &c("אבגדה"), 2), None);
}

#[test]
fn wildcard_shape_follows_ftslib() {
    assert_eq!(fm_wildcard_shape("*לום", false), Some(("לום".into(), true)));
    assert_eq!(fm_wildcard_shape("*יצח*", false), Some(("יצח".into(), false)));
    assert_eq!(fm_wildcard_shape("שלו*", false), None); // trailing only: the walk
    assert_eq!(fm_wildcard_shape("*ש", false), None); // one letter: the walk (faster)
    assert_eq!(fm_wildcard_shape("*", false), None); // no letter
    assert_eq!(fm_wildcard_shape("*ש?ום", false), None); // optionals: the walk
    assert_eq!(fm_wildcard_shape("*אב*גד*", false), None); // inner star
    assert_eq!(fm_wildcard_shape("*רש\"י", false), None); // quoted core, quotes significant
    assert_eq!(fm_wildcard_shape("*רש\"י", true), Some(("רשי".into(), true)));
}

//! The tests of `seforim_engine::index::fm_index::expansion`, over the public API.

mod substring_candidates;

use seforim_engine::index::fm_index::expansion::*;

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

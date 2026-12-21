//! The tests of `seforim_engine::results::snippets::query_groups`, over the public API.

use seforim_engine::results::snippets::query_groups::*;

#[test]
fn groups_share_terms_and_keep_first_seen_order() {
    let p = PreparedQueryGroups::from_groups(&[vec!["a", "b"], vec!["b", "c"]]);
    assert_eq!(p.group_count(), 2);
    assert_eq!(p.term_count(), 3);
    assert_eq!(p.term_at(0), "a");
    assert_eq!(p.term_at(1), "b");
    assert_eq!(p.get("b").unwrap().groups, vec![0, 1]);
    assert_eq!(p.get("b").unwrap().ordinal, 1);
    assert!(p.get("zzz").is_none());
}

#[test]
fn literal_duplicates_become_separate_groups() {
    let p = PreparedQueryGroups::from_literal_terms(&["a", "a", "b"]);
    assert_eq!(p.group_count(), 3);
    assert_eq!(p.get("a").unwrap().groups, vec![0, 1]);
    assert_eq!(p.get("b").unwrap().groups, vec![2]);
}

#[test]
fn empty() {
    let p = PreparedQueryGroups::from_groups::<Vec<&str>, &str>(&[]);
    assert!(p.is_empty());
}

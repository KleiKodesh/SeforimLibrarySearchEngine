//! The tests of `seforim_engine::search::snippets::query_groups`, over the public API.

use seforim_engine::search::snippets::query_groups::*;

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

/// A term is a typed word of the first of ITS groups that typed it: nikud and
/// quotes aside, another group's word or an expansion's term is not.
#[test]
fn typed_words_are_told_from_expansions() {
    let (a, b) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}");
    let (prefixed, pointed, quoted) = (
        format!("\u{05D5}{a}"),
        format!("\u{05D0}\u{05B8}\u{05D1}"),
        format!("\u{05D0}\"\u{05D1}"),
    );
    let groups = [vec![a, &prefixed, &pointed, &quoted], vec![b], vec![b, "x"]];
    let p = PreparedQueryGroups::from_groups(&groups);
    assert!(!p.has_typed());
    let p = p.with_typed(&[vec![a], vec![a, b], vec![b]]);
    assert!(p.has_typed());
    let typed: Vec<Option<usize>> = (0..p.term_count()).map(|o| p.typed_group(o)).collect();
    assert_eq!(typed, vec![Some(0), None, Some(0), Some(0), Some(1), None]);
    // no term equals a typed word: nothing to choose by
    assert!(
        !PreparedQueryGroups::from_groups(&[vec![prefixed.as_str()]])
            .with_typed(&[vec![a]])
            .has_typed()
    );
}

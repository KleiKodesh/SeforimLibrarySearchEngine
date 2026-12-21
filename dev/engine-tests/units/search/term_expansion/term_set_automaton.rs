//! The tests of `seforim_engine::search::term_expansion::term_set_automaton`, over the public API.

use seforim_engine::Automaton;
use seforim_engine::search::term_expansion::term_set_automaton::*;

fn matches(a: &SetAutomaton, s: &str) -> bool {
    let mut state = a.start();
    for &b in s.as_bytes() {
        if !a.can_match(&state) {
            return false;
        }
        state = a.accept(&state, b);
    }
    a.is_match(&state)
}

#[test]
fn exact_set_matching() {
    let a = SetAutomaton::from_strings(["תורה", "התורה", "תורות"]);
    assert!(matches(&a, "תורה"));
    assert!(matches(&a, "התורה"));
    assert!(matches(&a, "תורות"));
    assert!(!matches(&a, "תור")); // prefix of a member is not a match
    assert!(!matches(&a, "תורהה"));
    assert!(!matches(&a, "בתורה"));
    assert!(!matches(&a, ""));
}

#[test]
fn dead_state_stays_dead() {
    let a = SetAutomaton::from_strings(["אב"]);
    let s = a.start();
    let s = a.accept(&s, b'x'); // no such edge
    assert!(!a.can_match(&s));
    assert_eq!(a.accept(&s, b'x'), None);
}

#[test]
fn empty_string_member() {
    let a = SetAutomaton::from_strings([""]);
    assert!(matches(&a, ""));
    assert!(!matches(&a, "א"));
}

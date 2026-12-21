//! The tests of `seforim_engine::search::term_expansion::ignore_quotes`, over the public API.

use seforim_engine::search::term_expansion::ignore_quotes::*;
use seforim_engine::search::term_expansion::term_set_automaton::SetAutomaton;
use seforim_engine::Automaton;

fn matches<A: Automaton>(a: &A, s: &str) -> bool
where
    A::State: Clone,
{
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
fn quote_free_form_or_as_written() {
    let plain = QuoteFree::new(SetAutomaton::from_strings(["רמבם"]), true);
    assert!(matches(&plain, "רמבם"));
    assert!(matches(&plain, "רמב\"ם"));
    assert!(matches(&plain, "ר\"מבם"));
    let quoted = QuoteFree::new(SetAutomaton::from_strings(["רמב\"ם"]), true);
    assert!(matches(&quoted, "רמב\"ם"));
    assert!(!matches(&quoted, "רמבם"));
    // all-quote terms have no quote-free spelling
    let empty = QuoteFree::new(SetAutomaton::from_strings([""]), true);
    assert!(!matches(&empty, "\""));
}

#[test]
fn disabled_is_the_inner_automaton() {
    let a = QuoteFree::new(SetAutomaton::from_strings(["רמבם"]), false);
    assert!(matches(&a, "רמבם"));
    assert!(!matches(&a, "רמב\"ם"));
}

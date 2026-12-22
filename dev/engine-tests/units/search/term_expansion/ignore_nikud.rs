//! The tests of `seforim_engine::search::term_expansion::ignore_nikud`, over the public API.

use seforim_engine::search::term_expansion::ignore_nikud::*;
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

const TORAH: &str = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";

#[test]
fn marks_are_zero_width() {
    let a = MarkFree::new(SetAutomaton::from_strings([TORAH]));
    assert!(matches(&a, TORAH));
    // nikud, te'amim, meteg, the upper dot and a combining accent: skipped
    assert!(matches(&a, "\u{05EA}\u{05BC}\u{05D5}\u{05B9}\u{05E8}\u{05B8}\u{0591}\u{05D4}"));
    assert!(matches(&a, "\u{05EA}\u{05BD}\u{05D5}\u{05C4}\u{05E8}\u{0301}\u{05D4}\u{05C5}"));
    // letters still count: no extra or missing letter
    assert!(!matches(&a, "\u{05EA}\u{05D5}\u{05E8}"));
    assert!(!matches(&a, "\u{05EA}\u{05D5}\u{05E8}\u{05D4}\u{05D4}"));
    // a held lead byte at the end of a term is no match
    let mut state = a.start();
    for &b in TORAH.as_bytes().iter().chain(&[0xD6]) {
        state = a.accept(&state, b);
    }
    assert!(!a.is_match(&state) && a.can_match(&state));
}

#[test]
fn strip_and_classify() {
    // which two-byte characters are term marks, through the public strip
    for mark in ["\u{05B8}", "\u{05C1}", "\u{0301}"] {
        assert!(strip_mark_bytes(mark.as_bytes()).is_empty(), "{}", mark.escape_unicode());
    }
    for kept in ["\u{05D0}" /* alef */, "\u{05BE}" /* maqaf is a separator */, "\u{05C0}" /* paseq */] {
        assert_eq!(strip_mark_bytes(kept.as_bytes()).as_ref(), kept.as_bytes(), "{}", kept.escape_unicode());
    }
    let vocalized = "\u{05EA}\u{05BC}\u{05D5}\u{05B9}\"\u{05E8}\u{0301}";
    assert_eq!(strip_mark_bytes(vocalized.as_bytes()).as_ref(), "\u{05EA}\u{05D5}\"\u{05E8}".as_bytes());
    assert!(matches!(strip_mark_bytes(TORAH.as_bytes()), std::borrow::Cow::Borrowed(_)));
    let zw = zero_width_chars(true);
    assert_eq!(zw.term_len(vocalized.as_bytes()), 3);
    assert_eq!(zw.strip(vocalized.as_bytes()).as_ref(), "\u{05EA}\u{05D5}\u{05E8}".as_bytes());
    assert_eq!(zero_width_chars(false).term_len(vocalized.as_bytes()), 6);
}

/// A cancelled search's walk visits no further state: nothing can match.
#[test]
fn a_cancelled_walk_matches_nothing() {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let a = Cancellable::new(SetAutomaton::from_strings([TORAH]), flag.clone());
    assert!(matches(&a, TORAH));
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(!matches(&a, TORAH));
    assert!(!a.can_match(&a.start()));
}

/// Through the index: each walk query set to a cancelled token finds no
/// line (the dictionary walk ends at once); unset, it finds them.
#[test]
fn walk_queries_stop_on_cancel() {
    use seforim_engine::*;
    use tantivy::collector::Count;
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut w = index.writer(30_000_000, 1).unwrap();
    for (i, text) in ["\u{05E1}\u{05E4}\u{05E8} \u{05D8}\u{05D5}\u{05D1}", "\u{05D4}\u{05E1}\u{05E4}\u{05E8}\u{05D9}\u{05DD}"].iter().enumerate() {
        let i = i as u64;
        w.add(&LineDoc { line_id: i, position: i, book_id: 1, text: text.to_string(), scope_key: None, no_cross: false, extra: Vec::new() }).unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    let searcher = index.searcher();
    let field = index.fields().text;
    let word = "\u{05E1}\u{05E4}\u{05E8}";
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let live = CancelToken::new();
    for token in [None, Some(&live), Some(&cancelled)] {
        let expect = |n: usize| if token.is_some_and(|t| t.is_cancelled()) { 0 } else { n };
        let mut q = HebrewWalkQuery::new(field, word, WalkOptions { grammar_prefixes: true, grammar_suffixes: true, ..Default::default() });
        q.set_cancel(token);
        assert_eq!(searcher.search(&q, &Count).unwrap(), expect(2), "walk");
        let mut q = HebrewWildcardQuery::new(field, "*\u{05E1}\u{05E4}\u{05E8}*").unwrap();
        q.set_cancel(token);
        assert_eq!(searcher.search(&q, &Count).unwrap(), expect(2), "wildcard");
        let mut q = HebrewGrammarQuery::new(field, word, true, true);
        q.set_cancel(token);
        assert_eq!(searcher.search(&q, &Count).unwrap(), expect(2), "grammar");
        let mut q = HebrewFuzzyQuery::new(field, "\u{05E1}\u{05E4}\u{05D3}", 1);
        q.set_cancel(token);
        assert_eq!(searcher.search(&q, &Count).unwrap(), expect(1), "fuzzy");
        let mut q = HebrewRegexQuery::new(field, "\u{05E1}\u{05E4}.").unwrap();
        q.set_cancel(token);
        assert_eq!(searcher.search(&q, &Count).unwrap(), expect(1), "regex");
    }
}

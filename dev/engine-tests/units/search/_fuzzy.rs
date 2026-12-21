//! The tests of `seforim_engine::search::_fuzzy`, over the public API.

use tantivy::collector::Count;
use tantivy::schema::{Schema, STRING};
use tantivy::{doc, Index, IndexWriter};

use seforim_engine::search::_fuzzy::*;
use tantivy::query::MatchedTermsSink;
use tantivy::schema::Field;

fn index_of(words: &[&str]) -> (Index, Field) {
    let mut schema = Schema::builder();
    let field = schema.add_text_field("t", STRING);
    let index = Index::create_in_ram(schema.build());
    let mut writer: IndexWriter = index.writer(15_000_000).unwrap();
    for w in words {
        writer.add_document(doc!(field => *w)).unwrap();
    }
    writer.commit().unwrap();
    (index, field)
}

#[test]
fn adjacent_swap_is_one_edit() {
    // Otzaria's FuzzyTermQuery(.., transposition = true); FtsLib's Levenshtein.Distance
    let (index, field) = index_of(&["bacd", "abdc", "badc", "acbd"]);
    let searcher = index.reader().unwrap().searcher();
    let mut q = HebrewFuzzyQuery::new(field, "abcd", 1);
    let sink = MatchedTermsSink::new();
    q.set_matched_terms_sink(sink.clone());
    assert_eq!(searcher.search(&q, &Count).unwrap(), 3); // badc is two swaps away
    let dfa = q.automaton();
    assert!(matches!(dfa.distance(b"bacd"), Distance::Exact(1)));
    assert!(matches!(dfa.distance(b"badc"), Distance::AtLeast(_)));
}

#[test]
fn quote_free_terms_is_otzarias_quote_transparent_rule() {
    // ASCII stand-ins: the word keeps its quote; a term matches as
    // written or quote-free, the closer distance wins
    let terms = ["ab\"cd", "abcd", "abxcd", "ab\"xd", "xabcdx", "\"\""];
    let (index, field) = index_of(&terms);
    let searcher = index.reader().unwrap().searcher();
    let run = |word: &str, quote_free: bool, ignore: bool| {
        let mut q = HebrewFuzzyQuery::new(field, word, 1);
        q.set_quote_free_terms(quote_free);
        q.set_ignore_quotes(ignore);
        let sink = MatchedTermsSink::new();
        q.set_matched_terms_sink(sink.clone());
        searcher.search(&q, &Count).unwrap();
        let mut got = sink.take_strings();
        got.sort();
        got
    };
    // quoted word, Otzaria's rule: as written (ab"cd 0, ab"xd 1, abcd 1,
    // abxcd 1) or quote-free (none closer)
    assert_eq!(run("ab\"cd", true, false), vec!["ab\"cd", "ab\"xd", "abcd", "abxcd"]);
    // quote-free word: ab"cd by its quote-free form (0), ab"xd quote-free (1)
    assert_eq!(run("abcd", true, false), vec!["ab\"cd", "ab\"xd", "abcd", "abxcd"]);
    // literal only
    assert_eq!(run("abcd", false, false), vec!["ab\"cd", "abcd", "abxcd"]);
    // ignore_quotes: every form quote-free (FtsLib's quote-free terms)
    assert_eq!(run("ab\"cd", true, true), vec!["ab\"cd", "ab\"xd", "abcd", "abxcd"]);
    let q = {
        let mut q = HebrewFuzzyQuery::new(field, "abcd", 2);
        q.set_quote_free_terms(true);
        q
    };
    let dfa = q.automaton();
    assert!(matches!(dfa.distance(b"ab\"cd"), Distance::Exact(0)));
    assert!(matches!(dfa.distance(b"\"ab\"x\"d"), Distance::Exact(1)));
}

#[test]
fn matches_within_distance_and_reports_terms() {
    let (index, field) = index_of(&["שלום", "שלומ", "שלוםם", "ברכה"]);
    let searcher = index.reader().unwrap().searcher();
    let mut q = HebrewFuzzyQuery::new(field, "שלום", 1);
    let sink = MatchedTermsSink::new();
    q.set_matched_terms_sink(sink.clone());
    assert_eq!(searcher.search(&q, &Count).unwrap(), 3);
    assert_eq!(sink.take_strings(), vec!["שלום", "שלוםם", "שלומ"]);
}

#[test]
fn cap_keeps_closest_then_shortest_quote_zero_width() {
    // רשי and רש"י are ONE slot (FtsLib's index held only the quote-free
    // רשי), at the best member's distance 0; the second slot goes to the
    // next closest, רשיי (distance 1, shorter than רשיים)
    let (index, field) = index_of(&["רשי", "רש\"י", "רשיי", "רשיים"]);
    let searcher = index.reader().unwrap().searcher();
    let mut q = HebrewFuzzyQuery::new(field, "רשי", 2);
    let sink = MatchedTermsSink::new();
    q.set_matched_terms_sink(sink.clone());
    q.set_max_expansions(2);
    assert_eq!(searcher.search(&q, &Count).unwrap(), 3);
    assert_eq!(sink.take_strings(), vec!["רש\"י", "רשי", "רשיי"]);
}

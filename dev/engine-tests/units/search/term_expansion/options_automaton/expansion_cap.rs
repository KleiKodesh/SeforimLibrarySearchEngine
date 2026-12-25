//! Appendix G: the expansion cap keeps the most relevant words for every
//! walk kind. Each test indexes a few more words than a small cap, gives the
//! LESS relevant words the higher doc counts (so a plain doc-count or
//! shortest-first cut would keep them), and asserts exactly which words are
//! kept and which are cut, on the walk and on the FM sidecar where it serves
//! the kind. Test data is built from `\u` escapes and ASCII only.

use std::time::Instant;

use seforim_engine::index::lines::{IndexOptions, LineDoc, LineIndex};
use seforim_engine::search::options::SearchOptions;

/// `(word, doc count)`: the word gets that many lines.
fn index_of(words: &[(&str, usize)], keep_marks: bool) -> (tempfile::TempDir, LineIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { keep_marks, ..Default::default() }).unwrap();
    let mut w = index.writer(60_000_000, 1).unwrap();
    let mut id = 0u64;
    for (word, docs) in words {
        for _ in 0..*docs {
            w.add(&LineDoc { line_id: id, position: id, book_id: 1, text: (*word).into(), scope_key: None, no_cross: false, extra: Vec::new() })
                .unwrap();
            id += 1;
        }
    }
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    assert!(index.build_fm_sidecar().unwrap());
    (dir, index)
}

/// The terms the search kept (every group), sorted, and the truncated flag.
fn kept(index: &LineIndex, o: &SearchOptions, disable_fm: bool) -> (Vec<String>, bool) {
    index.set_search_paths(seforim_engine::SearchPaths { fm_sidecar: !disable_fm, ..Default::default() });
    let r = index.search_options(o);
    index.set_search_paths(seforim_engine::SearchPaths { fm_sidecar: true, ..Default::default() });
    let r = r.unwrap();
    let mut terms: Vec<String> = r.session.group_terms().iter().flat_map(|g| g.iter()).map(|t| t.to_string()).collect();
    terms.sort();
    terms.dedup();
    (terms, r.truncated())
}

fn sorted(words: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    v.sort();
    v
}

fn opts(query: &str, cap: usize) -> SearchOptions {
    SearchOptions { max_expanded_terms: cap, ..ftslib_query_syntax::opts_plain(&query) }
}

/// Wildcard: fewest extra letters, then doc count; FM (infix, 2+ letter
/// core) cuts where the walk cuts.
#[test]
fn wildcard_keeps_fewest_extra_letters_then_doc_count() {
    let words = [
        ("abc", 1),
        ("abcd", 1),
        ("abce", 5),
        ("abcx", 3),
        ("abcde", 10),
        ("abcdef", 20),
        ("zabcq", 30),
    ];
    let (_d, index) = index_of(&words, false);
    // trailing `*` (walk only)
    let (terms, truncated) = kept(&index, &opts("abc*", 3), true);
    assert_eq!(terms, sorted(&["abc", "abce", "abcx"]));
    assert!(truncated);
    // infix: the sidecar and the walk keep the same 3
    for disable_fm in [false, true] {
        let (terms, truncated) = kept(&index, &opts("*bc*", 3), disable_fm);
        assert_eq!(terms, sorted(&["abc", "abce", "abcx"]), "disable_fm={disable_fm}");
        assert!(truncated);
    }
    // leading `*` with a one-letter core runs the walk; same terms as the 2-letter path would
    let (terms, _) = kept(&index, &opts("*c*", 3), false);
    assert_eq!(terms, sorted(&["abc", "abce", "abcx"]));
}

/// Fuzzy: fewest edits, then fewest letters, then doc count: a 2-edit word
/// never pushes out a 1-edit word, however short or frequent (the walk,
/// with a sidecar or without).
#[test]
fn fuzzy_keeps_fewest_edits_first() {
    let words = [
        ("abcd", 1),  // typed
        ("abd", 1),   // 1 edit, shorter
        ("abce", 3),  // 1 edit
        ("abcf", 2),  // 1 edit
        ("xbcd", 1),  // 1 edit, fewest docs: cut
        ("ab", 50),   // 2 edits, shortest, most docs: cut
        ("abxy", 40), // 2 edits: cut
    ];
    let (_d, index) = index_of(&words, false);
    for disable_fm in [false, true] {
        let (terms, truncated) = kept(&index, &opts("abcd~2", 4), disable_fm);
        assert_eq!(terms, sorted(&["abcd", "abd", "abce", "abcf"]), "disable_fm={disable_fm}");
        assert!(truncated);
        // cap 1: the typed word keeps its slot
        let (terms, _) = kept(&index, &opts("abcd~2", 1), disable_fm);
        assert_eq!(terms, sorted(&["abcd"]), "disable_fm={disable_fm}");
    }
}

const SHIN: &str = "\u{05E9}";
const VAV: &str = "\u{05D5}";
const YOD: &str = "\u{05D9}";
const MEM: &str = "\u{05DE}";
const RESH: &str = "\u{05E8}";
const BET: &str = "\u{05D1}";
const HE: &str = "\u{05D4}";

fn w(parts: &[&str]) -> String {
    parts.concat()
}

/// Ktiv: the typed spelling, then the fewest ktiv changes, then (within a
/// change count) shortest and doc count. A same-length form two changes
/// away (vav dropped, yod added), the most frequent, is cut before a longer
/// one-change form. Walk, and FM (part of word + ktiv) at the same cut.
#[test]
fn ktiv_keeps_typed_then_fewest_changes() {
    let typed = w(&[SHIN, VAV, MEM, RESH]);
    let dropped = w(&[SHIN, MEM, RESH]); // 1 change, shorter
    let added = w(&[SHIN, VAV, VAV, MEM, RESH]); // 1 change, longer
    let added_rare = w(&[SHIN, VAV, MEM, YOD, RESH]); // 1 change, longer, rare
    let two_a = w(&[SHIN, YOD, MEM, RESH]); // 2 changes, typed's length
    let two_b = w(&[SHIN, MEM, YOD, RESH]); // 2 changes
    let words = [
        (typed.as_str(), 1),
        (dropped.as_str(), 1),
        (added.as_str(), 5),
        (added_rare.as_str(), 1),
        (two_a.as_str(), 20),
        (two_b.as_str(), 30),
    ];
    let (_d, index) = index_of(&words, false);
    let mut o = opts(&typed, 3);
    o.ktiv_male_haser = true;
    let (terms, truncated) = kept(&index, &o, true);
    assert_eq!(terms, sorted(&[&typed, &dropped, &added]));
    assert!(truncated);
    o.max_expanded_terms = 4;
    let (terms, _) = kept(&index, &o, true);
    assert_eq!(terms, sorted(&[&typed, &dropped, &added, &added_rare]));
    // uncapped: all six
    o.max_expanded_terms = 0;
    assert_eq!(kept(&index, &o, true).0.len(), 6);
    // FM == walk at the cut (open letters + ktiv go through the sidecar)
    for cap in [2, 3, 4, 5] {
        let mut o = opts(&typed, cap);
        o.ktiv_male_haser = true;
        o.part_of_word = true;
        assert_eq!(kept(&index, &o, false), kept(&index, &o, true), "cap {cap}");
    }
}

/// Grammatical prefixes / suffixes: the bare word, then the fewest added
/// letters, then doc count.
#[test]
fn affixes_keep_bare_word_then_fewest_added_letters() {
    let bare = w(&[SHIN, MEM, RESH]);
    let b1 = w(&[BET, SHIN, MEM, RESH]); // 1 letter
    let h1 = w(&[HE, SHIN, MEM, RESH]); // 1 letter, more docs
    let v1 = w(&[VAV, SHIN, MEM, RESH]); // 1 letter, rare: cut
    let vb2 = w(&[VAV, BET, SHIN, MEM, RESH]); // 2 letters, most docs: cut
    let vh2 = w(&[VAV, HE, SHIN, MEM, RESH]); // 2 letters: cut
    let words = [
        (bare.as_str(), 1),
        (b1.as_str(), 3),
        (h1.as_str(), 4),
        (v1.as_str(), 1),
        (vb2.as_str(), 50),
        (vh2.as_str(), 40),
    ];
    let (_d, index) = index_of(&words, false);
    let mut o = opts(&bare, 3);
    o.grammar_prefixes = true;
    let (terms, truncated) = kept(&index, &o, true);
    assert_eq!(terms, sorted(&[&bare, &b1, &h1]));
    assert!(truncated);
    // cap 1: the bare word
    o.max_expanded_terms = 1;
    assert_eq!(kept(&index, &o, true).0, sorted(&[&bare]));
    // open letters (advanced prefixes) the same, walk and FM
    for disable_fm in [false, true] {
        let mut o = opts(&bare, 3);
        o.advanced_prefixes = true;
        let (terms, _) = kept(&index, &o, disable_fm);
        assert_eq!(terms, sorted(&[&bare, &b1, &h1]), "disable_fm={disable_fm}");
    }
    // suffixes: bare, then 1 added letter by doc count
    let s1 = w(&[SHIN, MEM, RESH, HE]);
    let s1b = w(&[SHIN, MEM, RESH, YOD]);
    let s2 = w(&[SHIN, MEM, RESH, VAV, "\u{05DD}"]);
    let words = [(bare.as_str(), 1), (s1.as_str(), 3), (s1b.as_str(), 1), (s2.as_str(), 60)];
    let (_d, index) = index_of(&words, false);
    let mut o = opts(&bare, 2);
    o.grammar_suffixes = true;
    assert_eq!(kept(&index, &o, true).0, sorted(&[&bare, &s1]));
}

/// Nikud / quotes ignored: the typed form (all its vocalizations, its quoted
/// and quote-free twins = one slot) keeps its slot first, then the kind's
/// own order.
#[test]
fn ignored_marks_and_quotes_keep_the_typed_form_first() {
    let bare = w(&[SHIN, MEM, RESH]);
    let voc = w(&[SHIN, "\u{05B8}", MEM, RESH]); // same word, vocalized
    let quoted = w(&[SHIN, MEM, "\"", RESH]); // same word, quoted
    let b1 = w(&[BET, SHIN, MEM, RESH]);
    let h1 = w(&[HE, SHIN, MEM, RESH]);
    let words = [(bare.as_str(), 1), (voc.as_str(), 1), (quoted.as_str(), 1), (b1.as_str(), 30), (h1.as_str(), 20)];
    let (_d, index) = index_of(&words, true);
    let mut o = opts(&bare, 2);
    o.grammar_prefixes = true;
    o.ignore_quotes = true;
    let (terms, truncated) = kept(&index, &o, true);
    assert_eq!(terms, sorted(&[&bare, &voc, &quoted, &b1]));
    assert!(truncated);
    o.max_expanded_terms = 1;
    assert_eq!(kept(&index, &o, true).0, sorted(&[&bare, &voc, &quoted]));
}

/// Regex by word: shortest first, then doc count.
#[test]
fn regex_word_keeps_shortest_then_doc_count() {
    let words = [("ab", 1), ("abc", 2), ("abd", 5), ("abe", 1), ("abcd", 40), ("abcde", 90)];
    let (_d, index) = index_of(&words, false);
    let (terms, truncated) = kept(&index, &opts("/ab.*/", 3), true);
    assert_eq!(terms, sorted(&["ab", "abd", "abc"]));
    assert!(truncated);
}

/// One cap across segments: the kept words do not depend on the layout
/// (doc counts summed before the cut).
#[test]
fn one_cap_across_segments() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut wr = index.writer(60_000_000, 1).unwrap();
    let mut id = 0u64;
    // segment 1: abcx 3 docs, abce 2; segment 2: abce 2, abcd 3 => abce 4 overall
    for batch in [vec![("abc", 1), ("abcx", 3), ("abce", 2)], vec![("abce", 2), ("abcd", 3)]] {
        for (word, docs) in batch {
            for _ in 0..docs {
                wr.add(&LineDoc { line_id: id, position: id, book_id: 1, text: word.into(), scope_key: None, no_cross: false, extra: Vec::new() })
                    .unwrap();
                id += 1;
            }
        }
        wr.commit(None).unwrap();
    }
    drop(wr);
    let (terms, truncated) = kept(&index, &opts("abc*", 2), true);
    assert_eq!(terms, sorted(&["abc", "abce"]));
    assert!(truncated);
}

/// The capped walks stay fast on a small fixture with an overflowing rank
/// (the full walk + rank runs only on overflow).
#[test]
fn ranked_cut_stays_fast() {
    let mut words: Vec<(String, usize)> = Vec::new();
    for a in ["", VAV, YOD] {
        for b in ["", VAV, YOD] {
            for p in ["", BET, HE, VAV] {
                for i in 0..40 {
                    words.push((format!("{p}{SHIN}{a}{MEM}{b}{RESH} x{i}"), 1));
                }
            }
        }
    }
    let refs: Vec<(&str, usize)> = words.iter().map(|(w, n)| (w.as_str(), *n)).collect();
    let (_d, index) = index_of(&refs, false);
    let mut o = opts(&w(&[SHIN, VAV, MEM, RESH]), 3);
    o.ktiv_male_haser = true;
    o.grammar_prefixes = true;
    let t = Instant::now();
    let (terms, truncated) = kept(&index, &o, true);
    let ms = t.elapsed().as_millis();
    assert!(truncated && terms.len() == 3);
    println!("ranked capped walk: {ms} ms");
    assert!(ms < 1000, "{ms} ms");
}

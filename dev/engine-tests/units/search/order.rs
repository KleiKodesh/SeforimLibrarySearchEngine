//! The tests of `seforim_engine::search::order`, over the public API.

use seforim_engine::search::order::*;
use seforim_engine::*;
use tantivy::{Score, Term};

#[test]
fn match_tiers_as_otzaria() {
    // Otzaria's own test (`match_tiers_order_exact_affix_spelling_typo`), its words escaped.
    let roots = vec!["\u{05EA}\u{05D5}\u{05E8}\u{05D4}".to_string(), "\u{05E1}\u{05E4}\u{05E8}".to_string()];
    for (term, tier) in [
        ("\u{05EA}\u{05D5}\u{05E8}\u{05D4}", 0),
        ("\u{05E1}\u{05E4}\u{05E8}", 0),
        ("\u{05D5}\u{05D1}\u{05EA}\u{05D5}\u{05E8}\u{05D4}", 1),
        ("\u{05EA}\u{05D5}\u{05E8}\u{05EA}\u{05D5}", 1),
        ("\u{05EA}\u{05D5}\u{05E8}\u{05D5}\u{05EA}", 1),
        ("\u{05E1}\u{05E4}\u{05E8}\u{05D9}\u{05DD}", 1),
        ("\u{05EA}\u{05D5}\u{05E8}\u{05D9}\u{05D4}", 2),
        ("\u{05D5}\u{05D1}\u{05EA}\u{05D5}\u{05E8}\u{05D9}\u{05D4}", 2),
        ("\u{05E1}\u{05D5}\u{05E4}\u{05E8}", 2),
        ("\u{05EA}\u{05D5}\u{05D3}\u{05D4}", 3),
        ("\u{05E1}\u{05E4}\u{05D8}", 3),
    ] {
        assert_eq!(match_tier(term, &roots), tier, "{}", term.escape_unicode());
    }
    let roots = vec!["\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}".to_string(), "\u{05DE}\u{05DC}\u{05DA}".to_string()];
    assert_eq!(match_tier("\u{05E8}\u{05DE}\u{05D1}\u{05DD}", &roots), 0);
    assert_eq!(match_tier("\u{05DC}\u{05D4}\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}", &roots), 1);
    assert_eq!(match_tier("\u{05DE}\u{05DC}\u{05DB}\u{05D9}\u{05DD}", &roots), 1);
}

use seforim_engine::search::options::{ProximitySpec, SearchRequest, WalkOptionsSpec};
use seforim_engine::{IndexOptions, LineDoc, LineIndex, SearchOptions};

// words (escaped: no Hebrew in the sources' test output)
const A: &str = "\u{05D1}\u{05D9}\u{05EA}";
const B: &str = "\u{05D4}\u{05DE}\u{05E7}\u{05D3}\u{05E9}";
const C: &str = "\u{05D0}\u{05D1}\u{05D2}";
const D: &str = "\u{05D3}\u{05D4}\u{05D5}";
const E: &str = "\u{05D6}\u{05D7}\u{05D8}";
const X: &str = "\u{05DB}\u{05DC}\u{05DD}";
const Y: &str = "\u{05E0}\u{05E1}\u{05E2}";

fn build(options: IndexOptions, texts: &[(u64, &str)]) -> (tempfile::TempDir, LineIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), options).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, (book, text)) in texts.iter().enumerate() {
        w.add(&LineDoc { line_id: 100 + i as u64, position: i as u64, book_id: *book, text: (*text).into(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
    }
    w.commit(None).unwrap();
    (dir, index)
}

fn word(w: &str) -> GroupSpec {
    GroupSpec::Word { word: w.into(), options: WalkOptionsSpec::default() }
}

fn ids(r: &seforim_engine::SearchResult) -> Vec<u64> {
    r.hits.iter().map(|h| h.line_id - 100).collect()
}

fn relevance(groups: Vec<GroupSpec>) -> SearchRequest {
    SearchRequest { groups, order: ResultsOrder::Relevance, ..Default::default() }
}

/// tantivy's own phrase scores (BM25 over the phrase count) for these
/// exact words: the parity reference for the phrase shape.
fn tantivy_phrase_scores(index: &LineIndex, words: &[&str], slop: u32) -> Vec<Score> {
    let field = index.fields().text;
    let terms: Vec<Term> = words.iter().map(|w| Term::from_field_text(field, w)).collect();
    let mut q = tantivy::query::PhraseQuery::new(terms);
    q.set_slop(slop);
    let searcher = index.searcher();
    let top = searcher.search(&q, &tantivy::collector::TopDocs::with_limit(100).order_by_score()).unwrap();
    top.into_iter().map(|(s, _)| s).collect()
}

#[test]
fn catalog_is_the_default_and_scores_nothing() {
    let (_d, index) = build(IndexOptions::default(), &[(1, A), (1, A)]);
    let r = index.search(&SearchRequest { groups: vec![word(A)], ..Default::default() }).unwrap();
    assert_eq!(ids(&r), vec![0, 1]);
    assert!(r.scores().is_none());
}

#[test]
fn generation_order_by_book_then_catalog() {
    let (_d, index) = build(IndexOptions::default(), &[(1, A), (2, A), (3, A), (1, A), (3, A)]);
    let r = index
        .search(&SearchRequest {
            groups: vec![word(A)],
            order: ResultsOrder::Generation,
            // book 3 first, then book 1; book 2 has no generation: last
            book_generations: vec![(1, 7), (3, 2)],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&r), vec![2, 4, 0, 3, 1]);
    assert!(r.scores().is_none());
}


#[test]
fn base_books_through_the_search() {
    // book 1 holds the typed form twice (tier 1000), book 2 (base) once
    let (_d, index) = build(IndexOptions::default(), &[(1, A), (2, A), (1, A)]);
    let r = index.search(&SearchRequest { base_books: vec![2], ..relevance(vec![word(A)]) }).unwrap();
    assert_eq!(ids(&r), vec![1, 0, 2]);
}

/// A base book's hit goes first within its tier, never across tiers: a base
/// book's spelling variant stays below another book's typed form.
#[test]
fn base_books_first_within_a_tier_never_across() {
    let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
    let (_d, index) = build(IndexOptions::default(), &[(1, typed), (2, male), (2, typed), (3, male)]);
    let g = GroupSpec::Word { word: typed.into(), options: WalkOptionsSpec { ktiv_male_haser: true, ..Default::default() } };
    let r = index.search(&SearchRequest { base_books: vec![2], ..relevance(vec![g.clone()]) }).unwrap();
    // tier 0: book 2 (base) first, then book 1; the variants after, book 2 first
    assert_eq!(ids(&r), vec![2, 0, 1, 3]);
    // no base set: tier, then catalog
    let r = index.search(&relevance(vec![g])).unwrap();
    assert_eq!(ids(&r), vec![0, 2, 1, 3]);
}

#[test]
fn single_word_tiers() {
    // mitzvot: the typed form, with a vav prefix, its ktiv male form
    let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let prefixed = "\u{05D5}\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
    let (_d, index) = build(
        IndexOptions::default(),
        &[(1, male), (1, prefixed), (1, typed), (1, &format!("{typed} {prefixed}")), (1, C)],
    );
    let g = GroupSpec::Word {
        word: typed.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
    };
    let r = index.search(&relevance(vec![g])).unwrap();
    assert_eq!(ids(&r), vec![3, 2, 1, 0]);
    assert_eq!(r.scores().unwrap(), &[1100.0, 1000.0, 100.0, 10.0]);

    // the cancellable collection keeps the doc ids too: same order, same scores
    let g = GroupSpec::Word {
        word: typed.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
    };
    let token = seforim_engine::search::searcher::CancelToken::new();
    let r = index.search_cancellable(&relevance(vec![g]), Some(token)).unwrap();
    assert_eq!(ids(&r), vec![3, 2, 1, 0]);
    assert_eq!(r.scores().unwrap(), &[1100.0, 1000.0, 100.0, 10.0]);

    // on an index without positions the tiers are the same
    let (_d2, flat) = build(
        IndexOptions { positions: false, keep_marks: false },
        &[(1, male), (1, prefixed), (1, typed)],
    );
    let g = GroupSpec::Word {
        word: typed.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
    };
    let r = flat.search(&relevance(vec![g])).unwrap();
    assert_eq!(ids(&r), vec![2, 1, 0]);
}

#[test]
fn relevance_params_default_and_changed() {
    assert_eq!(RelevanceParams::default().resolve().tiers, TIER_BOOSTS);
    let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let prefixed = "\u{05D5}\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
    let (_d, index) = build(
        IndexOptions::default(),
        &[(1, male), (1, prefixed), (1, typed), (1, &format!("{typed} {prefixed}")), (1, C)],
    );
    let g = || GroupSpec::Word {
        word: typed.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
    };
    // explicit defaults: identical to unset
    let unset = index.search(&relevance(vec![g()])).unwrap();
    let params = RelevanceParams {
        tier_boosts: Some(TIER_BOOSTS),
        fuzzy_exact: Some(FUZZY_BOOST_EXACT),
        fuzzy_exact_bm25: Some(FUZZY_BOOST_EXACT_REL),
        fuzzy_lexical: Some(FUZZY_BOOST_LEXICAL),
        fuzzy_edit: Some(FUZZY_BOOST_FUZZY),
        fuzzy_phrase: Some(FUZZY_BOOST_PHRASE),
        typed_phrase: None,
    };
    let same = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![g()]) }).unwrap();
    assert_eq!(ids(&same), ids(&unset));
    assert_eq!(same.scores(), unset.scores());
    // the spelling variant above the typed form
    let params = RelevanceParams { tier_boosts: Some([10.0, 100.0, 1000.0, 1.0]), ..Default::default() };
    let r = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![g()]) }).unwrap();
    assert_eq!(ids(&r), vec![0, 3, 1, 2]);
    assert_eq!(r.scores().unwrap(), &[1000.0, 110.0, 100.0, 10.0]);
    // through the JSON options
    let o: SearchOptions = serde_json::from_str(
        r#"{"terms":[{"text":"x"}],"order":"relevance","relevance_params":{"tier_boosts":[1,2,3,4],"fuzzy_lexical":5}}"#,
    )
    .unwrap();
    let b = o.to_request(false).unwrap().relevance_params.resolve();
    assert_eq!((b.tiers, b.fuzzy_lexical, b.fuzzy_exact), ([1.0, 2.0, 3.0, 4.0], 5.0, FUZZY_BOOST_EXACT));
}

#[test]
fn fuzzy_params_change_the_floors() {
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let near = "\u{05E9}\u{05DC}\u{05DD}";
    let (_d, index) = build(IndexOptions::default(), &[(1, near), (1, &format!("{shalom} {C}")), (1, C)]);
    let fuzzy = || GroupSpec::Fuzzy { word: shalom.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
    let r = index.search(&relevance(vec![fuzzy()])).unwrap();
    assert_eq!(ids(&r), vec![1, 0]);
    // the edit match above the exact word's floor + BM25
    let params = RelevanceParams { fuzzy_exact: Some(0.0), fuzzy_exact_bm25: Some(0.0), fuzzy_edit: Some(50.0), ..Default::default() };
    let r = index.search(&SearchRequest { relevance_params: params, ..relevance(vec![fuzzy()]) }).unwrap();
    assert_eq!(ids(&r), vec![0, 1]);
}

#[test]
fn ordered_phrase_is_tantivys_bm25() {
    let texts = [
        (1, format!("{A} {B} {C} {D} {E} {C}")), // once, long line
        (1, format!("{A} {B}")),                 // once, short line
        (1, format!("{A} {B} {C} {A} {B}")),     // twice
        (1, format!("{A} {C} {B}")),             // one word between
    ];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    for gap in [0u32, 1] {
        let mut req = relevance(vec![word(A), word(B)]);
        req.proximity = Some(ProximitySpec::Ordered { gaps: vec![gap] });
        let r = index.search(&req).unwrap();
        let expected = tantivy_phrase_scores(&index, &[A, B], gap);
        assert_eq!(r.scores().unwrap(), expected.as_slice(), "gap {gap}");
        if gap == 0 {
            assert_eq!(ids(&r), vec![2, 1, 0]);
        } else {
            assert_eq!(ids(&r).len(), 4);
        }
    }
    // per-pair `gaps` (span query) scores the same way
    let mut req = relevance(vec![word(A), word(B)]);
    req.gaps = Some(vec![0]);
    req.require_ordered = true;
    let r = index.search(&req).unwrap();
    assert_eq!(r.scores().unwrap(), tantivy_phrase_scores(&index, &[A, B], 0).as_slice());
}

#[test]
fn any_order_counts_words_plus_span_bonus() {
    let texts = [format!("{B} {C} {A}"), format!("{A} {B}"), format!("{B} {A}"), format!("{A} {C} {D} {E} {B}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let mut req = relevance(vec![word(A), word(B)]);
    req.proximity = Some(ProximitySpec::AnyOrder { distance: 2 });
    let r = index.search(&req).unwrap();
    // span 1 (ties in catalog order), then span 2; span 4 is outside the window
    assert_eq!(ids(&r), vec![1, 2, 0]);
    assert_eq!(r.scores().unwrap(), &[2.0 + 1.0 / 2.0, 2.0 + 1.0 / 2.0, 2.0 + 1.0 / 3.0]);
}

#[test]
fn words_anywhere_and_partial_count_the_words() {
    let texts = [format!("{A} {C}"), format!("{A} {B} {C}"), format!("{B} {D}"), format!("{C} {A} {B}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
    // all words, anywhere: every hit scores 2, catalog order
    let r = index.search(&relevance(vec![word(A), word(B)])).unwrap();
    assert_eq!(ids(&r), vec![1, 3]);
    assert_eq!(r.scores().unwrap(), &[2.0, 2.0]);
    // any word of three: the lines holding more words first
    let mut req = relevance(vec![word(A), word(B), word(D)]);
    req.min_groups = Some(1);
    let r = index.search(&req).unwrap();
    assert_eq!(ids(&r), vec![1, 2, 3, 0]);
    assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0, 1.0]);
}

#[test]
fn fuzzy_exact_floor_plus_bm25() {
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let near = "\u{05E9}\u{05DC}\u{05DD}"; // one deletion
    let (_d, index) = build(IndexOptions::default(), &[(1, near), (1, &format!("{shalom} {C}")), (1, C)]);
    let fuzzy = GroupSpec::Fuzzy { word: shalom.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
    let r = index.search(&relevance(vec![fuzzy])).unwrap();
    assert_eq!(ids(&r), vec![1, 0]);
    // tantivy's TermQuery BM25 for the exact word, as Otzaria's exact clause
    let searcher = index.searcher();
    let tq = tantivy::query::TermQuery::new(
        Term::from_field_text(index.fields().text, shalom),
        tantivy::schema::IndexRecordOption::WithFreqs,
    );
    let top = searcher.search(&tq, &tantivy::collector::TopDocs::with_limit(1).order_by_score()).unwrap();
    let s = r.scores().unwrap();
    assert_eq!(s[0], 1000.0 + top[0].0 + 1.0);
    assert_eq!(s[1], 1.0);

    // two fuzzy words, adjacent within one word: + 2000
    let texts = [format!("{shalom} {C} {D} {A}"), format!("{shalom} {C} {A}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d2, index) = build(IndexOptions::default(), &texts);
    let f = |w: &str| GroupSpec::Fuzzy { word: w.into(), distance: 1, ignore_quotes: true, exact_quotes: false };
    let r = index.search(&relevance(vec![f(shalom), f(A)])).unwrap();
    assert_eq!(ids(&r), vec![1, 0]);
    let s = r.scores().unwrap();
    assert!(s[0] > 4000.0 && s[0] - s[1] > 1999.0, "{s:?}");
}

#[test]
fn phrase_alternative_adds_only_to_its_own_hits() {
    let texts = [format!("{X} {Y}"), format!("{X} {A} {B}"), format!("{C} {A} {B}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    // main query a phrase: each alternative is a phrase BM25 too
    let mut req = relevance(vec![word(X), word(Y)]);
    req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
    req.phrase_alternatives = vec![vec![word(A), word(B)]];
    let r = index.search(&req).unwrap();
    let s = r.scores().unwrap().to_vec();
    let main = tantivy_phrase_scores(&index, &[X, Y], 0);
    let phrase = tantivy_phrase_scores(&index, &[A, B], 0);
    let by_id: std::collections::HashMap<u64, Score> = ids(&r).into_iter().zip(s).collect();
    assert_eq!(by_id[&0], main[0]);
    assert_eq!(by_id[&1], phrase[0]);
    assert_eq!(by_id[&2], phrase[1]);

    // main query words anywhere (paragraph scope): the alternative is a
    // word count; line 1 holds X but not the main query, so only the
    // alternative's 2 (the main query's part would have added 1)
    let mut req = relevance(vec![word(X), word(Y)]);
    req.phrase_alternatives = vec![vec![word(A), word(B)]];
    let r = index.search(&req).unwrap();
    assert_eq!(ids(&r), vec![0, 1, 2]);
    assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0]);
    // ... which needs no positions
    let (_d2, flat) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
    let r = flat.search(&req).unwrap();
    assert_eq!(r.scores().unwrap(), &[2.0, 2.0, 2.0]);
}

#[test]
fn unordered_gaps_score_as_any_order() {
    let texts = [format!("{A} {B}"), format!("{B} {A}"), format!("{B} {C} {A}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let mut req = relevance(vec![word(A), word(B)]);
    req.gaps = Some(vec![1]);
    req.require_ordered = false;
    let r = index.search(&req).unwrap();
    assert_eq!(ids(&r), vec![0, 1, 2]);
    assert_eq!(r.scores().unwrap(), &[2.5, 2.5, 2.0 + 1.0 / 3.0]);
}

#[test]
fn positions_needed_for_phrases_on_a_flat_index() {
    let texts = [format!("{B} {C}"), format!("{A} {B}"), format!("{A} {C} {B}")];
    let texts: Vec<(u64, &str)> = texts.iter().map(|t| (1, t.as_str())).collect();
    let (_d, flat) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
    let mut req = relevance(vec![word(A), word(B)]);
    req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
    // no error: catalog order, no scores, and the notice
    let r = flat.search(&req).unwrap();
    assert_eq!(r.hits.iter().map(|h| h.position).collect::<Vec<_>>(), vec![1, 2]);
    assert!(r.scores().is_none());
    assert_eq!(r.notices(), &[NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string()]);
    // the same query in catalog order: no notice
    req.order = ResultsOrder::Catalog;
    let r = flat.search(&req).unwrap();
    assert_eq!(r.hits.len(), 2);
    assert!(r.notices().is_empty());
    // a shape that needs no positions keeps its relevance order, no notice
    let req = relevance(vec![word(A), word(B)]);
    let r = flat.search(&req).unwrap();
    assert!(r.scores().is_some());
    assert!(r.notices().is_empty());
    // with positions the phrase is scored, no notice
    let (_d2, index) = build(IndexOptions::default(), &texts);
    let mut req = relevance(vec![word(A), word(B)]);
    req.proximity = Some(ProximitySpec::Ordered { gaps: vec![0] });
    let r = index.search(&req).unwrap();
    assert!(r.scores().is_some());
    assert!(r.notices().is_empty());
}

#[test]
fn options_json() {
    let o: SearchOptions =
        serde_json::from_str(r#"{"terms":[{"text":"x"}],"order":"relevance","book_generations":[[5,1],[6,0]]}"#).unwrap();
    assert_eq!(o.order, ResultsOrder::Relevance);
    assert_eq!(o.book_generations, vec![(5, 1), (6, 0)]);
    let r = o.to_request(false).unwrap();
    assert_eq!((r.order, r.book_generations.len()), (ResultsOrder::Relevance, 2));
    let o: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"x"}],"order":"catalogue"}"#).unwrap();
    assert_eq!(o.order, ResultsOrder::Catalog);
    let o: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"x"}]}"#).unwrap();
    assert_eq!(o.order, ResultsOrder::Catalog);
}

/// Any order scores the words plus 1 / (tightest span + 1), the span over
/// windows where every word takes its own position (a repeated word needs
/// its own occurrence).
#[test]
fn tightest_span_takes_distinct_positions() {
    // a line of filler words with the given words at the given positions
    let at = |words: &[(&str, &[u32])], len: u32| -> String {
        (0..len).map(|p| words.iter().find(|(_, ps)| ps.contains(&p)).map_or(X, |(w, _)| *w)).collect::<Vec<_>>().join(" ")
    };
    let score = |text: &str, groups: &[&str]| -> Option<Score> {
        let (_d, index) = build(IndexOptions::default(), &[(1, text)]);
        let mut req = relevance(groups.iter().map(|w| word(w)).collect());
        req.proximity = Some(ProximitySpec::AnyOrder { distance: 40 });
        index.search(&req).unwrap().scores().and_then(|s| s.first().copied())
    };
    // A at 1 and 9, B at 4 and 10: span 1
    assert_eq!(score(&at(&[(A, &[1, 9]), (B, &[4, 10])], 12), &[A, B]), Some(2.0 + 1.0 / 2.0));
    // A twice, the line has one A: no window
    assert_eq!(score(&at(&[(A, &[5])], 8), &[A, A]), None);
    // A at 2 and 3 for the pair, C at 7: span 5
    assert_eq!(score(&at(&[(A, &[2, 3]), (C, &[7])], 9), &[A, A, C]), Some(3.0 + 1.0 / 6.0));
    // A at 0 and 20, B at 21, C at 3 and 19: span 2
    assert_eq!(score(&at(&[(A, &[0, 20]), (B, &[21]), (C, &[3, 19])], 23), &[A, B, C]), Some(3.0 + 1.0 / 3.0));
}

/// The any-order span bonus on random lines equals a brute-force tightest
/// span (one distinct position per word, every choice tried), for distinct
/// words (each word its own positions) and a repeated word alike.
#[test]
fn tightest_span_matches_brute_force() {
    fn brute(slots: &[Vec<u32>], at: usize, used: &mut Vec<u32>) -> Option<u32> {
        if at == slots.len() {
            return Some(used.iter().max().unwrap() - used.iter().min().unwrap());
        }
        let mut best: Option<u32> = None;
        for &p in &slots[at] {
            if used.contains(&p) {
                continue;
            }
            used.push(p);
            if let Some(s) = brute(slots, at + 1, used) {
                best = Some(best.map_or(s, |b| b.min(s)));
            }
            used.pop();
        }
        best
    }
    let mut seed = 11u64;
    let mut next = move |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let vocab = [A, B, C, X];
    let mut lines = Vec::new();
    for _ in 0..200 {
        let len = 3 + next(14);
        let words: Vec<&str> = (0..len).map(|_| vocab[next(4) as usize]).collect();
        lines.push(words);
    }
    let texts: Vec<(u64, String)> = lines.iter().map(|w| (1, w.join(" "))).collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    for groups in [vec![A, B], vec![A, B, C], vec![A, A, B], vec![A, B, A, C]] {
        let mut req = relevance(groups.iter().map(|w| word(w)).collect());
        req.proximity = Some(ProximitySpec::AnyOrder { distance: 40 });
        let r = index.search(&req).unwrap();
        let scores = r.scores().unwrap();
        let mut checked = 0;
        for (hit, score) in r.hits.iter().zip(scores) {
            let words = &lines[(hit.line_id - 100) as usize];
            let slots: Vec<Vec<u32>> = groups
                .iter()
                .map(|g| (0..words.len() as u32).filter(|&p| words[p as usize] == *g).collect())
                .collect();
            let span = brute(&slots, 0, &mut Vec::new()).expect("a hit has a window");
            let want = groups.len() as Score + 1.0 / (1.0 + span as Score);
            assert!((score - want).abs() < 1e-6, "{groups:?} {words:?}: {score} vs {want}");
            checked += 1;
        }
        assert!(checked > 20, "{groups:?}: {checked}");
    }
}

/// A streamed relevance or generation order search (positions index, the
/// first places sorted at once, the rest when read; many hits scored in
/// parallel ranges, over 32K hits: the keys and first places on the search
/// pool) returns the same hits in the same order, with the same
/// scores, as the collected search's full sort.
#[test]
fn streamed_orders_equal_the_full_sort() {
    let typed = "\u{05DE}\u{05E6}\u{05D5}\u{05EA}";
    let male = "\u{05DE}\u{05E6}\u{05D5}\u{05D5}\u{05EA}";
    let texts: Vec<(u64, String)> = (0..70_000u64)
        .map(|i| {
            let w = if i % 3 == 0 { male } else { typed };
            let text = match i % 5 {
                0 => format!("{w} {A} {w}"),
                1 => format!("{A} {B} {C} {w}"),
                2 => format!("{w}"),
                3 => format!("{B} {w} {C} {D} {E} {w} {A}"),
                _ => format!("{X} {Y}"),
            };
            (i % 37, text)
        })
        .collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    let g = GroupSpec::Word { word: typed.into(), options: WalkOptionsSpec { ktiv_male_haser: true, ..Default::default() } };
    let generations: Vec<(u64, u32)> = (0..37u64).filter(|b| b % 4 != 0).map(|b| (b, ((b * 7) % 5) as u32)).collect();
    for request in [
        SearchRequest { base_books: vec![3, 8], ..relevance(vec![g.clone()]) },
        relevance(vec![word(A), g.clone()]),
        SearchRequest { groups: vec![g.clone()], order: ResultsOrder::Generation, book_generations: generations.clone(), ..Default::default() },
    ] {
        let full = index.search(&request).unwrap();
        let mut streamed = index.search_streaming(&request, None).unwrap();
        streamed.pull(usize::MAX, None).unwrap();
        assert!(full.hits.len() > 33_000, "{}", full.hits.len());
        assert_eq!(ids(&streamed), ids(&full), "{:?}", request.order);
        assert_eq!(streamed.scores(), full.scores(), "{:?}", request.order);
    }
}

/// A segment of over 256K docs is collected in doc ranges on the search
/// pool: every hit comes back once, in the right order.
#[test]
fn large_segment_collected_in_ranges() {
    let texts: Vec<(u64, String)> =
        (0..300_000u64).map(|i| (i % 50, if i % 3 == 0 { format!("{A} {B}") } else { format!("{B} {C}") })).collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    let r = index.search(&relevance(vec![word(A)])).unwrap();
    let mut got = ids(&r);
    assert_eq!(got.len(), 100_000);
    got.sort_unstable();
    assert_eq!(got, (0..300_000u64).step_by(3).collect::<Vec<_>>());
    // one tier: catalog order
    assert_eq!(ids(&r)[..3], [0, 3, 6]);
}

/// Searches whose scorers are built on several search-pool jobs at once (a
/// 300K-doc segment collected in doc ranges, same-section pass 1 per word and
/// range) over a capped fuzzy word whose dictionary walk is itself split on
/// the pool (over 200K terms): they finish, alone and two at a time, with
/// the same hits each round. The capped term set is one per search: a job
/// must never wait on a sibling job's walk from the thread that runs it.
#[test]
fn parallel_scorers_share_one_capped_walk() {
    let letters: Vec<char> = ('\u{05D0}'..='\u{05EA}').filter(|c| !"\u{05DA}\u{05DD}\u{05DF}\u{05E3}\u{05E5}".contains(*c)).collect();
    assert_eq!(letters.len(), 22);
    let word = |i: u64| (0..5u32).map(|k| letters[((i / 22u64.pow(k)) % 22) as usize]).collect::<String>();
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks: false }).unwrap();
    for (from, to) in [(0u64, 300_000u64), (300_000, 360_000)] {
        let mut w = index.writer(200_000_000, 1).unwrap();
        for i in from..to {
            let text = format!("{} {}", word(i), if i % 2 == 0 { A } else { B });
            w.add(&LineDoc { line_id: i, position: i, book_id: i % 50, text, scope_key: Some(i / 10), no_cross: false, extra: Vec::new() })
                .unwrap();
        }
        w.commit(None).unwrap();
    }
    let index = std::sync::Arc::new(index);
    let fuzzy = || GroupSpec::Fuzzy { word: word(7), distance: 2, ignore_quotes: true, exact_quotes: false };
    let requests = vec![
        relevance(vec![fuzzy()]),
        SearchRequest { groups: vec![fuzzy(), word_group(A)], same_section: true, ..Default::default() },
        SearchRequest { groups: vec![fuzzy()], ..Default::default() },
    ];
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = {
        let index = index.clone();
        std::thread::spawn(move || {
            let run = |r: &SearchRequest| index.search(r).unwrap().hits.iter().map(|h| h.line_id).collect::<Vec<u64>>();
            let first: Vec<Vec<u64>> = requests.iter().map(run).collect();
            for round in 0..20 {
                // two searches at once, then each alone
                let (a, b) = std::thread::scope(|s| {
                    let a = s.spawn(|| run(&requests[round % 3]));
                    let b = s.spawn(|| run(&requests[(round + 1) % 3]));
                    (a.join().unwrap(), b.join().unwrap())
                });
                assert_eq!(a, first[round % 3], "round {round}");
                assert_eq!(b, first[(round + 1) % 3], "round {round}");
            }
            tx.send(first.iter().map(Vec::len).collect::<Vec<_>>()).unwrap();
        })
    };
    match rx.recv_timeout(std::time::Duration::from_secs(300)) {
        Ok(lens) => {
            assert!(lens.iter().all(|&n| n > 1_000), "{lens:?}");
            worker.join().unwrap();
        }
        Err(e) => {
            if worker.is_finished() {
                worker.join().unwrap();
            }
            panic!("the searches did not finish: {e:?} (a hang)");
        }
    }
}

fn word_group(w: &str) -> GroupSpec {
    word(w)
}

/// In-line hits and cross-line pairs mixed, past the first places: a
/// streamed generation or relevance order hands out every hit once, the same
/// ones as the collected search's sort (the order keys end with the hit's
/// index, so no two tie even where two hits share a catalog position; on an
/// index with positions a line found in-line is not also a cross-line pair).
#[test]
fn streamed_orders_keep_ties_once() {
    // book (k % 7): line 2k "C A" + line 2k+1 "B C": the phrase A B across;
    // or line 2k "A B A": in-line (the in-line hit wins over the pair)
    let texts: Vec<(u64, String)> = (0..8_000u64)
        .map(|i| {
            let text = match (i % 2, i / 2 % 2) {
                (0, 0) => format!("{C} {A}"),
                (0, _) => format!("{A} {B} {A}"),
                _ => format!("{B} {C}"),
            };
            (i / 2 % 7, text)
        })
        .collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    let phrase = || -> Vec<GroupSpec> { vec![word(A), word(B)] };
    let ordered = Some(ProximitySpec::Ordered { gaps: vec![0] });
    let generations: Vec<(u64, u32)> = (0..7u64).map(|b| (b, (b % 3) as u32)).collect();
    for request in [
        SearchRequest {
            groups: phrase(),
            proximity: ordered.clone(),
            cross_line: true,
            order: ResultsOrder::Generation,
            book_generations: generations.clone(),
            ..Default::default()
        },
        SearchRequest { proximity: ordered.clone(), cross_line: true, ..relevance(phrase()) },
    ] {
        let full = index.search(&request).unwrap();
        let mut streamed = index.search_streaming(&request, None).unwrap();
        streamed.pull(usize::MAX, None).unwrap();
        let pairs = |r: &seforim_engine::SearchResult| {
            let mut p: Vec<(u64, Option<u64>)> = r.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect();
            let n = p.len();
            p.sort_unstable();
            p.dedup();
            assert_eq!(p.len(), n, "{:?}: a hit twice", request.order);
            p
        };
        let (s, f) = (pairs(&streamed), pairs(&full));
        let across = s.iter().filter(|p| p.1.is_some()).count();
        assert!(across > 1_500 && s.len() - across > 1_500, "{:?} {} hits, {across} across", request.order, s.len());
        assert_eq!(s, f, "{:?}", request.order);
    }
}

/// After its first batch a streamed search waits for the host to ask for
/// more than it holds: while the host prepares its first page nothing else
/// is produced; the next ask gets the rest.
#[test]
fn stream_waits_after_its_first_batch() {
    let texts: Vec<(u64, String)> = (0..20_000u64).map(|i| (i % 7, format!("{A} {B}"))).collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    for request in [SearchRequest { groups: vec![word(A)], ..Default::default() }, relevance(vec![word(A)])] {
        let mut s = index.search_streaming(&request, None).unwrap();
        let first = s.hits.len();
        assert!(first > 0 && first < 20_000, "{first}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        // only what already arrived: nothing past the first batch
        assert!(!s.pull(1, None).unwrap());
        assert_eq!(s.hits.len(), first, "{:?}", request.order);
        assert!(s.pull(usize::MAX, None).unwrap());
        assert_eq!(s.hits.len(), 20_000, "{:?}", request.order);
    }
}

/// The producer pauses once the host holds the hits it asked for, not after the first batch that
/// falls short of them: a page's first request stops it at the chunk that fills it, with or without
/// a decision per chunk (1 line in 8 passes the distance), and the next request goes on.
#[test]
fn stream_pauses_when_the_asked_hits_are_in() {
    let texts: Vec<(u64, String)> = (0..20_000u64)
        .map(|i| (i % 7, if i % 8 == 0 { format!("{A} {B}") } else { format!("{A} {C} {D} {B}") }))
        .collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    let plain = SearchRequest { groups: vec![word(A)], ..Default::default() };
    let near = SearchRequest { groups: vec![word(A), word(B)], max_word_distance: Some(0), ..Default::default() };
    // the hits held after each request: parts of 64, 128, 256 and the rest of 1024; or chunks of
    // 1024 and 2048 candidates, an eighth of them hits
    for (request, first, held, all) in [(plain, 64, [448, 1024], 20_000), (near, 128, [384, 2_500], 2_500)] {
        let mut s = index.search_streaming(&request, None).unwrap();
        assert_eq!(s.hits.len(), first);
        s.pull(256, None).unwrap();
        assert_eq!(s.hits.len(), held[0]);
        std::thread::sleep(std::time::Duration::from_millis(300));
        // nothing arrived since: the producer waits, however often the host reads the page it holds
        for _ in 0..3 {
            assert!(!s.pull(1, None).unwrap());
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!s.pull(1, None).unwrap());
        assert_eq!(s.hits.len(), held[0]);
        if held[1] < all {
            s.pull(1000, None).unwrap();
            assert_eq!(s.hits.len(), held[1]);
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(!s.pull(1, None).unwrap());
            assert_eq!(s.hits.len(), held[1]);
        }
        assert!(s.pull(usize::MAX, None).unwrap());
        assert_eq!(s.hits.len(), all);
    }
}

/// Any-order words and words anywhere in relevance order, streamed: the
/// first places come from a bounded scan of the first hits (the best score
/// is adjacency, or every word), the rest are scored when read. The same
/// hits and scores as the full sort: with many best-scoring hits (the scan
/// finds the first page), with too few (the whole sort), and with base books
/// (their hits first).
#[test]
fn bounded_relevance_first_places_equal_the_full_sort() {
    let texts: Vec<(u64, String)> = (0..40_000u64)
        .map(|i| {
            let text = match i % 7 {
                0 => format!("{A} {B} {C}"),
                1 => format!("{B} {C} {A}"),
                2 => format!("{A} {C} {D} {B}"),
                3 => format!("{B} {A}"),
                4 => format!("{C} {D}"),
                5 => format!("{A} {C} {B} {A}"),
                _ => format!("{B} {C} {D} {E} {A}"),
            };
            (i % 23, text)
        })
        .collect();
    // few adjacent pairs: only every 100th line holds one (any order: the
    // scan gives up, every hit is scored)
    let sparse: Vec<(u64, String)> = (0..40_000u64)
        .map(|i| (i % 23, if i % 100 == 0 { format!("{A} {B}") } else { format!("{A} {C} {D} {B}") }))
        .collect();
    let mut any_order = relevance(vec![word(A), word(B)]);
    any_order.proximity = Some(ProximitySpec::AnyOrder { distance: 40 });
    // words anywhere in the line (the count shape)
    let anywhere = relevance(vec![word(A), word(B)]);
    for texts in [texts, sparse] {
        let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
        for any in [any_order.clone(), anywhere.clone()] {
            // no base book, two, one (the sparse lines: fewer base hits at
            // the bound than a page, the base group is scored whole)
            for request in [any.clone(), SearchRequest { base_books: vec![3, 8], ..any.clone() }, SearchRequest { base_books: vec![22], ..any.clone() }] {
                // the reference: every hit scored (the bounded scan turned off;
                // the other tests' searches give the same results either way)
                index.set_search_paths(SearchPaths { bounded_scan: false, ..Default::default() });
                let reference = index.search(&request).unwrap();
                index.set_search_paths(SearchPaths::default());
                let full = index.search(&request).unwrap();
                assert!(full.hits.len() > 20_000, "{}", full.hits.len());
                assert_eq!(ids(&full), ids(&reference));
                assert_eq!(full.scores(), reference.scores());
                let mut streamed = index.search_streaming(&request, None).unwrap();
                let first = streamed.hits.len();
                assert_eq!(ids(&streamed), ids(&full)[..first], "first page");
                assert_eq!(streamed.scores().unwrap(), &full.scores().unwrap()[..first], "first page scores");
                streamed.pull(usize::MAX, None).unwrap();
                assert_eq!(ids(&streamed), ids(&full));
                assert_eq!(streamed.scores(), full.scores());
            }
        }
    }
}

/// BM25 scores of many hits (scored in ranges on the search pool) equal the
/// scores of the same lines searched alone in a narrow position range
/// (scored on one thread), in catalog order and best score first.
#[test]
fn many_bm25_scores_equal_narrow_ones() {
    let texts: Vec<(u64, String)> = (0..60_000u64)
        .map(|i| {
            let text = match i % 5 {
                0 => format!("{A} {B} {A}"),
                1 => format!("{B} {C} {A} {D} {E}"),
                2 => format!("{A}"),
                3 => format!("{C} {A} {A} {A} {B} {D}"),
                _ => format!("{D} {E}"),
            };
            (i % 41, text)
        })
        .collect();
    let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
    let all = SearchRequest { groups: vec![word(A)], with_scores: true, ..Default::default() };
    let wide = index.search(&all).unwrap();
    assert!(wide.hits.len() > 40_000, "{}", wide.hits.len());
    let narrow = index.search(&SearchRequest { position_ranges: Some(vec![(1000, 1999)]), ..all.clone() }).unwrap();
    assert_eq!(narrow.hits.len(), 800);
    let by_line: std::collections::HashMap<u64, f32> =
        wide.hits.iter().zip(wide.scores().unwrap()).map(|(h, &s)| (h.line_id, s)).collect();
    for (h, s) in narrow.hits.iter().zip(narrow.scores().unwrap()) {
        assert_eq!(by_line[&h.line_id], *s, "line {}", h.line_id);
    }
    // the combined search's `otzaria_ranking`: words counted once, and the exact phrase scored
    // as Otzaria's phrase query (A then A twice in a row in the `3` lines), in ranges too
    let phrase = SearchRequest {
        groups: vec![word(A), word(A)],
        gaps: Some(vec![0]),
        require_ordered: true,
        with_scores: true,
        term_freq_one: true,
        ..Default::default()
    };
    for all in [SearchRequest { term_freq_one: true, ..all.clone() }, phrase] {
        let wide = index.search(&all).unwrap();
        assert!(wide.hits.len() > 10_000, "{}", wide.hits.len());
        let narrow = index.search(&SearchRequest { position_ranges: Some(vec![(1000, 1999)]), ..all.clone() }).unwrap();
        assert!(!narrow.hits.is_empty());
        let by_line: std::collections::HashMap<u64, f32> =
            wide.hits.iter().zip(wide.scores().unwrap()).map(|(h, &s)| (h.line_id, s)).collect();
        for (h, s) in narrow.hits.iter().zip(narrow.scores().unwrap()) {
            assert_eq!(by_line[&h.line_id], *s, "line {}", h.line_id);
        }
    }
}

/// `with_scores`: a line only a phrase alternative finds scores the main
/// query's words it holds, also when the main words share no line (their AND
/// stops before it walks the later ones), whatever their order.
#[test]
fn with_scores_counts_the_main_words_in_a_phrase_hit() {
    let texts = [(1, format!("{B} {D}")), (1, format!("{A} {X}"))];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    for positions in [true, false] {
        let (_d, index) = build(IndexOptions { positions, keep_marks: false }, &texts);
        let alone = index.search(&SearchRequest { groups: vec![word(A)], with_scores: true, ..Default::default() }).unwrap();
        let want = alone.scores().unwrap()[0];
        assert!(want > 0.0);
        for order in [[A, B, D], [A, D, B], [B, A, D], [B, D, A], [D, A, B], [D, B, A]] {
            let r = index
                .search(&SearchRequest {
                    groups: order.map(word).to_vec(),
                    phrase_alternatives: vec![vec![word(A), word(X)]],
                    with_scores: true,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(ids(&r), vec![1], "positions={positions}");
            assert_eq!(r.scores().unwrap(), &[want][..], "positions={positions}");
        }
    }
}

/// A word's document frequency counts the whole index: the scores of two
/// segments equal one segment's, also when the second one's lines stop the
/// AND before it walks the last word (a form only that segment holds).
#[test]
fn scores_do_not_depend_on_the_segments() {
    let texts = [format!("{A} {B} {D}\u{05D1}"), format!("{B} {D}\u{05D2}"), A.to_string()];
    for positions in [true, false] {
        for order in [ResultsOrder::Relevance, ResultsOrder::Catalog] {
            let scores = |segments: usize| {
                let dir = tempfile::tempdir().unwrap();
                let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
                let mut w = index.writer(50_000_000, 1).unwrap();
                for (i, text) in texts.iter().enumerate() {
                    let i = i as u64;
                    w.add(&LineDoc { line_id: 100 + i, position: i, book_id: 1, text: text.clone(), scope_key: None, no_cross: false, extra: Vec::new() })
                        .unwrap();
                    if i == 0 && segments == 2 {
                        w.commit(None).unwrap();
                    }
                }
                w.commit(None).unwrap();
                assert_eq!(index.searcher().segment_readers().len(), segments);
                let r = index
                    .search(&SearchRequest {
                        groups: vec![word(A), word(B), GroupSpec::Wildcard { pattern: format!("{D}*"), ignore_quotes: false }],
                        order,
                        with_scores: order == ResultsOrder::Catalog,
                        ..Default::default()
                    })
                    .unwrap();
                assert_eq!(ids(&r), vec![0]);
                r.scores().unwrap().to_vec()
            };
            assert_eq!(scores(2), scores(1), "positions={positions} {order:?}");
        }
    }
}

/// NE-014: `typed_phrase` adds its bonus to a line holding the typed words
/// adjacent, in order, as typed; the hits stay the same and other lines keep
/// their scores. Off (default): no bonus.
#[test]
fn typed_phrase_bonus_for_adjacent_typed_words() {
    let texts = [(1, format!("{A} {X} {B} {A}")), (1, format!("{A} {B}")), (1, format!("{B} {A}"))];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let req = |typed_phrase| SearchRequest {
        relevance_params: RelevanceParams { typed_phrase, ..Default::default() },
        ..relevance(vec![word(A), word(B)])
    };
    let off = index.search(&req(None)).unwrap();
    let on = index.search(&req(Some(100_000.0))).unwrap();
    let by_id = |r: &seforim_engine::SearchResult| {
        let mut v: Vec<(u64, Score)> = r.hits.iter().map(|h| h.line_id - 100).zip(r.scores().unwrap().iter().copied()).collect();
        v.sort_by_key(|x| x.0);
        v
    };
    let (a, b) = (by_id(&off), by_id(&on));
    assert_eq!(a.iter().map(|x| x.0).collect::<Vec<_>>(), b.iter().map(|x| x.0).collect::<Vec<_>>());
    assert_eq!(ids(&on)[0], 1, "the adjacent line first");
    assert!((b[1].1 - a[1].1 - 100_000.0).abs() < 1.0, "{a:?} {b:?}");
    assert_eq!((a[0].1, a[2].1), (b[0].1, b[2].1), "the other lines keep their scores");
    // an index without positions has no adjacency to read: no bonus
    let (_d2, flat) = build(IndexOptions { positions: false, keep_marks: false }, &texts);
    let flat_off = flat.search(&req(None)).unwrap();
    let flat_on = flat.search(&req(Some(100_000.0))).unwrap();
    assert_eq!(flat_off.scores(), flat_on.scores());
}

/// `bm25_relevance` (old name `otzaria_relevance`): Otzaria 7.6.2's ranking. One plain word: its BM25
/// with the frequency not counted (shorter lines first, equal lengths in
/// catalog order), no tiers, no base-books-first rule; several words
/// anywhere in the line score alike (catalog order). Off: as before.
#[test]
fn otzaria_relevance_ranks_as_otzaria() {
    let texts = [
        (1, format!("{A} {X} {Y} {X} {B}")), // 0: long
        (2, format!("{A} {A} {B}")),         // 1: base book, the word twice
        (1, format!("{A} {B}")),             // 2: short
        (1, format!("{A} {X} {B}")),         // 3: as long as 1
    ];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let req = |groups: Vec<GroupSpec>, bm25: bool| SearchRequest {
        base_books: vec![2],
        bm25_relevance: bm25,
        ..relevance(groups)
    };
    // before: one tier for the typed word, the base book first
    assert_eq!(ids(&index.search(&req(vec![word(A)], false)).unwrap()), vec![1, 0, 2, 3]);
    assert_eq!(ids(&index.search(&req(vec![word(A)], true)).unwrap()), vec![2, 1, 3, 0]);
    let r = index.search(&req(vec![word(A)], true)).unwrap();
    let s = r.scores().unwrap();
    assert_eq!(s[1], s[2], "the word twice scores as once");
    // words anywhere in the line: catalog order, no base book first
    assert_eq!(ids(&index.search(&req(vec![word(A), word(B)], false)).unwrap()), vec![1, 0, 2, 3]);
    assert_eq!(ids(&index.search(&req(vec![word(A), word(B)], true)).unwrap()), vec![0, 1, 2, 3]);
    // through the options
    let o = SearchOptions { order: ResultsOrder::Relevance, bm25_relevance: true, ..ftslib_query_syntax::opts_plain(A) };
    assert!(o.to_request(false).unwrap().bm25_relevance);
}

/// Orders made of whole groups of books stream group by group from the scorer, with no
/// collect: a generation order (one group per generation, the books with none last) and a
/// relevance order whose hits all score alike (one word, one tier: the base books, then the
/// others). The same hits, order and scores as the full sort (the references: the catalog
/// hits sorted here by generation then position; relevance with the scan ahead turned off),
/// for books in runs (no range overlaps: no per-hit book check) and interleaved (every group's
/// ranges overlap), with a book filter, a resume bound, and more generations than stream by
/// groups (then collected and sorted).
#[test]
fn group_orders_equal_the_full_sort() {
    let line = |i: u64| match i % 4 {
        0 => format!("{A} {B}"),
        1 => format!("{C} {A} {D}"),
        2 => format!("{B} {C}"),
        _ => format!("{A}"),
    };
    let runs: Vec<(u64, String)> = (0..30_000u64).map(|i| (i / 400, line(i))).collect();
    let interleaved: Vec<(u64, String)> = (0..30_000u64).map(|i| (i % 23, line(i))).collect();
    for texts in [runs, interleaved] {
        let refs: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let (_d, index) = build(IndexOptions { positions: true, keep_marks: false }, &refs);
        let catalog = index.search(&SearchRequest { groups: vec![word(A)], ..Default::default() }).unwrap();
        assert!(catalog.hits.len() > 20_000, "{}", catalog.hits.len());
        // a few generations (book 5 and every 4th book have none), and one per book
        let few: Vec<(u64, u32)> = (0..80u64).filter(|b| b % 4 != 1 && *b != 5).map(|b| (b, ((b * 7) % 5) as u32)).collect();
        let many: Vec<(u64, u32)> = (0..80u64).map(|b| (b, (80 - b) as u32)).collect();
        for generations in [few, many] {
            let rank: std::collections::HashMap<u64, u32> = generations.iter().copied().collect();
            let books: Vec<u64> = (0..80u64).filter(|b| b % 3 != 0).collect();
            for (filter, after) in [(None, None), (Some(books.clone()), None), (None, Some(9_000u64)), (Some(books), Some(9_000))] {
                let mut expected: Vec<&seforim_engine::PlacedHit> = catalog
                    .hits
                    .iter()
                    .filter(|h| filter.as_ref().is_none_or(|f| f.contains(&h.book_id)) && after.is_none_or(|a| h.position > a))
                    .collect();
                expected.sort_by_key(|h| (rank.get(&h.book_id).map_or(u64::MAX, |&g| u64::from(g)), h.position));
                let expected: Vec<u64> = expected.iter().map(|h| h.line_id - 100).collect();
                let request = SearchRequest {
                    groups: vec![word(A)],
                    order: ResultsOrder::Generation,
                    book_generations: generations.clone(),
                    books: filter.clone(),
                    after_position: after,
                    ..Default::default()
                };
                let full = index.search(&request).unwrap();
                assert_eq!(ids(&full), expected, "generation, filter {:?}, after {after:?}", filter.is_some());
                let mut streamed = index.search_streaming(&request, None).unwrap();
                let first = streamed.hits.len();
                assert!(first < expected.len(), "{first}");
                assert_eq!(ids(&streamed), expected[..first]);
                streamed.pull(usize::MAX, None).unwrap();
                assert_eq!(ids(&streamed), expected);
            }
        }
        for request in [
            relevance(vec![word(A)]),
            SearchRequest { base_books: vec![3, 8, 40], ..relevance(vec![word(A)]) },
            SearchRequest { base_books: vec![2], books: Some(vec![1, 2, 4, 7, 60]), ..relevance(vec![word(A)]) },
        ] {
            index.set_search_paths(SearchPaths { bounded_scan: false, ..Default::default() });
            let reference = index.search(&request).unwrap();
            index.set_search_paths(SearchPaths::default());
            assert!(reference.scores().unwrap().iter().all(|&s| s == TIER_BOOSTS[0]));
            let full = index.search(&request).unwrap();
            assert_eq!(ids(&full), ids(&reference));
            assert_eq!(full.scores(), reference.scores());
            let mut streamed = index.search_streaming(&request, None).unwrap();
            let first = streamed.hits.len();
            assert_eq!(ids(&streamed), ids(&reference)[..first], "first page");
            streamed.pull(usize::MAX, None).unwrap();
            assert_eq!(ids(&streamed), ids(&reference));
            assert_eq!(streamed.scores(), reference.scores());
        }
    }
}

/// `bm25_relevance` with an expanded word (issue #52): Otzaria 7.6.2 scores only an exact word
/// by its BM25 alone; a word its walk options expand (grammar prefixes, ktiv male / haser) takes
/// the advanced tiers 1000 / 100 / 10 / 1: the typed form first, then the form with a prefix,
/// then the other spelling. Lines: 1 shlchn (haser), 2 ha-shulchan, 3 shulchan, 4 shulchan gadol.
#[test]
fn otzaria_relevance_tiers_an_expanded_word() {
    const SHULCHAN: &str = "\u{05E9}\u{05D5}\u{05DC}\u{05D7}\u{05DF}";
    const SHLCHN: &str = "\u{05E9}\u{05DC}\u{05D7}\u{05DF}";
    const GADOL: &str = "\u{05D2}\u{05D3}\u{05D5}\u{05DC}";
    let texts = [
        (1, SHLCHN.to_string()),
        (1, format!("\u{05D4}{SHULCHAN}")),
        (1, SHULCHAN.to_string()),
        (1, format!("{SHULCHAN} {GADOL}")),
    ];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let expanded = GroupSpec::Word {
        word: SHULCHAN.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ktiv_male_haser: true, ..Default::default() },
    };
    let req = |g: GroupSpec| SearchRequest { bm25_relevance: true, ..relevance(vec![g]) };
    assert_eq!(ids(&index.search(&req(expanded.clone())).unwrap()), vec![2, 3, 1, 0]);
    // the same with the flag off (the default tiers, base books first: none here)
    assert_eq!(
        ids(&index.search(&SearchRequest { bm25_relevance: false, ..req(expanded) }).unwrap()),
        vec![2, 3, 1, 0]
    );
    // an alternative expands the slot too: the tiers, as with the flag off
    let alt = GroupSpec::Any { alternatives: vec![word(SHULCHAN), word(SHLCHN)] };
    let on = ids(&index.search(&req(alt.clone())).unwrap());
    assert_eq!(on.len(), 3);
    assert_eq!(on, ids(&index.search(&SearchRequest { bm25_relevance: false, ..req(alt) }).unwrap()));
    // the exact word alone: its BM25 only (shorter line first), as before
    assert_eq!(ids(&index.search(&req(word(SHULCHAN))).unwrap()), vec![2, 3]);
}

/// `typed_phrase` in an adjacent phrase (issue #52): with a word expanded (grammar prefixes) not
/// every hit holds the words as typed, so the bonus applies; with no word expanded every hit
/// holds them and there is nothing to add. Lines: 1 u-beit ha-mikdash, 2 beit ha-mikdash.
#[test]
fn typed_phrase_in_an_adjacent_phrase_with_expanded_words() {
    let texts = [(1, format!("\u{05D5}{A} {B}")), (1, format!("{A} {B}"))];
    let texts: Vec<(u64, &str)> = texts.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let (_d, index) = build(IndexOptions::default(), &texts);
    let prefixed = |w: &str| GroupSpec::Word {
        word: w.into(),
        options: WalkOptionsSpec { grammar_prefixes: true, ..Default::default() },
    };
    let req = |groups: Vec<GroupSpec>, typed_phrase: Option<Score>| SearchRequest {
        gaps: Some(vec![0]),
        require_ordered: true,
        relevance_params: RelevanceParams { typed_phrase, ..Default::default() },
        ..relevance(groups)
    };
    let on = index.search(&req(vec![prefixed(A), prefixed(B)], Some(100_000.0))).unwrap();
    assert_eq!(ids(&on), vec![1, 0]);
    let off = index.search(&req(vec![prefixed(A), prefixed(B)], None)).unwrap();
    let (s_on, s_off) = (on.scores().unwrap(), off.scores().unwrap());
    assert!(s_on[0] >= 100_000.0 && s_on[1] < 100_000.0, "{s_on:?}");
    assert_eq!(ids(&off).len(), 2);
    assert!(s_off.iter().all(|s| *s < 100_000.0), "{s_off:?}");
    // no word expanded: only the line as typed matches, no bonus
    let exact = index.search(&req(vec![word(A), word(B)], Some(100_000.0))).unwrap();
    assert_eq!(ids(&exact), vec![1]);
    assert!(exact.scores().unwrap()[0] < 100_000.0);
}

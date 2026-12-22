//! The tests of `seforim_engine::search::find_in_text`: the library search's
//! request on texts with no index, equal to the indexed search on the same texts.

use seforim_engine::*;

const TEXTS: &[&str] = &[
    "ויאמר משה אל העם אל תיראו",
    "והתורה ניתנה למשה מסיני",
    "<b>תורה</b> צוה לנו משה מורשה",
    "ספר תורה שכתב משה",
    "אמר רבי יוחנן",
    "רבי יוחנן אמר",
    "תורת משה",
    "כתב משה את התורה הזאת",
];

/// The indexed search on the same texts: each text a line, position = its
/// index, every hit located in all-matches mode.
fn indexed(options: &SearchOptions, keep_marks: bool) -> TextMatches {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks }).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, t) in TEXTS.iter().enumerate() {
        w.add(&LineDoc {
            line_id: i as u64,
            position: i as u64,
            book_id: 0,
            text: (*t).into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    let mut r = index.search_options(options).unwrap();
    r.session.set_match_mode(MatchMode::AllMatches);
    let pairs: Vec<(&str, Option<&str>)> =
        r.hits.iter().map(|h| (TEXTS[h.line_id as usize], h.next_line_id.map(|n| TEXTS[n as usize]))).collect();
    let located = r.session.try_locate_pairs(&pairs).unwrap();
    let matches = r
        .hits
        .iter()
        .zip(located)
        .filter_map(|(h, s)| s.map(|s| TextMatch { text: h.line_id as usize, marks: s.marks, break_at: s.break_at }))
        .collect();
    TextMatches { matches, terms: r.session.all_terms().to_vec(), truncated: r.truncated(), declined: false }
}

fn word(text: &str, o: WordOptions) -> WordSpec {
    WordSpec { text: text.into(), options: o, ..Default::default() }
}

#[test]
fn every_kind_of_request_equals_the_indexed_search() {
    let wild = word("תור*", WordOptions { wildcard: Some("תור*".into()), ..Default::default() });
    let fuzzy = word("יוחנו", WordOptions { fuzzy_distance: Some(1), ..Default::default() });
    let prefixed = word("תורה", WordOptions { grammar_prefixes: Some(true), ..Default::default() });
    let cases: Vec<(&str, SearchOptions)> = vec![
        ("one word", SearchOptions { terms: vec![word("משה", Default::default())], ..Default::default() }),
        ("wildcard", SearchOptions { terms: vec![wild.clone()], ..Default::default() }),
        ("grammar prefixes", SearchOptions { terms: vec![prefixed.clone()], ..Default::default() }),
        ("fuzzy", SearchOptions { terms: vec![fuzzy, word("אמר", Default::default())], ..Default::default() }),
        (
            "distance 1, in order",
            SearchOptions {
                terms: vec![word("רבי", Default::default()), word("אמר", Default::default())],
                max_word_distance: Some(1),
                require_ordered: true,
                ..Default::default()
            },
        ),
        (
            "phrase",
            SearchOptions {
                terms: vec![
                    word("ספר", WordOptions { phrase: Some(0), ..Default::default() }),
                    word("תורה", WordOptions { phrase: Some(0), ..Default::default() }),
                ],
                ..Default::default()
            },
        ),
        (
            "negative word",
            SearchOptions {
                terms: vec![prefixed, word("משה", Default::default()), word("ספר", WordOptions { exclude: Some(true), ..Default::default() })],
                ..Default::default()
            },
        ),
        (
            "cross-line",
            SearchOptions {
                terms: vec![
                    word("יוחנן", WordOptions { phrase: Some(0), ..Default::default() }),
                    word("רבי", WordOptions { phrase: Some(0), ..Default::default() }),
                ],
                cross_line: true,
                ..Default::default()
            },
        ),
    ];
    for (name, options) in cases {
        let found = find_in_texts(&options, TEXTS, None).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!found.matches.is_empty(), "{name}: nothing found");
        assert_eq!(found, indexed(&options, false), "{name}");
    }
}

#[test]
fn marks_and_terms() {
    let options = SearchOptions { terms: vec![word("משה", Default::default())], ..Default::default() };
    let found = find_in_texts(&options, TEXTS, None).unwrap();
    assert_eq!(found.matches.iter().map(|m| m.text).collect::<Vec<_>>(), vec![0, 2, 3, 6, 7]);
    // every occurrence, UTF-16 offsets, the term table names it
    assert_eq!(found.matches[0].marks, vec![6, 3, 0]);
    assert_eq!(found.terms, vec!["משה"]);
    // markup is not text: the offsets count it; a mark ends at the next
    // visible char (the closing tag right after the word is inside it)
    let rows = find_in_texts(&SearchOptions { terms: vec![word("תורה", Default::default())], ..Default::default() }, TEXTS, None).unwrap();
    let on_bold = rows.matches.iter().find(|m| m.text == 2).unwrap();
    assert_eq!(&on_bold.marks[..2], &[3, 8]);
    // nothing to search, a line regex refused, cancel
    assert!(find_in_texts(&options, &[], None).unwrap().matches.is_empty());
    assert!(find_in_texts(&SearchOptions { line_regex: Some("/^a b/".into()), ..Default::default() }, TEXTS, None).is_err());
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(find_in_texts(&options, TEXTS, Some(token)), Err(Error::Cancelled)));
}

#[test]
fn nikud_as_typed_uses_a_keep_marks_index() {
    let options = SearchOptions {
        terms: vec![word("מֹשֶׁה", WordOptions { match_nikud: Some(true), ..Default::default() })],
        ..Default::default()
    };
    let texts = ["אמר מֹשֶׁה", "אמר משה", "אמר מַשֶּׁה"];
    let found = find_in_texts(&options, &texts, None).unwrap();
    assert_eq!(found.matches.iter().map(|m| m.text).collect::<Vec<_>>(), vec![0]);
}

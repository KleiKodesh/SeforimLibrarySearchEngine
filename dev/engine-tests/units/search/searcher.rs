//! The crate-level search tests (formerly in lib.rs), over the public API.

use seforim_engine::*;

fn line(id: u64, position: u64, book: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position,
        book_id: book,
        text: text.into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    }
}

fn word(w: &str, prefixes: bool) -> GroupSpec {
    GroupSpec::Word {
        word: w.into(),
        options: WalkOptionsSpec {
            grammar_prefixes: prefixes,
            ..Default::default()
        },
    }
}

fn build(dir: &std::path::Path, options: IndexOptions, lines: &[LineDoc]) -> LineIndex {
    let index = LineIndex::create_sample(dir, options).unwrap();
    let mut w = index.writer(50_000_000, 2).unwrap();
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(Some("watermark=3")).unwrap();
    index
}

#[test]
fn catalog_order_matched_words_snippets_and_payload() {
    let dir = tempfile::tempdir().unwrap();
    // ids out of catalog order: positions decide the order
    let index = build(
        dir.path(),
        IndexOptions::default(),
        &[
            line(1, 2, 2, "פירוש על התורה"),
            line(4, 0, 1, "והתורה ניתנה למשה"),
            line(6, 1, 1, "תורה צוה לנו משה"),
        ],
    );
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("watermark=3"));

    let mut result = index
        .search(&SearchRequest {
            groups: vec![word("תורה", true)],
            ..Default::default()
        })
        .unwrap();
    let ids: Vec<u64> = result.hits.iter().map(|h| h.line_id).collect();
    assert_eq!(ids, vec![4, 6, 1]);
    assert_eq!(result.hits[0].book_id, 1);

    let text = "והתורה ניתנה למשה";
    let s = result.session.locate(text).unwrap();
    assert_eq!(s.marks.len(), 3);
    let u16s: Vec<u16> = text.encode_utf16().collect();
    let (st, len, term) = (s.marks[0] as usize, s.marks[1] as usize, s.marks[2] as usize);
    assert_eq!(String::from_utf16(&u16s[st..st + len]).unwrap(), "והתורה");
    assert_eq!(result.session.all_terms()[term], "והתורה");
    assert!(s.is_short(result.session.context_words()));

    // a host that widens a short snippet simply locates a longer text
    let w = result.session.locate("בראשית ברא והתורה ניתנה למשה תורה צוה").unwrap();
    assert!(w.window_word_count > s.window_word_count);
    assert!(!result.session.take_new_terms().is_empty());
}

#[test]
fn per_pair_gaps_run_as_span_query() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        IndexOptions::default(),
        &[
            line(1, 0, 1, "משה קק תורה קק קק קק סיני"), // משה–1–תורה–3–סיני
            line(2, 1, 1, "משה קק קק קק תורה סיני"),    // משה–3–תורה–0–סיני
        ],
    );
    let req = |gaps: Vec<u32>| SearchRequest {
        groups: vec![word("משה", false), word("תורה", true), word("סיני", false)],
        gaps: Some(gaps),
        ..Default::default()
    };
    // a –2– b –5– c: only line 1 (line 2 fails the first gap)
    let mut r = index.search(&req(vec![2, 5])).unwrap();
    assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![1]);
    // sinks still feed snippets
    assert!(r.session.locate("משה קק תורה קק קק קק סיני").is_some());
    // a –3– b –0– c: only line 2
    let r = index.search(&req(vec![3, 0])).unwrap();
    assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![2]);
    // wrong gap count is an error
    assert!(index.search(&req(vec![1])).is_err());

    // an index without positions refuses per-pair spacing clearly
    let dir2 = tempfile::tempdir().unwrap();
    let flat = build(
        dir2.path(),
        IndexOptions { positions: false, keep_marks: false },
        &[line(1, 0, 1, "משה תורה")],
    );
    let err = flat
        .search(&SearchRequest {
            groups: vec![word("משה", false), word("תורה", false)],
            gaps: Some(vec![0]),
            ..Default::default()
        })
        .err()
        .unwrap();
    assert!(err.to_string().contains("positions"), "{err}");
}

/// Otzaria's word rule end to end, on both index flavours: the line ids a
/// query finds (hits the locator confirms).
#[test]
fn otzaria_word_rules_on_both_flavours() {
    let long = "\u{05D0}".repeat(64); // 128 bytes: not indexed, one position
    let texts: Vec<String> = vec![
        "\u{05E4}.\u{05D1}.\u{05D9} \u{05D0}\u{05DE}\u{05E8}".into(),                       // 1: period joins
        "\u{05D0}[\u{05D1}]\u{05D2} \u{05D4}\u{05D5}".into(),                                // 2: brackets join
        "\u{05D3}\u{05D4}\u{200F}\u{05D5} \u{05D6}".into(),                                  // 3: bidi mark joins
        "abc\u{05D3}\u{05D4} Caf\u{00C9}".into(),                                             // 4: no script split
        "\u{05EA}\u{05D5}\u{05E1}' \u{05DB}\u{05EA}\u{05D1}".into(),                         // 5: trailing geresh
        "\u{05E8}\u{05E9}\u{201D}\u{05D9} \u{05D0}\u{05DE}\u{05E8}".into(),                  // 6: typographic quote
        "\u{FB2B}\u{05DC}\u{05D5}\u{05DD} \u{05E2}\u{05DC}\u{05D9}\u{05DB}\u{05DD}".into(),  // 7: presentation form
        "\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} (\u{05D4}\u{05D5}\u{05E6}\u{05D0}) [\u{05D4}\u{05D9}\u{05E6}\u{05D0}] \u{05D0}\u{05D5}\u{05EA}\u{05DD}".into(), // 8: paired reading
        format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"),        // 9: too long word
    ];
    let lines: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &lines);
        let found = |o: SearchOptions| -> Vec<u64> {
            let mut r = index.search_options(&o).unwrap();
            let hits: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            hits.into_iter().filter(|&id| r.session.locate(&texts[id as usize - 1]).is_some()).collect()
        };
        let q = |s: &str| found(ftslib_query_syntax::opts_plain(&s));
        let ordered = |s: &str, gaps: Vec<u32>| {
            found(SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps }), ..ftslib_query_syntax::opts_plain(&s) })
        };
        assert_eq!(q("\u{05E4}\u{05D1}\u{05D9}"), [1], "positions={positions}");
        assert_eq!(q("\u{05E4}.\u{05D1}.\u{05D9}"), [1]);
        assert_eq!(q("\u{05D0}\u{05D1}\u{05D2}"), [2]);
        assert_eq!(q("\u{05D3}\u{05D4}\u{05D5}"), [3]);
        assert_eq!(q("abc\u{05D3}\u{05D4}"), [4]);
        assert_eq!(q("abc"), Vec::<u64>::new());
        assert_eq!(q("caf\u{00E9}"), [4]);
        assert_eq!(q("\u{05EA}\u{05D5}\u{05E1}'"), [5]);
        assert_eq!(q("\u{05EA}\u{05D5}\u{05E1}"), [5]); // quote-free form
        assert_eq!(q("\u{05E8}\u{05E9}\"\u{05D9}"), [6]);
        assert_eq!(q("\u{05E8}\u{05E9}\u{05D9}"), [6]);
        assert_eq!(q("\u{05E9}\u{05DC}\u{05D5}\u{05DD}"), [7]);
        // the second reading at the first reading's position
        assert_eq!(ordered("\u{05D4}\u{05D9}\u{05E6}\u{05D0} \u{05D0}\u{05D5}\u{05EA}\u{05DD}", vec![0]), [8]);
        assert_eq!(ordered("\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} \u{05D4}\u{05D9}\u{05E6}\u{05D0}", vec![0]), [8]);
        assert_eq!(ordered("\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} \u{05D0}\u{05D5}\u{05EA}\u{05DD}", vec![0]), Vec::<u64>::new());
        // a query paired reading keeps its second reading
        assert_eq!(ordered("\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} (\u{05D4}\u{05D5}\u{05E6}\u{05D0}) [\u{05D4}\u{05D9}\u{05E6}\u{05D0}] \u{05D0}\u{05D5}\u{05EA}\u{05DD}", vec![0, 0]), [8]);
        // a too long word keeps its one position
        let three = format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}");
        assert_eq!(ordered(&three, vec![0, 0]), [9]);
        assert_eq!(ordered("\u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4}", vec![0]), Vec::<u64>::new());
        let fts = |s: &str| found(SearchOptions { max_word_distance: Some(0), ..ftslib_query_syntax::opts_plain(&s) });
        assert_eq!(fts(&three), [9]);
        assert_eq!(fts("\u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), Vec::<u64>::new());
    }
}

#[test]
fn distance_filter_without_positions() {
    // No positions stored: distance is validated from the text.
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        IndexOptions {
            positions: false,
            keep_marks: false,
        },
        &[
            line(1, 0, 1, "משה קבל תורה מסיני"),
            line(2, 1, 1, "משה אמר דבר אחד ואחר כך תורה"),
        ],
    );
    let reopened = LineIndex::open(dir.path()).unwrap();
    assert!(!reopened.options().positions);
    let mut result = reopened
        .search(&SearchRequest {
            groups: vec![word("משה", false), word("תורה", false)],
            max_word_distance: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 2); // both contain both words
    assert!(result.session.locate("משה קבל תורה מסיני").is_some());
    assert!(result.session.locate("משה אמר דבר אחד ואחר כך תורה").is_none());
    drop(index);
}

#[test]
fn open_rejects_a_missing_malformed_or_mismatched_schema_spec() {
    let dir = tempfile::tempdir().unwrap();
    let options = IndexOptions { positions: false, keep_marks: false };
    drop(build(dir.path(), options, &[line(1, 0, 1, "abc")]));
    let file = dir.path().join(seforim_engine::index::schema::SCHEMA_FILE);
    let good = std::fs::read_to_string(&file).unwrap();
    assert_eq!(LineIndex::open(dir.path()).unwrap().options(), options);
    let open_err = |content: Option<&str>| {
        match content {
            Some(c) => std::fs::write(&file, c).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        let e = LineIndex::open(dir.path()).err().expect("must fail").to_string();
        std::fs::write(&file, &good).unwrap();
        e
    };
    assert!(open_err(None).contains("no schema spec"));
    for bad in ["", "{", "null", r#"{"fields":[]}"#] {
        assert!(open_err(Some(bad)).contains("schema spec"), "{bad}");
    }
    // a spec naming a field the index does not hold, or lacking a required role
    assert!(open_err(Some(&good.replace("\"line_id\"", "\"other\""))).contains("no field 'other'"));
    let mut spec = seforim_engine::index::schema::SchemaSpec::from_json(&good).unwrap();
    spec.roles.remove(&seforim_engine::index::schema::Role::Group);
    assert!(open_err(Some(&spec.to_json())).contains("role Group"));
    // a spec that disagrees with the index: positions on an index built without
    let mut spec = seforim_engine::index::schema::SchemaSpec::from_json(&good).unwrap();
    spec.fields.iter_mut().find(|f| f.name == "text").unwrap().positions = true;
    assert!(open_err(Some(&spec.to_json())).contains("does not match"));
    assert!(LineIndex::open(dir.path()).is_ok());
}

#[test]
fn update_and_wildcard_slots() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        IndexOptions::default(),
        &[line(1, 0, 1, "שלום עליכם"), line(2, 1, 1, "שלומכם רב")],
    );
    let wildcard = |p: &str| GroupSpec::Wildcard {
        pattern: p.into(),
        ignore_quotes: false,
    };
    let result = index
        .search(&SearchRequest {
            groups: vec![wildcard("שלו*")],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 2);

    // update line 2: delete + add new version
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(2);
    w.add(&line(2, 1, 1, "ברכה רבה")).unwrap();
    w.commit(None).unwrap();
    let result = index
        .search(&SearchRequest {
            groups: vec![wildcard("שלו*")],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 1);

    // OR group: either word satisfies the slot; marks name the one present
    let mut result = index
        .search(&SearchRequest {
            groups: vec![GroupSpec::Any {
                alternatives: vec![word("ברכה", false), word("שלום", false)],
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 2);
    let s = result.session.locate("ברכה רבה").unwrap();
    assert_eq!(result.session.all_terms()[s.marks[2] as usize], "ברכה");

    // fuzzy slot: שלם~1 reaches שלום (one insertion)
    let result = index
        .search(&SearchRequest {
            groups: vec![GroupSpec::Fuzzy {
                word: "שלם".into(),
                distance: 1,
                ignore_quotes: false,
                exact_quotes: false,
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 1);

    // locate_many = locate one by one, term ids included
    let texts: Vec<String> = (0..100)
        .map(|i| if i % 2 == 0 { "ברכה רבה".to_string() } else { "רבה ברכה".to_string() })
        .collect();
    let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
    let mut a = index
        .search(&SearchRequest {
            groups: vec![word("ברכה", false)],
            ..Default::default()
        })
        .unwrap();
    let mut b = index
        .search(&SearchRequest {
            groups: vec![word("ברכה", false)],
            ..Default::default()
        })
        .unwrap();
    let many = a.session.locate_many(&refs);
    let one: Vec<_> = refs.iter().map(|t| b.session.locate(t)).collect();
    assert_eq!(many, one);
    assert_eq!(a.session.all_terms(), b.session.all_terms());
    // byte-balanced chunks over very uneven lengths, non-matching lines,
    // and a second batch reusing the pooled locators: still identical
    let texts: Vec<String> = (0..997)
        .map(|i| match i % 5 {
            0 => format!("{}ברכה", "קק ".repeat(i * 7)),
            1 => "אין כאן".to_string(),
            2 => String::new(),
            3 => format!("רבה ברכה {}", "<b>א</b>ב&nbsp;".repeat(i % 50)),
            _ => "ברכה".repeat(i % 3 + 1),
        })
        .collect();
    let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
    for _ in 0..2 {
        let many = a.session.locate_many(&refs);
        let one: Vec<_> = refs.iter().map(|t| b.session.locate(t)).collect();
        assert_eq!(many, one);
    }
    assert_eq!(a.session.all_terms(), b.session.all_terms());

    // a rejected wildcard skips its slot rather than failing the search
    let result = index
        .search(&SearchRequest {
            groups: vec![wildcard("ש*"), word("שלום", false)],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.hits.len(), 1);
}

/// The truncated flag: a walk that hits its 2000-term cap reports it, on
/// the walk and on the FM-sidecar path alike; a walk under it does not.
#[test]
fn truncated_when_a_walk_hits_its_cap() {
    let letters: Vec<char> = ('a'..='z').collect();
    let mut words = Vec::new();
    'outer: for a in &letters {
        for b in &letters {
            for c in &letters {
                words.push(format!("ab{a}{b}{c}"));
                if words.len() == 2100 {
                    break 'outer;
                }
            }
        }
    }
    let lines: Vec<LineDoc> = words.chunks(10).enumerate().map(|(i, w)| line(i as u64, i as u64, 1, &w.join(" "))).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &lines);
    // the cap is per segment: merge to one (build indexes on two threads)
    let w = index.writer(50_000_000, 1).unwrap();
    w.merge_all().unwrap();
    let q = |s: &str| index.search_options(&ftslib_query_syntax::opts_plain(&s)).unwrap();
    let r = q("ab*");
    assert!(r.truncated());
    assert!(r.info().truncated);
    assert!(!q("abaa*").truncated());
    assert!(!q("abaaa").truncated());
    // the FM sidecar path (leading star) reports it too
    index.build_fm_sidecar().unwrap();
    assert!(q("*ab*").truncated());
    assert!(!q("*abaa").truncated());
}

/// The cap is a request option (issue #5): 3000 prefix forms of a word,
/// cap 2000 truncates and still keeps the exact word; 0 = uncapped; a cap
/// above the expansion does not truncate.
#[test]
fn expansion_cap_is_a_request_option() {
    let letters: Vec<char> = ('a'..='z').collect();
    let mut words = vec!["ab".to_string()];
    'outer: for a in &letters {
        for b in &letters {
            for c in &letters {
                words.push(format!("{a}{b}{c}ab"));
                if words.len() == 3001 {
                    break 'outer;
                }
            }
        }
    }
    // one word per line: the hits are the kept terms
    let lines: Vec<LineDoc> = words.iter().enumerate().map(|(i, w)| line(i as u64, i as u64, 1, w)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &lines);
    let q = |s: &str, cap: Option<usize>| {
        let mut o = ftslib_query_syntax::opts_plain(&s);
        if let Some(cap) = cap {
            o.max_expanded_terms = cap;
        }
        index.search_options(&o).unwrap()
    };
    // "*ab" (leading star: the FM path on a merged index, else the walk)
    for merged in [false, true] {
        if merged {
            index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
            index.build_fm_sidecar().unwrap();
        }
        let r = q("*ab", None);
        assert!(r.truncated(), "merged {merged}");
        assert_eq!(r.hits.len(), 2000, "merged {merged}");
        assert!(r.hits.iter().any(|h| h.line_id == 0), "exact word kept, merged {merged}");
        let r = q("*ab", Some(0));
        assert!(!r.truncated());
        assert_eq!(r.hits.len(), 3001);
        assert!(!q("*ab", Some(3500)).truncated());
        let r = q("*ab", Some(10));
        assert!(r.truncated());
        assert_eq!(r.hits.len(), 10);
    }
}

/// One cap across all segments (issue #5): the same query keeps the same
/// terms and hits on an index split into segments and on the merged one,
/// though a per-segment cap would keep a different term in segment 2.
#[test]
fn expansion_cap_ignores_segment_layout() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    let batches: [&[&str]; 3] = [&["abc", "abd", "abef"], &["abg", "abh"], &["abg", "abg"]];
    let mut id = 0;
    for batch in batches {
        for text in batch {
            w.add(&line(id, id, 1, text)).unwrap();
            id += 1;
        }
        w.commit(None).unwrap();
    }
    let run = || {
        let o = SearchOptions { max_expanded_terms: 3, ..ftslib_query_syntax::opts_plain("ab*") };
        let r = index.search_options(&o).unwrap();
        let mut ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        ids.sort_unstable();
        (ids, r.truncated())
    };
    let split = run();
    // abc, abd, abg (three lines): abh is left out
    assert_eq!(split, (vec![0, 1, 3, 5, 6], true));
    w.merge_all().unwrap();
    assert_eq!(run(), split);
}

#[test]
fn min_groups_partial_matching() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        IndexOptions::default(),
        &[
            line(1, 0, 1, "משה קבל תורה בהר סיני"), // משה, תורה, סיני
            line(2, 1, 1, "תורה צוה לנו"),          // תורה
            line(3, 2, 1, "סיני ואז משה"),           // סיני, משה (reverse order)
            line(4, 3, 1, "דבר אחר"),
        ],
    );
    let groups = || vec![word("משה", false), word("תורה", false), word("סיני", false)];
    // all (None): only line 1
    let r = index.search(&SearchRequest { groups: groups(), ..Default::default() }).unwrap();
    assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![1]);
    // mostWords = 3/2 + 1 = 2: lines 1 and 3; order/distance ignored
    let mut r = index
        .search(&SearchRequest {
            groups: groups(),
            min_groups: Some(2),
            require_ordered: true,
            max_word_distance: Some(0),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![1, 3]);
    let s = r.session.locate("סיני ואז משה").unwrap();
    assert_eq!(s.marks.len(), 6);
    assert_eq!(s.word_distance, 1);
    // tightest 2-group window in line 1: "משה קבל תורה" (strict-< tie: earliest)
    let s1 = r.session.locate("משה קבל תורה בהר סיני").unwrap();
    assert_eq!(s1.word_distance, 1);
    // marks cover every query term inside the context-expanded window
    assert_eq!(s1.marks.len(), 9);
    // anyWord = 1: lines 1, 2, 3
    let r = index
        .search(&SearchRequest { groups: groups(), min_groups: Some(1), ..Default::default() })
        .unwrap();
    assert_eq!(r.hits.len(), 3);
    // a group with no indexed term does not sink the others
    let mut g = groups();
    g.push(word("זזזזז", false));
    let r = index
        .search(&SearchRequest { groups: g, min_groups: Some(3), ..Default::default() })
        .unwrap();
    assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![1]);
    // min >= n means all
    let r = index
        .search(&SearchRequest { groups: groups(), min_groups: Some(7), ..Default::default() })
        .unwrap();
    assert_eq!(r.hits.len(), 1);
}

#[test]
fn exclude_negative_query() {
    let dir = tempfile::tempdir().unwrap();
    let docs = vec![
        line(1, 0, 1, "משה קבל תורה מסיני"),
        line(2, 1, 1, "תורה ברכה גדולה"),
        line(3, 2, 1, "ברכה תורה"),
        line(4, 3, 1, "תורה בלי כלום"),
        line(5, 4, 1, "ברכה ואז הרבה מילים ואז תורה"),
        line(6, 5, 1, "ברכה תורה בלי כותרת"),
        line(7, 6, 1, "תורה סתם"),
    ];
    let index = build(dir.path(), IndexOptions::default(), &docs);
    let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
    let req = |ex: ExcludeSpec| SearchRequest {
        groups: vec![word("תורה", false)],
        exclude: Some(ex),
        ..Default::default()
    };
    // one excluded word: query-level
    let r = index
        .search(&req(ExcludeSpec { groups: vec![word("ברכה", false)], ..Default::default() }))
        .unwrap();
    assert_eq!(ids(&r), vec![1, 4, 7]);
    // two words, no limit: query-level AND
    let r = index
        .search(&req(ExcludeSpec {
            groups: vec![word("ברכה", false), word("ואז", false)],
            ..Default::default()
        }))
        .unwrap();
    assert_eq!(ids(&r), vec![1, 2, 3, 4, 6, 7]);
    // two words bound by distance 0: checked on the text at locate time
    let mut r = index
        .search(&req(ExcludeSpec {
            groups: vec![word("ברכה", false), word("תורה", false)],
            max_word_distance: Some(0),
            ..Default::default()
        }))
        .unwrap();
    // decided from the positions during the search (issue #21): the
    // hits are the lines the locator passes
    let want: Vec<u64> = docs.iter().filter(|d| r.session.locate(&d.text).is_some()).map(|d| d.line_id).collect();
    assert!(want.len() < 7);
    assert_eq!(ids(&r), want);
    assert!(r.session.locate("ברכה תורה").is_none()); // adjacent: excluded
    assert!(r.session.locate("תורה ברכה גדולה").is_none()); // adjacent, any order
    assert!(r.session.locate("ברכה ואז הרבה מילים ואז תורה").is_some()); // too far apart
    let many = r.session.locate_many(&["ברכה תורה", "משה קבל תורה מסיני"]);
    assert!(many[0].is_none() && many[1].is_some());
    // ordered: ברכה then תורה only
    let mut r = index
        .search(&req(ExcludeSpec {
            groups: vec![word("ברכה", false), word("תורה", false)],
            max_word_distance: Some(0),
            require_ordered: true,
            ..Default::default()
        }))
        .unwrap();
    assert!(r.session.locate("ברכה תורה").is_none());
    assert!(r.session.locate("תורה ברכה גדולה").is_some());
    // per-pair spacing: span query, query-level
    let r = index
        .search(&req(ExcludeSpec {
            groups: vec![word("ברכה", false), word("תורה", false)],
            gaps: Some(vec![0]),
            require_ordered: true,
            ..Default::default()
        }))
        .unwrap();
    assert_eq!(ids(&r), vec![1, 2, 4, 5, 7]);
    // an excluded word with no indexed form excludes nothing
    let r = index
        .search(&req(ExcludeSpec { groups: vec![word("זזזזז", false)], ..Default::default() }))
        .unwrap();
    assert_eq!(r.hits.len(), 7);
}

/// Issue #39: a word in one spelling of the divine name (full, or the
/// U+05E7 / U+05D3 placeholders, up to two prefixes) also finds and
/// marks the other spellings, always (no option), plain words and quoted
/// phrases, on both index flavours.
#[test]
fn divine_name_spellings_match_each_other() {
    let full = "\u{05D9}\u{05D4}\u{05D5}\u{05D4}";
    let qof = "\u{05D9}\u{05E7}\u{05D5}\u{05E7}";
    let dalet = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
    let ab = "\u{05D0}\u{05D1}";
    let texts = [
        format!("{ab} {full}"),                         // 1
        format!("{ab} {qof}"),                          // 2
        format!("{ab} \u{05D5}{dalet}"),                // 3: with a prefix
        format!("{qof} {ab}"),                          // 4: out of phrase order
        format!("{ab} \u{05D9}\u{05E7}\u{05D5}\u{05D3}"), // 5: mixed, no name
        format!("{ab} \u{05D9}\u{05D9}"),                 // 6: double yod
        format!("{ab} \u{05D0}\u{05DC}\u{05E7}\u{05D9}\u{05DD}"), // 7: Elohim placeholder
        format!("{ab} \u{05D4}\u{05D9}\u{05D9}"),         // 8: he + double yod, another word
    ];
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let run = |q: String| -> Vec<(u64, Vec<String>)> {
            let mut r = index.search_options(&ftslib_query_syntax::opts_plain(&q)).unwrap();
            let hits = r.hits.clone();
            hits.into_iter()
                .filter_map(|h| {
                    let s = r.session.locate(&texts[h.line_id as usize - 1])?;
                    let terms = r.session.all_terms().to_vec();
                    Some((h.line_id, s.marks.chunks(3).map(|m| terms[m[2] as usize].to_string()).collect()))
                })
                .collect()
        };
        let ids = |v: &[(u64, Vec<String>)]| v.iter().map(|x| x.0).collect::<Vec<_>>();
        for q in [full, qof, dalet] {
            let r = run(q.to_string());
            assert_eq!(ids(&r), [1, 2, 4, 6], "positions={positions}");
            assert_eq!(r[0].1, vec![full.to_string()]);
            assert_eq!(r[1].1, vec![qof.to_string()]);
        }
        // Elohim with he finds the qof placeholder
        assert_eq!(ids(&run("\u{05D0}\u{05DC}\u{05D4}\u{05D9}\u{05DD}".to_string())), [7], "positions={positions}");
        // a prefixed query word maps with its prefix
        assert_eq!(ids(&run(format!("\u{05D5}{full}"))), [3], "positions={positions}");
        // a quoted phrase follows too, in order
        assert_eq!(ids(&run(format!("\"{ab} {dalet}\""))), [1, 2, 6], "positions={positions}");
    }
}

/// Options are per word: a negative word takes the global word options
/// as its default and has its own overrides, alternatives and phrase
/// alternatives, on both index flavours.
/// Issue #10: unmarked alternatives (Otzaria's blacklisted dictionary
/// forms) add hits, also next to a fuzzy word, but are not marked
/// unless a marked word of the search matched the same term.
#[test]
fn unmarked_alternatives_match_without_marks() {
    let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let moshe = "\u{05DE}\u{05E9}\u{05D4}";
    let texts = [
        format!("{torah} \u{05D0}\u{05D1}"), // 1: the word
        format!("{shalom} \u{05D0}\u{05D1}"), // 2: the unmarked form
        format!("{moshe} \u{05D0}\u{05D1}"),  // 3: a plain alternative
        format!("{torah} {shalom}"),          // 4: both
    ];
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        // (line id, marked terms) of every passing hit
        let run = |o: &SearchOptions| -> Vec<(u64, Vec<String>)> {
            let mut r = index.search_options(o).unwrap();
            let hits = r.hits.clone();
            hits.into_iter()
                .filter_map(|h| {
                    let s = r.session.locate(&texts[h.line_id as usize - 1])?;
                    let terms = r.session.all_terms().to_vec();
                    Some((h.line_id, s.marks.chunks(3).map(|m| terms[m[2] as usize].to_string()).collect()))
                })
                .collect()
        };
        for query in [torah.to_string(), format!("{torah}~1")] {
            let w = WordOptions {
                alternatives: vec![moshe.into()],
                unmarked_alternatives: vec![shalom.into()],
                ..Default::default()
            };
            let mut o = ftslib_query_syntax::opts_plain(&query);
            ftslib_query_syntax::set_word(&mut o.terms[0], &w);
            assert_eq!(
                run(&o),
                [
                    (1, vec![torah.to_string()]),
                    (2, vec![]),
                    (3, vec![moshe.to_string()]),
                    (4, vec![torah.to_string()]),
                ],
                "positions={positions} {query}"
            );
            // the same form also a marked alternative: marked
            let w = WordOptions {
                alternatives: vec![shalom.into()],
                unmarked_alternatives: vec![shalom.into()],
                ..Default::default()
            };
            let mut o = ftslib_query_syntax::opts_plain(&query);
            ftslib_query_syntax::set_word(&mut o.terms[0], &w);
            assert_eq!(run(&o)[1], (2, vec![shalom.to_string()]), "positions={positions} {query}");
        }
    }
}

/// Issue #10: dictionary forms (lexical_forms) join a fuzzy word's slot
/// and, in Otzaria's lexical fuzzy query, rank in its lexical tier:
/// exact word (1000 + BM25) > form (30) > edit-distance neighbour (1).
/// A word's own cap limits its own expansion.
#[test]
fn lexical_forms_rank_in_the_lexical_tier() {
    let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
    let torat = "\u{05EA}\u{05D5}\u{05E8}\u{05EA}";
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let other = "\u{05D0}\u{05D1}";
    let texts = [
        format!("{torat} {other}"),  // 1: fuzzy neighbour
        format!("{shalom} {other}"), // 2: dictionary form
        format!("{torah} {other}"),  // 3: the word
        format!("{other} {other}"),  // 4: nothing
    ];
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let ids = |o: &SearchOptions| -> Vec<u64> {
            index.search_options(o).unwrap().hits.iter().map(|h| h.line_id).collect()
        };
        let forms = WordOptions { lexical_forms: vec![shalom.into()], ..Default::default() };
        let mut o = SearchOptions {
            order: seforim_engine::ResultsOrder::Relevance,
            lexical_fuzzy: true,
            ..ftslib_query_syntax::opts_plain(&format!("{torah}~1"))
        };
        ftslib_query_syntax::set_word(&mut o.terms[0], &forms);
        assert_eq!(ids(&o), [3, 2, 1], "positions={positions}");
        // catalog order: the same hits
        assert_eq!(ids(&SearchOptions { order: seforim_engine::ResultsOrder::Catalog, ..o.clone() }), [1, 2, 3]);
        // the form is marked (an unmarked form is not: see unmarked_alternatives)
        let mut r = index.search_options(&o).unwrap();
        let s = r.session.locate(&texts[1]).unwrap();
        assert_eq!(r.session.all_terms()[s.marks[2] as usize], shalom);
        // the word's own cap: one term for the fuzzy word (the exact word
        // keeps its slot), the form still searched
        let capped = WordOptions { max_expanded_terms: Some(1), ..forms };
        let mut o = o;
        ftslib_query_syntax::set_word(&mut o.terms[0], &capped);
        let r = index.search_options(&o).unwrap();
        assert!(r.truncated(), "positions={positions}");
        assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), [3, 2]);
    }
}

#[test]
fn exclude_words_have_their_own_options() {
    let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
    let beracha = "\u{05D1}\u{05E8}\u{05DB}\u{05D4}";
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let moshe = "\u{05DE}\u{05E9}\u{05D4}";
    let rabbenu = "\u{05E8}\u{05D1}\u{05E0}\u{05D5}";
    let texts = [
        format!("{torah} \u{05D5}{beracha}"),           // 1: ve-beracha
        format!("{torah} {beracha}"),                   // 2
        format!("{torah} \u{05D2}\u{05D3}\u{05D5}\u{05DC}\u{05D4}"), // 3: gedola
        format!("{torah} {moshe} {rabbenu}"),           // 4: the phrase
        format!("{torah} {shalom}"),                    // 5
        format!("{rabbenu} {torah} {moshe}"),           // 6: phrase words, wrong order
    ];
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        // the lines that pass: hits whose snippet locates
        let passing = |o: &SearchOptions| -> Vec<u64> {
            let mut r = index.search_options(o).unwrap();
            let hits = r.hits.clone();
            hits.into_iter()
                .filter(|h| r.session.locate(&texts[h.line_id as usize - 1]).is_some())
                .map(|h| h.line_id)
                .collect()
        };
        // the negative words (terms with `exclude`) and the rest of the negative query
        let search = |prefixes: bool, (negative, ex): (Vec<WordSpec>, ExcludeOptions)| {
            let mut o = SearchOptions {
                grammar_prefixes: prefixes,
                exclude: Some(ex),
                ..ftslib_query_syntax::opts_plain(torah)
            };
            o.terms.extend(negative);
            o
        };
        let ex = |words: &[(usize, WordOptions)]| {
            let mut negative = ftslib_query_syntax::negative(beracha);
            for (i, w) in words {
                ftslib_query_syntax::set_word(&mut negative[*i], w);
            }
            (negative, ExcludeOptions::default())
        };
        let prefixes = |on: bool| WordOptions { grammar_prefixes: Some(on), ..Default::default() };
        // no override: the global options (off) are the default
        assert_eq!(passing(&search(false, ex(&[]))), [1, 3, 4, 5, 6], "positions={positions}");
        // inherited when on
        assert_eq!(passing(&search(true, ex(&[]))), [3, 4, 5, 6], "positions={positions}");
        // the negative word's own option, either way
        assert_eq!(passing(&search(false, ex(&[(0, prefixes(true))]))), [3, 4, 5, 6], "positions={positions}");
        assert_eq!(passing(&search(true, ex(&[(0, prefixes(false))]))), [1, 3, 4, 5, 6], "positions={positions}");
        // alternatives join the negative word's slot
        let alt = WordOptions { alternatives: vec![shalom.into()], ..Default::default() };
        assert_eq!(passing(&search(false, ex(&[(0, alt)]))), [1, 3, 4, 6], "positions={positions}");
        // phrase alternatives of the negative query: adjacent, in order
        let with_phrase = (
            ftslib_query_syntax::negative("\u{05D2}\u{05D3}\u{05D5}\u{05DC}\u{05D4}"),
            ExcludeOptions {
                phrase_alternatives: vec![PhraseOptions { terms: vec![WordSpec::new(moshe), WordSpec::new(rabbenu)], ..Default::default() }],
                ..Default::default()
            },
        );
        let o = search(false, with_phrase);
        assert_eq!(passing(&o), [1, 2, 5, 6], "positions={positions}");
        // the text-level phrase makes counts need the texts
        assert_eq!(index.search_options(&o).unwrap().count_needs_text(), !positions, "positions={positions}");
        // a one-word phrase is excluded in the query
        let one = (
            Vec::new(),
            ExcludeOptions {
                phrase_alternatives: vec![PhraseOptions { terms: vec![WordSpec::new(shalom)], ..Default::default() }],
                ..Default::default()
            },
        );
        assert_eq!(passing(&search(false, one)), [1, 2, 3, 4, 6], "positions={positions}");
    }
}

#[test]
fn phrase_alternatives_or_with_main_query() {
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions { positions, keep_marks: false },
            &[
                line(1, 0, 1, "כתב רמב\"ם בהלכות"),
                line(2, 1, 1, "אמר רבי משה בן מיימון כך"),
                line(3, 2, 1, "רבי יוסי בן משה מיימון"), // words, not the phrase
                line(4, 3, 1, "דבר אחר"),
            ],
        );
        let phrase = |ws: &[&str]| ws.iter().map(|w| word(w, false)).collect::<Vec<_>>();
        let mut r = index
            .search(&SearchRequest {
                groups: vec![GroupSpec::Word {
                    word: "רמב\"ם".into(),
                    options: WalkOptionsSpec::default(),
                }],
                phrase_alternatives: vec![phrase(&["רבי", "משה", "בן", "מיימון"])],
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        if positions {
            assert_eq!(ids, vec![1, 2], "span phrase");
        } else {
            // without positions line 3 is a candidate; the text check drops it
            assert_eq!(ids, vec![1, 2, 3]);
        }
        assert!(r.session.locate("כתב רמב\"ם בהלכות").is_some());
        let s = r.session.locate("אמר רבי משה בן מיימון כך").unwrap();
        assert_eq!(s.marks.len(), 12);
        let terms: Vec<String> =
            s.marks.chunks(3).map(|m| r.session.all_terms()[m[2] as usize].to_string()).collect();
        assert_eq!(terms, vec!["רבי", "משה", "בן", "מיימון"]);
        assert!(r.session.locate("רבי יוסי בן משה מיימון").is_none());
        let many = r.session.locate_many(&["כתב רמב\"ם בהלכות", "רבי יוסי בן משה מיימון"]);
        assert!(many[0].is_some() && many[1].is_none());
    }
    // main query that cannot match: the phrase alone still answers
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &[line(1, 0, 1, "רבי משה בן מיימון")]);
    let mut r = index
        .search(&SearchRequest {
            groups: vec![word("זזזזז", false)],
            phrase_alternatives: vec![vec![word("משה", false), word("בן", false)]],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.hits.len(), 1);
    assert!(r.session.locate("רבי משה בן מיימון").is_some());
}

#[test]
fn books_filter() {
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions { positions, keep_marks: false },
            &[
                line(1, 0, 1, "תורה ברכה"),
                line(2, 1, 2, "תורה סתם"),
                line(3, 2, 3, "רבי משה בן מיימון"),
                line(4, 3, 2, "רבי משה בן מיימון"),
                line(5, 4, 3, "תורה ברכה"),
            ],
        );
        let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        let req = |books: Option<Vec<u64>>| SearchRequest {
            groups: vec![word("תורה", false)],
            books,
            ..Default::default()
        };
        assert_eq!(ids(&index.search(&req(None)).unwrap()), vec![1, 2, 5]);
        assert_eq!(ids(&index.search(&req(Some(vec![2, 3]))).unwrap()), vec![2, 5]);
        assert!(index.search(&req(Some(vec![]))).unwrap().hits.is_empty());
        // with exclusion
        let r = index
            .search(&SearchRequest {
                exclude: Some(ExcludeSpec { groups: vec![word("ברכה", false)], ..Default::default() }),
                ..req(Some(vec![1, 2]))
            })
            .unwrap();
        assert_eq!(ids(&r), vec![2]);
        // with phrase alternatives
        let r = index
            .search(&SearchRequest {
                phrase_alternatives: vec![vec![word("משה", false), word("בן", false)]],
                ..req(Some(vec![2]))
            })
            .unwrap();
        assert_eq!(ids(&r), vec![2, 4]);
        assert!(r.hits.iter().all(|h| h.book_id == 2));
    }
}

/// A book filter / position ranges on the catalog-ordered segment jump
/// between the scope's doc ranges (`scope_doc_ranges`); the hits must be
/// those of the plain per-hit check (the scan off).
#[test]
fn scoped_scan_equals_the_per_hit_check() {
    let docs: Vec<LineDoc> = (0..400u64)
        .map(|i| line(i + 1, i, 1 + i / 7, if i % 3 == 0 { "alpha beta" } else { "alpha gamma" }))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions { positions: true, keep_marks: false }, &docs);
    index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
    index.reload().unwrap();
    assert!(index.catalog_ordered(&index.searcher()));
    let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
    let cases: Vec<(Option<Vec<u64>>, Option<Vec<(u64, u64)>>, Option<u64>)> = vec![
        (Some(vec![1]), None, None),
        (Some(vec![57, 3, 30, 31, 999]), None, None),
        (Some(vec![10, 40]), None, Some(100)),
        (None, Some(vec![(5, 9), (200, 260), (250, 300)]), None),
        (Some(vec![2, 20, 40]), Some(vec![(0, 150), (270, 280)]), None),
        (Some(vec![]), None, None),
        (Some(vec![58]), None, None),
    ];
    for (books, ranges, after) in cases {
        for word_ in ["alpha", "beta"] {
            let req = SearchRequest {
                groups: vec![word(word_, false)],
                books: books.clone(),
                position_ranges: ranges.clone(),
                after_position: after,
                ..Default::default()
            };
            index.set_search_paths(SearchPaths { stream: false, ..Default::default() });
            let plain = ids(&index.search(&req).unwrap());
            index.set_search_paths(SearchPaths { stream: true, ..Default::default() });
            let scanned = ids(&index.search(&req).unwrap());
            assert_eq!(scanned, plain, "{books:?} {ranges:?} {after:?} {word_}");
        }
    }
}

/// `skip_positions` (FtsLib's `skipPositions`): a line at a set position
/// is no hit, on the scan, the collected path and both index flavours,
/// with a book filter too; the bitmap comes as base64 in the options.
#[test]
fn skip_positions_drop_held_lines() {
    let docs: Vec<LineDoc> = (0..120u64).map(|i| line(i + 1, i, 1 + i / 10, "alpha beta")).collect();
    let mut bits = vec![0u8; 16];
    for p in (0..120u64).filter(|p| p % 3 == 0) {
        bits[(p >> 3) as usize] |= 1 << (p & 7);
    }
    let skip = seforim_engine::search::searcher::PositionSet(std::sync::Arc::new(bits));
    let parsed: seforim_engine::search::options::SearchOptions = serde_json::from_value(serde_json::json!({
        "terms": [{"text": "alpha"}],
        "skip_positions": seforim_engine::base64::encode(&skip.0),
    }))
    .unwrap();
    assert_eq!(parsed.skip_positions.as_ref(), Some(&skip));
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
        index.reload().unwrap();
        let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        for books in [None, Some(vec![2u64, 5])] {
            let want: Vec<u64> = docs
                .iter()
                .filter(|d| d.position % 3 != 0 && books.as_ref().is_none_or(|b| b.contains(&d.book_id)))
                .map(|d| d.line_id)
                .collect();
            for no_scan in [false, true] {
                index.set_search_paths(SearchPaths { stream: !no_scan, ..Default::default() });
                let r = index
                    .search(&SearchRequest {
                        groups: vec![word("alpha", false)],
                        books: books.clone(),
                        skip_positions: Some(skip.clone()),
                        ..Default::default()
                    })
                    .unwrap();
                assert_eq!(ids(&r), want, "positions={positions} books={books:?} no_scan={no_scan}");
            }
        }
    }
}

/// An updated line (delete + add) must come back only in its new
/// version, also when its segment keeps other live docs. Search used to
/// collect through `for_each_no_score`, which does not skip deleted
/// docs: with both lines in one segment (one indexing thread) the old
/// version was found. It looked like a 1-in-9 flake because with two
/// threads the old line usually sat alone in a segment, which tantivy
/// drops whole once fully deleted.
#[test]
fn deleted_docs_are_not_hits() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(1, 0, 1, "שלום עליכם")).unwrap();
    w.add(&line(2, 1, 1, "שלומכם רב")).unwrap();
    w.commit(None).unwrap();
    w.delete(2);
    w.add(&line(2, 1, 1, "ברכה רבה")).unwrap();
    w.commit(None).unwrap();
    let req = |p: &str| SearchRequest {
        groups: vec![GroupSpec::Wildcard { pattern: p.into(), ignore_quotes: false }],
        ..Default::default()
    };
    let ids = |r: SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
    assert_eq!(ids(index.search(&req("שלו*")).unwrap()), vec![1]);
    assert_eq!(ids(index.search(&req("ברכ*")).unwrap()), vec![2]);
    // a plain delete, no re-add
    w.delete(1);
    w.commit(None).unwrap();
    assert!(index.search(&req("שלו*")).unwrap().hits.is_empty());
}

/// `group_terms`: each request group's matched index terms, aligned with the
/// groups (a group that matched nothing has an empty list).
#[test]
fn group_terms_follow_the_request_groups() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(1, 0, 1, "alpha alphas beta")).unwrap();
    w.add(&line(2, 1, 1, "gamma")).unwrap();
    w.commit(None).unwrap();
    let word = |w: &str| GroupSpec::Word { word: w.into(), options: Default::default() };
    let wild = |p: &str| GroupSpec::Wildcard { pattern: p.into(), ignore_quotes: false };
    let r = index
        .search(&SearchRequest { groups: vec![wild("alpha*"), word("beta")], ..Default::default() })
        .unwrap();
    let mut terms: Vec<Vec<seforim_engine::MatchedTerm>> = r.session.group_terms().iter().map(|g| g.to_vec()).collect();
    terms[0].sort();
    assert_eq!(terms, vec![vec!["alpha".to_string(), "alphas".to_string()], vec!["beta".to_string()]]);
    let r = index.search(&SearchRequest { groups: vec![word("beta"), word("delta")], ..Default::default() }).unwrap();
    assert!(r.hits.is_empty());
    assert_eq!(r.session.group_terms().iter().map(|g| g.to_vec()).collect::<Vec<_>>(), vec![vec!["beta".to_string()], Vec::<String>::new()]);
}

/// A matched term's text exists once (issue #55 item 72): the marks' term table hands out
/// the bytes the walk collected, with positions and without. Catches a stage that copies it.
#[test]
fn a_matched_term_is_held_once() {
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&line(1, 0, 1, "alpha alphas beta")).unwrap();
        w.commit(None).unwrap();
        let groups = vec![
            GroupSpec::Wildcard { pattern: "alpha*".into(), ignore_quotes: false },
            GroupSpec::Word { word: "beta".into(), options: Default::default() },
        ];
        let mut r = index.search(&SearchRequest { groups, ..Default::default() }).unwrap();
        r.session.locate("alphas beta").unwrap();
        let collected: Vec<_> = r.session.group_terms().iter().flat_map(|g| g.iter()).map(|t| (t.as_ptr(), t.to_string())).collect();
        assert_eq!(collected.len(), 3, "positions {positions}");
        assert!(r.session.all_terms().len() >= 2, "positions {positions}");
        for t in r.session.all_terms() {
            assert!(collected.contains(&(t.as_ptr(), t.to_string())), "positions {positions}: {t} was copied");
        }
    }
}

/// Doc order = catalog order: lines fed out of order to several
/// indexing threads come out of the merge sorted by position, so the
/// search skips its sort; an update (extra segment) turns that off until
/// the next merge, and the hits stay identical either way.
#[test]
fn merged_index_is_catalog_ordered() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let n = 3000u64;
    // a scrambled feed order (7919 is prime to n)
    let pos = |i: u64| (i * 7919) % n;
    let text = |p: u64| if p % 3 == 0 { "alpha beta" } else { "gamma alpha" };
    let mut w = index.writer(120_000_000, 4).unwrap();
    w.no_merges(); // keep several segments (a background merge raced the assert)
    for i in 0..n {
        let p = pos(i);
        w.add(&line(p + 1, p, p / 100, text(p))).unwrap();
        if i % 500 == 499 {
            w.commit(None).unwrap();
        }
    }
    w.commit(None).unwrap();
    let req = |p: &str| SearchRequest {
        groups: vec![GroupSpec::Wildcard { pattern: p.into(), ignore_quotes: false }],
        ..Default::default()
    };
    let positions = |r: SearchResult| r.hits.iter().map(|h| h.position).collect::<Vec<_>>();
    let searcher = || index.reader().unwrap().searcher();
    assert!(!index.catalog_ordered(&searcher()), "several segments");
    let before = positions(index.search(&req("alph*")).unwrap());
    assert_eq!(before, (0..n).collect::<Vec<_>>());
    let w = {
        w.merge_all().unwrap();
        index.writer(50_000_000, 1).unwrap()
    };
    assert!(index.catalog_ordered(&searcher()));
    // the raw doc order of the merged segment is ascending position
    let s = searcher();
    let col = seforim_engine::index::lines::fast_u64(s.segment_reader(0), index.fields().position).unwrap();
    let raw: Vec<u64> = (0..n as u32).map(|d| col.first(d).unwrap()).collect();
    assert_eq!(raw, (0..n).collect::<Vec<_>>());
    assert_eq!(positions(index.search(&req("alph*")).unwrap()), before);
    assert_eq!(positions(index.search(&req("bet*")).unwrap()), (0..n).step_by(3).collect::<Vec<_>>());
    // an update adds a segment: no longer ordered, hits still sorted
    let mut w = w;
    w.delete(1);
    w.add(&line(1, 0, 0, "gamma alpha")).unwrap();
    w.delete(n);
    w.add(&line(n, n - 1, (n - 1) / 100, "beta")).unwrap();
    w.commit(None).unwrap();
    assert!(!index.catalog_ordered(&searcher()));
    let mut want: Vec<u64> = (0..n - 1).collect();
    assert_eq!(positions(index.search(&req("alph*")).unwrap()), want);
    want = (0..n).step_by(3).skip(1).chain([n - 1]).collect();
    let bet = positions(index.search(&req("bet*")).unwrap());
    assert_eq!(bet, want);
    w.merge_all().unwrap();
    assert!(index.catalog_ordered(&searcher()));
    assert_eq!(positions(index.search(&req("bet*")).unwrap()), bet);
}

/// Resume after a position (FtsLib's `afterPosition`): the hits are the
/// full run's hits past the bound, on several segments (each sorted:
/// seek), after an update (deleted docs keep their position), on one
/// merged segment, cancellable or not; totals are the rest's.
#[test]
fn resume_after_position() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let n = 2000u64;
    let pos = |i: u64| (i * 7919) % n;
    let text = |p: u64| if p % 3 == 0 { "alpha beta" } else { "gamma alpha" };
    let mut w = index.writer(120_000_000, 4).unwrap();
    // the segments must stay several: a background merge of 8+ segments
    // (4 threads x 4 commits) made this a flake
    w.no_merges();
    for i in 0..n {
        let p = pos(i);
        w.add(&line(p + 1, p, p / 100, text(p))).unwrap();
        if i % 500 == 499 {
            w.commit(None).unwrap();
        }
    }
    w.commit(None).unwrap();
    let req = |p: &str, after: Option<u64>| SearchRequest {
        groups: vec![GroupSpec::Wildcard { pattern: p.into(), ignore_quotes: false }],
        after_position: after,
        ..Default::default()
    };
    let check = |label: &str| {
        for p in ["alph*", "bet*"] {
            let full = index.search(&req(p, None)).unwrap().hits;
            for after in [0, 1, 2, 3, 499, 500, 1000, 1499, n - 2, n - 1, n + 7] {
                let want: Vec<PlacedHit> = full.iter().copied().filter(|h| h.position > after).collect();
                let r = index.search(&req(p, Some(after))).unwrap();
                assert_eq!(r.hits, want, "{label} {p} after {after}");
                assert_eq!(r.counts().total, want.len() as u64);
                let c = index.search_cancellable(&req(p, Some(after)), Some(CancelToken::new())).unwrap();
                assert_eq!(c.hits, want, "{label} {p} after {after}, cancellable");
            }
        }
    };
    let searcher = || index.reader().unwrap().searcher();
    assert!(searcher().segment_readers().len() > 1);
    check("segments");
    // an update: the line at position 3 loses alpha, the one at 5 is rewritten
    w.delete(4);
    w.add(&line(4, 3, 0, "beta")).unwrap();
    w.delete(6);
    w.add(&line(6, 5, 0, "alpha beta")).unwrap();
    w.commit(None).unwrap();
    check("updated");
    let rest = index.search(&req("alph*", Some(2))).unwrap().hits;
    assert!(rest.iter().all(|h| h.position != 3));
    assert_eq!(rest.iter().filter(|h| h.position == 5).count(), 1);
    w.merge_all().unwrap();
    assert!(index.catalog_ordered(&searcher()));
    check("merged");
}

/// Issue #12: a resume carrying the first page's order stamp works while
/// the index is unchanged, and fails with `StaleResume` (instead of
/// skipping or repeating hits) once a commit changed it; no stamp = no
/// check; the line-regex path and the options path carry it too.
#[test]
fn resume_with_stale_order_stamp_fails() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(60_000_000, 1).unwrap();
    for p in 0..10u64 {
        w.add(&line(p + 1, p, 0, "alpha beta")).unwrap();
    }
    w.commit(None).unwrap();
    let req = |after: Option<u64>, stamp: Option<String>| SearchRequest {
        groups: vec![GroupSpec::Wildcard { pattern: "alph*".into(), ignore_quotes: false }],
        after_position: after,
        resume_stamp: stamp,
        ..Default::default()
    };
    let first = index.search(&req(None, None)).unwrap();
    let stamp = first.info().order_stamp;
    assert_eq!(stamp.len(), 16);
    assert_eq!(stamp, index.order_stamp().unwrap());
    let page2 = index.search(&req(Some(4), Some(stamp.clone()))).unwrap();
    assert_eq!(page2.hits.len(), 5);
    assert_eq!(page2.info().order_stamp, stamp);
    // a stamp without after_position is ignored
    assert!(index.search(&req(None, Some("x".into()))).is_ok());
    // the order changes: line 1 moves to the end
    w.delete(1);
    w.add(&line(1, 20, 0, "alpha beta")).unwrap();
    w.commit(None).unwrap();
    assert_ne!(index.order_stamp().unwrap(), stamp);
    assert!(matches!(index.search(&req(Some(4), Some(stamp.clone()))), Err(Error::StaleResume)));
    let o = SearchOptions { after_position: Some(4), resume_stamp: Some(stamp.clone()), ..ftslib_query_syntax::opts_plain("alpha") };
    assert!(matches!(index.search_options(&o), Err(Error::StaleResume)));
    let o = SearchOptions { after_position: Some(4), resume_stamp: Some(stamp.clone()), ..ftslib_query_syntax::opts_plain("/al.*ta/") };
    assert!(matches!(index.search_options(&o), Err(Error::StaleResume)));
    assert!(Error::StaleResume.to_string().starts_with("stale resume:"));
    // no stamp: FtsLib's unchecked resume
    assert!(index.search(&req(Some(4), None)).is_ok());
}

/// The parity diff that found the bug: FtsLib's quote-free index has
/// יציק, one edit from יצחק; ours keeps יצי"ק, which the DFA counted as two
/// edits. With the quote transparent it is one edit on both paths, and
/// so it is by default (Otzaria's rule: a term also by its quote-free
/// form); only `exact_quotes` counts the quote.
#[test]
fn fuzzy_quote_is_not_an_edit_when_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        IndexOptions::default(),
        &[line(1, 0, 1, "ויציק יצי\"ק שמן"), line(2, 1, 1, "אבגד")],
    );
    let fuzzy = |ignore_quotes: bool, exact_quotes: bool| SearchRequest {
        groups: vec![GroupSpec::Fuzzy { word: "יצחק".into(), distance: 1, ignore_quotes, exact_quotes }],
        ..Default::default()
    };
    for fm in [false, true] {
        if fm {
            let mut w = index.writer(50_000_000, 1).unwrap();
            w.commit(None).unwrap();
            w.merge_all().unwrap();
            assert!(index.build_fm_sidecar().unwrap());
        }
        // fuzzy words take the walk, with a sidecar or without
        assert!(index.search(&fuzzy(false, true)).unwrap().hits.is_empty(), "fm={fm}: quote counts as an edit");
        for (ignore, exact) in [(true, false), (true, true), (false, false)] {
            let mut r = index.search(&fuzzy(ignore, exact)).unwrap();
            assert_eq!(r.hits.len(), 1, "fm={fm} ignore={ignore} exact={exact}");
            let s = r.session.locate("ויציק יצי\"ק שמן").unwrap();
            let terms: Vec<String> = s.marks.chunks(3).map(|m| r.session.all_terms()[m[2] as usize].to_string()).collect();
            assert_eq!(terms, vec!["יצי\"ק"], "fm={fm} ignore={ignore} exact={exact}");
        }
    }
}

/// The FM-index sidecar must give EXACTLY the walk's terms (and hits) for
/// every shape it serves, cap included (`SearchPaths::fm_sidecar` off gives
/// the walk).
#[test]
fn fm_sidecar_equals_the_walk() {
    let letters: Vec<char> = "אבגדהוזחטיכלמנסעפצקרשת".chars().collect();
    // > 2000 terms containing אב (cap exercised), some repeated (doc-count
    // ties), quoted forms, short and long words.
    let mut lines: Vec<LineDoc> = Vec::new();
    let mut n = 0u64;
    let mut push = |text: String, lines: &mut Vec<LineDoc>| {
        lines.push(line(n, n, 1, &text));
        n += 1;
    };
    for i in 0..letters.len() {
        for j in 0..letters.len() {
            for k in (0..letters.len()).step_by(3) {
                let w = format!("{}{}אב{}", letters[i], letters[j], letters[k]);
                let repeat = 1 + (i + j) % 3;
                for _ in 0..repeat {
                    push(w.clone(), &mut lines);
                }
            }
        }
    }
    for w in [
        "שלום", "שלומכם", "לום", "של\"ום", "רשי", "רש\"י", "רשיי", "רמב\"ם", "רמב\"ן", "רמבם",
        "ישראלאב", "אבג", "אב", "יצחק", "ויצחק", "ליצחק", "יצח\"ק", "יצחקים", "אבאבאב",
    ] {
        push(w.into(), &mut lines);
    }

    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(60_000_000, 4).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    assert!(!index.has_fm_sidecar());
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar());

    let wildcard = |p: &str, ignore_quotes: bool| GroupSpec::Wildcard {
        pattern: p.into(),
        ignore_quotes,
    };
    let groups: Vec<GroupSpec> = vec![
        wildcard("*אב", false),
        wildcard("*אב*", false),
        wildcard("*אב*", true),
        wildcard("*לום", false),
        wildcard("*לום", true),
        wildcard("*יצח*", false),
        wildcard("*יצח*", true),
        wildcard("*רש\"י", false),
        wildcard("*רש\"י", true),
        wildcard("*שי", false),
        wildcard("*שי", true),
        wildcard("*זזז*", false),
        // appendix F: one-letter cores and stars with no budget, at the cap's cut too
        wildcard("*א", false),
        wildcard("*ב*", false),
        wildcard("*ב*", true),
        wildcard("*ק", true),
        wildcard("א*", false),
        wildcard("א?ב*", false),
    ];
    for g in &groups {
        let run = |disable_fm: bool| {
            index.set_search_paths(SearchPaths { fm_sidecar: !disable_fm, ..Default::default() });
            let mut r = index
                .search(&SearchRequest {
                    groups: vec![g.clone()],
                    ..Default::default()
                })
                .unwrap();
            let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            let mut terms: Vec<String> = Vec::new();
            // every matched term, via the snippets of every hit
            for h in &r.hits {
                if let Some(s) = r.session.locate(&lines[h.line_id as usize].text) {
                    for m in s.marks.chunks_exact(3) {
                        terms.push(r.session.all_terms()[m[2] as usize].to_string());
                    }
                }
            }
            terms.sort();
            terms.dedup();
            (ids, terms)
        };
        let fm = run(false);
        let walk = run(true);
        assert_eq!(fm, walk, "group {g:?}");
    }
    index.set_search_paths(SearchPaths { fm_sidecar: true, ..Default::default() });
    // the cap really bit: more than 2000 terms contain אב
    let mut r = index
        .search(&SearchRequest {
            groups: vec![wildcard("*אב*", false)],
            ..Default::default()
        })
        .unwrap();
    let mut seen = std::collections::HashSet::new();
    for h in &r.hits {
        if let Some(s) = r.session.locate(&lines[h.line_id as usize].text) {
            seen.insert(s.marks[2]);
        }
    }
    assert_eq!(seen.len(), 2000);
    // appendix F: a one-letter pattern is capped too, and the walk stays
    // bounded (timings printed with --nocapture)
    for p in ["א*", "*א", "*ב*"] {
        for disable_fm in [true, false] {
            index.set_search_paths(SearchPaths { fm_sidecar: !disable_fm, ..Default::default() });
            let t = std::time::Instant::now();
            let mut r = index
                .search(&SearchRequest { groups: vec![wildcard(p, false)], ..Default::default() })
                .unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let mut seen = std::collections::HashSet::new();
            for h in &r.hits {
                if let Some(s) = r.session.locate(&lines[h.line_id as usize].text) {
                    for m in s.marks.chunks_exact(3) {
                        // the cap counts slots: a term and its quoted form are one
                        let t = &r.session.all_terms()[m[2] as usize];
                        seen.insert(t.chars().filter(|&c| c != '"' && c != '\'').collect::<String>());
                    }
                }
            }
            assert!(seen.len() <= 2000, "{p:?} fm={}: {} terms", !disable_fm, seen.len());
            assert!(!seen.is_empty());
            println!("appendix F timing: pattern {:?} fm={} terms={} hits={} {ms:.1} ms", p.escape_unicode().to_string(), !disable_fm, seen.len(), r.hits.len());
        }
    }
    index.set_search_paths(SearchPaths { fm_sidecar: true, ..Default::default() });

    // a second commit makes two segments: the sidecar steps aside, the
    // walk still answers; rebuilding after a merge brings it back
    let mut w = index.writer(60_000_000, 1).unwrap();
    w.add(&line(n, n, 1, "אבאב")).unwrap();
    w.commit(None).unwrap();
    assert!(!index.has_fm_sidecar());
    let r = index
        .search(&SearchRequest {
            groups: vec![wildcard("*לום", false)],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.hits.len(), 2);
    w.merge_all().unwrap();
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar());
}

#[test]
fn exact_counts_total_and_by_book() {
    // moshe, torah, and filler words (escapes keep the source ASCII)
    const A: &str = "\u{05de}\u{05e9}\u{05d4}";
    const B: &str = "\u{05ea}\u{05d5}\u{05e8}\u{05d4}";
    const X: &str = "\u{05d0}\u{05de}\u{05e8}";
    let texts = [
        format!("{A} {B}"),
        format!("{A} {X} {X} {X} {B}"),
        format!("{B} {A}"),
        format!("{A} {X} {B}"),
        format!("{B} {X}"),
    ];
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64, i as u64, 10 + (i as u64 % 2), t))
            .collect();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &lines);
        let two = || vec![word(A, false), word(B, false)];
        let cases: Vec<(SearchRequest, u64)> = vec![
            (SearchRequest { groups: two(), ..Default::default() }, 4),
            (SearchRequest { groups: two(), max_word_distance: Some(1), ..Default::default() }, 3),
            (SearchRequest { groups: two(), require_ordered: true, ..Default::default() }, 3),
            (
                SearchRequest {
                    groups: two(),
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                    ..Default::default()
                },
                1,
            ),
            (
                SearchRequest {
                    groups: two(),
                    exclude: Some(ExcludeSpec {
                        groups: vec![word(B, false), word(A, false)],
                        require_ordered: true,
                        max_word_distance: Some(0),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                3,
            ),
            (
                SearchRequest {
                    groups: two(),
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                    ..Default::default()
                },
                2,
            ),
            (
                SearchRequest {
                    groups: two(),
                    proximity: Some(ProximitySpec::AnyOrder { distance: 0 }),
                    ..Default::default()
                },
                2,
            ),
            (SearchRequest { groups: vec![word(B, false)], ..Default::default() }, 5),
            // one group: a distance has nothing to check, no text needed
            (SearchRequest { groups: vec![word(B, false)], max_word_distance: Some(0), ..Default::default() }, 5),
            (SearchRequest { groups: vec![word(B, false)], require_ordered: true, ..Default::default() }, 5),
        ];
        for (req, want) in cases {
            let mut r = index.search(&req).unwrap();
            // the reference: every hit located one by one
            let mut by_book = std::collections::BTreeMap::<u64, u64>::new();
            for h in &r.hits {
                if r.session.locate(&texts[h.line_id as usize]).is_some() {
                    *by_book.entry(h.book_id).or_default() += 1;
                }
            }
            let reference: u64 = by_book.values().sum();
            assert_eq!(reference, want, "positions={positions} {req:?}");
            // no text-level check left: plain AND, one group, spans on positions
            let no_text = req.max_word_distance.is_none() && !req.require_ordered && req.exclude.is_none()
                && (req.proximity.is_none() || positions)
                || req.groups.len() == 1;
            // an index with positions decides every hit from its
            // positions during the search (issue #21)
            assert_eq!(r.count_needs_text(), !(no_text || positions), "positions={positions} {req:?}");
            let hit_texts: Vec<&str> = r.hits.iter().map(|h| texts[h.line_id as usize].as_str()).collect();
            if r.count_needs_text() {
                assert!(!r.counts().exact);
                // two batches, continuing in catalog order
                let (a, b) = hit_texts.split_at(hit_texts.len() / 2);
                r.count_batch(a).unwrap();
                r.count_batch(b).unwrap();
                assert!(r.count_batch(&[""]).is_err(), "past the last hit");
            } else {
                // no text-level check: the hit list itself is exact
                assert_eq!(r.hits.len() as u64, want, "positions={positions} {req:?}");
            }
            let c = r.counts();
            assert!(c.exact);
            assert_eq!(c.total, want, "positions={positions} {req:?}");
            assert_eq!(c.books, by_book.into_iter().collect::<Vec<_>>());
        }
    }
}

#[test]
fn cancel_token_stops_search_locate_and_count() {
    const B: &str = "\u{05ea}\u{05d5}\u{05e8}\u{05d4}";
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<LineDoc> = (0..5000).map(|i| line(i, i, 1, &format!("{B} {i}"))).collect();
    let index = build(dir.path(), IndexOptions::default(), &lines);
    let req = SearchRequest {
        groups: vec![word(B, false), word("1", false)],
        max_word_distance: Some(0),
        ..Default::default()
    };
    let plain = SearchRequest { groups: vec![word(B, false)], ..Default::default() };
    // not cancelled: same hits as the plain search, through the scorer loop
    let token = CancelToken::new();
    let r = index.search_cancellable(&plain, Some(token.clone())).unwrap();
    assert_eq!(r.hits, index.search(&plain).unwrap().hits);
    assert_eq!(r.hits.len(), 5000);
    let mut r = index.search_cancellable(&req, Some(token.clone())).unwrap();
    assert_eq!(r.hits.len(), 1);
    let texts: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
    let refs: Vec<&str> = texts.iter().map(|t| t.as_str()).collect();
    assert!(r.session.try_locate_many(&refs[1..2]).unwrap()[0].is_some());
    token.cancel();
    assert!(matches!(r.session.try_locate_many(&refs), Err(Error::Cancelled)));
    assert!(matches!(r.count_batch(&refs[..1]), Err(Error::Cancelled)));
    assert!(matches!(index.search_cancellable(&plain, Some(token)), Err(Error::Cancelled)));
}

// ---- Vocalized matching on an index that keeps marks (Design 1) ----

const SHALOM: &str = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
/// shin + qamats + shin dot, lamed, vav + holam, final mem
const SHALOM_V: &str = "\u{05E9}\u{05B8}\u{05C1}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
/// the same marks, shin dot BEFORE qamats (the other order a text may hold)
const SHALOM_V_REORDERED: &str = "\u{05E9}\u{05C1}\u{05B8}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
/// patah instead of qamats
const SHALOM_PATAH: &str = "\u{05E9}\u{05B7}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
const OLAM: &str = "\u{05E2}\u{05D5}\u{05DC}\u{05DD}";
const OLAM_V: &str = "\u{05E2}\u{05D5}\u{05B9}\u{05DC}\u{05B8}\u{05DD}";

fn vocalized_lines() -> Vec<LineDoc> {
    [
        format!("{SHALOM} {OLAM}"),                     // 1: no mark at all
        format!("{SHALOM_V} {OLAM}"),                   // 2
        format!("{SHALOM_V_REORDERED} x"),              // 3: marks in the other order
        format!("{SHALOM_PATAH} {OLAM_V}"),             // 4
        format!("{SHALOM} {OLAM_V}"),                   // 5: the mark is on another word
        format!("{}{SHALOM_V} {}", "\u{05D5}\u{05B0}", "\u{05E9}\u{05DC}\"\u{05DD}"), // 6: vocalized prefix; a quoted word
        "\u{05D1}\u{05E8}\u{05DB}\u{05D4} \u{0591}".to_string(), // 7: only a lone ta'am
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
    .collect()
}

/// One writer thread: one segment, so the FM sidecar can be built.
fn build_one_segment(dir: &std::path::Path, options: IndexOptions, lines: &[LineDoc]) -> LineIndex {
    let index = LineIndex::create_sample(dir, options).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    index
}

/// The located hits of a search: line ids whose text the locator confirms.
fn located_ids(index: &LineIndex, lines: &[LineDoc], o: &SearchOptions) -> Vec<u64> {
    let mut r = index.search_options(o).unwrap();
    let hits = r.hits.clone();
    let mut ids: Vec<u64> = hits
        .iter()
        .filter(|h| {
            let text = &lines.iter().find(|l| l.line_id == h.line_id).unwrap().text;
            r.session.locate(text).is_some()
        })
        .map(|h| h.line_id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn marks_index_default_search_equals_the_stripped_index() {
    let lines = vocalized_lines();
    for positions in [false, true] {
        let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let stripped = build_one_segment(d1.path(), IndexOptions { positions, keep_marks: false }, &lines);
        let marked = build_one_segment(d2.path(), IndexOptions { positions, keep_marks: true }, &lines);
        // the FM sidecar serves a marks index too (its text is mark-free)
        assert!(stripped.build_fm_sidecar().unwrap() && marked.build_fm_sidecar().unwrap());
        let queries: Vec<SearchOptions> = vec![
            ftslib_query_syntax::opts_plain(&SHALOM),
            ftslib_query_syntax::opts_plain(&SHALOM_V), // typed marks ignored
            SearchOptions { grammar_prefixes: true, ..ftslib_query_syntax::opts_plain(&SHALOM) },
            SearchOptions { ignore_quotes: true, ktiv_male_haser: true, ..ftslib_query_syntax::opts_plain(&SHALOM) },
            SearchOptions { ..ftslib_query_syntax::opts_plain("*\u{05DC}\u{05D5}\u{05DD}") }, // leading *: FM
            SearchOptions { ignore_quotes: true, ..ftslib_query_syntax::opts_plain("\u{05E9}\u{05DC}*") },
            SearchOptions { ignore_quotes: true, ..ftslib_query_syntax::opts_plain(&format!("{SHALOM}~1")) }, // fuzzy
            SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("%{SHALOM}")) },
            SearchOptions { ..ftslib_query_syntax::opts("/\u{05E9}\u{05DC}.\u{05DD}/") },
            SearchOptions { max_word_distance: Some(0), ..ftslib_query_syntax::opts_plain(&format!("{SHALOM} {OLAM}")) },
            SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                ..ftslib_query_syntax::opts_plain(&format!("{SHALOM} {OLAM}"))
            },
            SearchOptions { spelling_errors: true, ..ftslib_query_syntax::opts_plain(&SHALOM) },
        ];
        for o in &queries {
            let a = located_ids(&stripped, &lines, o);
            let b = located_ids(&marked, &lines, o);
            assert!(!a.is_empty(), "{:?}", format!("{:?}", o.terms).escape_unicode().to_string());
            assert_eq!(a, b, "positions={positions} {}", format!("{:?}", o.terms).escape_unicode());
        }
    }
}

#[test]
fn vocalized_matching_follows_otzaria() {
    let lines = vocalized_lines();
    let dir = tempfile::tempdir().unwrap();
    let index = build_one_segment(dir.path(), IndexOptions { positions: true, keep_marks: true }, &lines);
    let nikud = |q: &str| SearchOptions { match_nikud: true, ..ftslib_query_syntax::opts_plain(&q) };
    // typed marks required, untyped free; the typed order does not matter
    assert_eq!(located_ids(&index, &lines, &nikud(SHALOM_V)), [2, 3]);
    assert_eq!(located_ids(&index, &lines, &nikud(SHALOM_V_REORDERED)), [2, 3]);
    // only the qamats typed: the holam and shin dot are free
    assert_eq!(located_ids(&index, &lines, &nikud("\u{05E9}\u{05B8}\u{05DC}\u{05D5}\u{05DD}")), [2, 3]);
    // decision 5 (Otzaria's vocalized field): no mark typed = every line
    // that carries an attached mark, wherever it is (5: on the other
    // word); the unmarked line 1 never
    assert_eq!(located_ids(&index, &lines, &nikud(SHALOM)), [2, 3, 4, 5]);
    // te'amim only: the typed nikud is dropped, the vocalized mode stays
    let teamim = SearchOptions { match_teamim: true, ..ftslib_query_syntax::opts_plain(&SHALOM_V) };
    assert_eq!(located_ids(&index, &lines, &teamim), [2, 3, 4, 5]);
    // per word: word 0 vocalized, word 1 free; the whole query vocalized
    let mut per_word = ftslib_query_syntax::opts_plain(&format!("{SHALOM_V} {OLAM}"));
    per_word.terms[0].options.match_nikud = Some(true);
    assert_eq!(located_ids(&index, &lines, &per_word), [2]);
    let mut per_word_plain = ftslib_query_syntax::opts_plain(&format!("{SHALOM} {OLAM}"));
    per_word_plain.terms[0].options.match_nikud = Some(true);
    assert_eq!(located_ids(&index, &lines, &per_word_plain), [2, 4, 5]);
    // the negative query is vocalized too (global flags): only lines
    // that carry a mark are excluded
    let ex = SearchOptions {
        match_nikud: true,
        ..ftslib_query_syntax::opts_neg(SHALOM, OLAM)
    };
    assert_eq!(located_ids(&index, &lines, &ex), [3]);
    // prefixes take free marks; the typed word keeps its requirement
    let prefixed = SearchOptions { match_nikud: true, grammar_prefixes: true, ..ftslib_query_syntax::opts_plain(&SHALOM_V) };
    assert_eq!(located_ids(&index, &lines, &prefixed), [2, 3, 6]);
    // counts follow the line filter
    let r = index.search_options(&nikud(SHALOM)).unwrap();
    assert_eq!(r.counts().total, 4);
    // a mark-stripped index cannot match marks: a clear error
    let d2 = tempfile::tempdir().unwrap();
    let stripped = build_one_segment(d2.path(), IndexOptions { positions: true, keep_marks: false }, &lines);
    assert!(matches!(stripped.search_options(&nikud(SHALOM_V)), Err(Error::Unsupported(_))));
}

#[test]
fn grapheme_joiner_is_dropped_from_terms() {
    // issue #2 H02: bet + dagesh + CGJ + hiriq + tav (the joiner keeps
    // the non-canonical order in the text); the typed word may hold the
    // joiner or not, in either mark order: one term, same hits
    const BIT_CGJ: &str = "\u{05D1}\u{05BC}\u{034F}\u{05B4}\u{05EA}";
    let lines = vec![
        line(1, 1, 1, &format!("{BIT_CGJ} \u{05D0}")),
        line(2, 2, 1, "\u{05D1}\u{05EA} \u{05D0}"),
        line(3, 3, 1, "\u{05D1}\u{05B4}\u{05BC}\u{05EA}"),
    ];
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build_one_segment(dir.path(), IndexOptions { positions, keep_marks: true }, &lines);
        let nikud = |q: &str| SearchOptions { match_nikud: true, ..ftslib_query_syntax::opts_plain(&q) };
        for q in [
            BIT_CGJ,
            "\u{05D1}\u{05B4}\u{034F}\u{05BC}\u{05EA}",
            "\u{05D1}\u{05BC}\u{05B4}\u{05EA}",
            "\u{05D1}\u{05B4}\u{05BC}\u{05EA}",
        ] {
            // the unvocalized line 2 is excluded by the vocalized mode
            assert_eq!(located_ids(&index, &lines, &nikud(q)), [1, 3], "positions={positions} {}", q.escape_unicode());
        }
        // the highlight covers the whole word, joiner included (UTF-16)
        let mut r = index.search_options(&nikud("\u{05D1}\u{05B4}\u{05BC}\u{05EA}")).unwrap();
        let s = r.session.locate(&lines[0].text).unwrap();
        assert_eq!(&s.marks[..2], &[0, BIT_CGJ.encode_utf16().count() as u32]);
    }
}

#[test]
fn cap_counts_mark_free_forms() {
    // four spellings of one word and two other words of its length:
    // under a cap of 2 slots the spellings are ONE slot (summed doc
    // count), so both of them and the more frequent other word are kept
    let texts = [
        SHALOM.to_string(),
        SHALOM_V.to_string(),
        SHALOM_PATAH.to_string(),
        "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
        "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
        "\u{05E9}\u{05DC}\u{05D5}\u{05E9}".to_string(),
    ];
    let lines: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build_one_segment(dir.path(), IndexOptions { positions: false, keep_marks: true }, &lines);
    let searcher = index.reader().unwrap().searcher();
    let mut q = seforim_engine::HebrewWildcardQuery::new(index.text_field(), "\u{05E9}\u{05DC}*").unwrap();
    q.set_marked_terms(true);
    q.set_max_expansions(2);
    let sink = tantivy::query::MatchedTermsSink::new();
    q.set_matched_terms_sink(sink.clone());
    let hits = searcher.search(&q, &tantivy::collector::Count).unwrap();
    let mut kept = sink.take_strings();
    kept.sort();
    let mut expected = vec![
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}".to_string(),
        seforim_engine::tokenizer::character_classifier::canonical_marks(SHALOM_V),
        seforim_engine::tokenizer::character_classifier::canonical_marks(SHALOM_PATAH),
        "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
    ];
    expected.sort();
    assert_eq!(kept, expected);
    assert_eq!(hits, 5);
}

#[test]
fn user_regex_queries_walk_the_dictionary() {
    // shalom, shalem, sh-l-m with quote, olam, and filler
    const SHALOM: &str = "\u{05e9}\u{05dc}\u{05d5}\u{05dd}";
    const SHALEM: &str = "\u{05e9}\u{05dc}\u{05dd}";
    const QUOTED: &str = "\u{05e9}\u{05dc}\"\u{05dd}";
    const OLAM: &str = "\u{05e2}\u{05d5}\u{05dc}\u{05dd}";
    let texts = [
        format!("{SHALOM} {OLAM}"),
        format!("{SHALEM} x {OLAM}"),
        format!("{QUOTED}"),
        format!("{OLAM} {SHALOM}"),
        "Abc abd".to_string(),
    ];
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| line(i as u64, i as u64, 1, t)).collect();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &lines);
        let found = |q: &str| -> Vec<u64> {
            let mut r = index
                .search_options(&ftslib_query_syntax::opts(&q))
                .unwrap();
            let hits = r.hits.clone();
            hits.iter()
                .filter(|h| r.session.locate(&texts[h.line_id as usize]).is_some())
                .map(|h| h.line_id)
                .collect()
        };
        // one word: whole-term, quote transparent
        assert_eq!(found("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd}/"), vec![0, 1, 2, 3], "positions={positions}");
        assert_eq!(found("/\u{05e9}\u{05dc}/"), Vec::<u64>::new());
        // case-insensitive, classes
        assert_eq!(found("/AB[CD]/"), vec![4]);
        // several words: each its own word walk, AND-ed: apart and in either order
        assert_eq!(found("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd}/"), vec![0, 1, 3], "positions={positions}");
        // distance and order only from the distance options
        let found_with = |max_word_distance: Option<usize>, require_ordered: bool| -> Vec<u64> {
            let mut r = index
                .search_options(&SearchOptions {
                    max_word_distance,
                    require_ordered,
                    ..ftslib_query_syntax::opts("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd}/")
                })
                .unwrap();
            let hits = r.hits.clone();
            hits.iter()
                .filter(|h| r.session.locate(&texts[h.line_id as usize]).is_some())
                .map(|h| h.line_id)
                .collect()
        };
        assert_eq!(found_with(Some(0), false), vec![0, 3], "positions={positions}");
        assert_eq!(found_with(Some(0), true), vec![0], "positions={positions}");
        assert_eq!(found_with(Some(1), true), vec![0, 1], "positions={positions}");
        assert_eq!(found_with(None, true), vec![0, 1], "positions={positions}");
        // an invalid pattern is plain text (no hit here); a pattern spanning
        // a space is the Line kind: a library search of candidates the texts
        // decide (tests in `_regex::library`)
        assert_eq!(found("/a(b/"), Vec::<u64>::new());
        for q in ["/a[ ,]b/", "/^ab/", "/ab$/", "/a\\b b/"] {
            let r = index.search_options(&ftslib_query_syntax::opts(&q)).unwrap_or_else(|e| panic!("{q}: {e}"));
            assert!(r.session.is_line_regex() && r.count_needs_text() == !r.hits.is_empty(), "{q}");
        }
        // off (FtsLib's default): the slashes are plain text, no regex
        let plain = ftslib_query_syntax::opts_plain("/AB[CD]/");
        assert!(index.search_options(&plain).unwrap().hits.is_empty());
        // a bounded Unicode-class repeat walks narrowed, the verifier keeps the bound
        assert_eq!(found("/\\w{3}/"), vec![1, 2, 4]);
        // several regex words are exact on both flavours, counts included
        let mut r = index
            .search_options(&SearchOptions {
                ..ftslib_query_syntax::opts("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd}/")
            })
            .unwrap();
        // no distance rule: the AND of whole-term walks needs no text on either flavour
        assert!(!r.count_needs_text());
        let hit_texts: Vec<&str> = r.hits.iter().map(|h| texts[h.line_id as usize].as_str()).collect();
        r.count_batch(&hit_texts).unwrap();
        assert_eq!(r.counts().total, 3);
    }
}

// ── Cross-line matching and the same-section scope ──────────────────

const XA: &str = "\u{05d0}\u{05d1}\u{05d2}";
const XB: &str = "\u{05d3}\u{05d4}\u{05d5}";
const XC: &str = "\u{05d6}\u{05d7}\u{05d8}";
const XF: &str = "\u{05d9}\u{05db}\u{05dc}";

fn xline(id: u64, book: u64, text: &str, no_cross: bool) -> LineDoc {
    LineDoc { line_id: id, position: id, book_id: book, text: text.into(), scope_key: None, no_cross, extra: Vec::new() }
}

/// The hits that pass (texts located, with the next line's text for a
/// hit carrying `next_line_id`): (line id, crossed).
fn passing(index: &LineIndex, o: &SearchOptions, texts: &[String]) -> Vec<(u64, bool)> {
    let mut r = index.search_options(o).unwrap();
    let hits = r.hits.clone();
    hits.iter()
        .filter_map(|h| {
            let next = h.next_line_id.map(|n| texts[n as usize].as_str());
            r.session.locate_pair(&texts[h.line_id as usize], next).map(|s| (h.line_id, s.break_at.is_some()))
        })
        .collect()
}

#[test]
fn cross_line_vocalized_skips_unmarked_lines() {
    // vocalized mode (match_nikud) over a keep-marks index: only lines
    // carrying a mark take part. The slot union reaches unmarked lines
    // (0, 4) before and after the marked postings (2, 3), so the marked
    // filter is asked docs behind its postings: it must not seek back.
    const A: &str = "\u{05D0}\u{05D1}";
    const A_V: &str = "\u{05D0}\u{05B8}\u{05D1}";
    const B: &str = "\u{05D2}\u{05D3}";
    const B_V: &str = "\u{05D2}\u{05B4}\u{05D3}";
    const C: &str = "\u{05D4}\u{05D5}";
    let texts: Vec<String> = vec![A.into(), B.into(), A_V.into(), B_V.into(), A.into(), C.into()];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    // Every two-segment layout, deterministic (one indexing thread, one
    // commit per segment). It was flaky with a 2-thread build: when lines
    // 2 and 3 sat in different segments and line 3's segment held no
    // first word, the AND never built the second slot's scorer there, so
    // its marked term never reached the cross-line pass (fixed in
    // `search_unstamped`: every slot walks every segment for cross-line).
    for positions in [true, false] {
        // each doc in the first or the second segment (2 threads split a
        // batch this way); mask 0 = one segment
        for mask in 0u32..(1 << docs.len()) {
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: true }).unwrap();
            let mut w = index.writer(50_000_000, 1).unwrap();
            for second in [false, true] {
                for (i, d) in docs.iter().enumerate() {
                    if (mask >> i & 1 == 1) == second {
                        w.add(d).unwrap();
                    }
                }
                w.commit(None).unwrap();
            }
            let o = SearchOptions { match_nikud: true, cross_line: true, ..ftslib_query_syntax::opts_plain(&format!("{A} {B}")) };
            assert_eq!(passing(&index, &o, &texts), vec![(2, true)], "positions={positions} mask={mask:06b}");
        }
    }
}

#[test]
fn cross_line_every_split_both_flavours() {
    // 0: F A | 1: B C F   (split after A)
    // 2: F A B | 3: C F   (split after B)
    // 4: A B C            (in-line)  | 5: F
    // 6: F A (heading follows) | 7: B C (no_cross)
    // 8: F A (book 1) | 9: B C (book 2)
    // 10: C F | 11: A B   (wrong order across)
    let texts: Vec<String> = vec![
        format!("{XF} {XA}"),
        format!("{XB} {XC} {XF}"),
        format!("{XF} {XA} {XB}"),
        format!("{XC} {XF}"),
        format!("{XA} {XB} {XC}"),
        XF.to_string(),
        format!("{XF} {XA}"),
        format!("{XB} {XC}"),
        format!("{XF} {XA}"),
        format!("{XB} {XC}"),
        format!("{XC} {XF}"),
        format!("{XA} {XB}"),
    ];
    let docs: Vec<LineDoc> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| xline(i as u64, if i == 9 { 2 } else { 1 }, t, i == 7))
        .collect();
    let mut by_flavour = Vec::new();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let q = format!("{XA} {XB} {XC}");
        let ordered = SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
            cross_line: true,
            ..ftslib_query_syntax::opts_plain(&q.clone())
        };
        let got = passing(&index, &ordered, &texts);
        assert_eq!(got, vec![(0, true), (2, true), (4, false)], "positions={positions}");
        // any order: line 10 + 11 crosses too (C F | A B spans 3
        // positions, F between: distance 1 = a window of 4)
        let any = SearchOptions {
            proximity: Some(ProximitySpec::AnyOrder { distance: 1 }),
            ..ordered.clone()
        };
        let got_any = passing(&index, &any, &texts);
        assert!(got_any.contains(&(10, true)), "positions={positions}");
        // option off: in-line only (unchanged)
        let off = SearchOptions { cross_line: false, ..ordered.clone() };
        assert_eq!(passing(&index, &off, &texts), vec![(4, false)]);
        // gaps across the break count words on both lines
        let gap = SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
            cross_line: true,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XC}"))
        };
        let got_gap = passing(&index, &gap, &texts);
        assert!(got_gap.contains(&(0, true)) && got_gap.contains(&(2, true)), "positions={positions}");
        let tight = SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..gap };
        assert!(!passing(&index, &tight, &texts).contains(&(0, true)));
        // words anywhere, exact from the bitmaps
        let anywhere = SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&q.clone()) };
        let words = passing(&index, &anywhere, &texts);
        assert!(words.contains(&(0, true)) && words.contains(&(4, false)));
        assert!(!words.iter().any(|&(id, _)| id == 6 || id == 8), "no_cross / other book");
        by_flavour.push((got, got_any, got_gap, words));
    }
    assert_eq!(by_flavour[0], by_flavour[1], "both flavours give the same hits");
}

/// Quoted phrases (issue #2 H57, Otzaria's rule): one phrase holding
/// the whole query is a literal phrase that may cross a line; a phrase
/// among other words is required in the line besides them; an
/// acronym's gershayim quotes nothing; a phrase word is matched as
/// written (no expansion of its own).
#[test]
fn quoted_phrases_both_flavours() {
    // 0: A B C        1: B A C (not adjacent in order)
    // 2: F A | 3: B   (the phrase across the break)
    // 4: A X B F      5: C A B F
    let texts: Vec<String> = vec![
        format!("{XA} {XB} {XC}"),
        format!("{XB} {XA} {XC}"),
        format!("{XF} {XA}"),
        XB.to_string(),
        format!("{XA} {XC} {XB} {XF}"),
        format!("{XC} {XA} {XB} {XF}"),
        format!("{XF}{XA} {XB}"),
    ];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    let mut by_flavour = Vec::new();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let whole = SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("\"{XA} {XB}\"")) };
        let got_whole = passing(&index, &whole, &texts);
        assert_eq!(got_whole, vec![(0, false), (2, true), (5, false)], "positions={positions}");
        // the user's looser distance does not loosen the phrase
        let loose = SearchOptions { max_word_distance: Some(5), ..whole.clone() };
        assert_eq!(passing(&index, &loose, &texts), got_whole);
        // mixed: the phrase in the line, F anywhere in it
        let mixed = SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("\"{XA} {XB}\" {XF}")) };
        let got_mixed = passing(&index, &mixed, &texts);
        assert_eq!(got_mixed, vec![(5, false)], "positions={positions}");
        // without quotes the same words are plain words
        let plain = SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB} {XF}")) };
        assert_eq!(passing(&index, &plain, &texts), vec![(4, false), (5, false)]);
        // a phrase word is literal: a prefix option does not reach it
        let prefixed = SearchOptions { advanced_prefixes: true, ..whole.clone() };
        assert_eq!(passing(&index, &prefixed, &texts), got_whole);
        let unquoted = SearchOptions {
            advanced_prefixes: true,
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
        };
        assert!(passing(&index, &unquoted, &texts).contains(&(6, false)), "positions={positions}");
        by_flavour.push((got_whole, got_mixed));
    }
    assert_eq!(by_flavour[0], by_flavour[1], "both flavours give the same hits");
    // the acronym's gershayim quotes nothing: the words stay plain
    let acronym = format!("{XA}\"{XB}");
    let o = SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("{acronym} {XC}")) };
    let r = o.to_request(false).unwrap();
    assert!(r.required_phrases.is_empty() && r.proximity.is_none() && !r.cross_line);
    let o = SearchOptions { ..ftslib_query_syntax::opts_plain(&format!("\"{XA} {XB}\" {XC}")) };
    let r = o.to_request(false).unwrap();
    assert_eq!(r.required_phrases.len(), 1);
    assert_eq!(r.groups.len(), 3);
}

/// Issue #10 follow-up: in Otzaria's lexical fuzzy mode a quoted part of
/// a longer query keeps each word's own slot (fuzzy, dictionary forms),
/// in order, at most one word between neighbours; the other words only
/// need to be in the line. Outside that mode the part stays literal.
#[test]
fn lexical_fuzzy_quoted_part_keeps_its_slots() {
    let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
    let torat = "\u{05EA}\u{05D5}\u{05E8}\u{05EA}";
    let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let moshe = "\u{05DE}\u{05E9}\u{05D4}";
    let rabbenu = "\u{05E8}\u{05D1}\u{05E0}\u{05D5}";
    let texts: Vec<String> = vec![
        format!("{torat} {XA} {moshe} {rabbenu}"),      // 0: fuzzy word, one-word gap
        format!("{shalom} {moshe} {XB} {rabbenu}"),     // 1: dictionary form inside the phrase
        format!("{moshe} {torah} {rabbenu}"),           // 2: out of order
        format!("{torah} {XA} {XB} {moshe} {rabbenu}"), // 3: two-word gap
        format!("{torah} {moshe}"),                     // 4: no third word
        format!("{rabbenu} {torah} {moshe}"),           // 5: exact, adjacent
        format!("{torah} {moshe} {rabbenu}"),           // 6: every typed word in order
    ];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| line(i as u64, i as u64, 1, t)).collect();
    let forms = WordOptions { lexical_forms: vec![shalom.into()], ..Default::default() };
    let mut fuzzy = SearchOptions {
        lexical_fuzzy: true,
        ..ftslib_query_syntax::opts_plain(&format!("\"{torah}~1 {moshe}~1\" {rabbenu}~1"))
    };
    ftslib_query_syntax::set_word(&mut fuzzy.terms[0], &forms);
    let r = fuzzy.to_request(false).unwrap();
    assert_eq!((r.required_phrases.len(), r.required_phrase_gaps.clone()), (1, vec![vec![1]]));
    // outside fuzzy mode: the literal phrase, no gaps sent
    let literal = SearchOptions { lexical_fuzzy: false, ..fuzzy.clone() };
    assert!(literal.to_request(false).unwrap().required_phrase_gaps.is_empty());
    let mut by_flavour = Vec::new();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let got = passing(&index, &fuzzy, &texts);
        assert_eq!(got, vec![(0, false), (1, false), (5, false), (6, false)], "positions={positions}");
        // counts agree with the passing lines
        let mut r = index.search_options(&fuzzy).unwrap();
        let hit_texts: Vec<&str> = r.hits.iter().map(|h| texts[h.line_id as usize].as_str()).collect();
        if r.count_needs_text() {
            r.count_batch(&hit_texts).unwrap();
        }
        let c = r.counts();
        assert!(c.exact);
        assert_eq!(c.total, 4, "positions={positions}");
        // the literal phrase: the words as written, adjacent
        assert_eq!(passing(&index, &literal, &texts), vec![(5, false), (6, false)], "positions={positions}");
        by_flavour.push(got);
        // relevance: every typed word in order (2000) first, then the
        // exact phrase (its BM25), then the rest
        let ranked = SearchOptions { order: seforim_engine::ResultsOrder::Relevance, ..fuzzy.clone() };
        let r = index.search_options(&ranked).unwrap();
        let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        if positions {
            assert_eq!(&ids[..2], &[6, 5]);
            let mut sorted = ids.clone();
            sorted.sort();
            assert_eq!(sorted, [0, 1, 5, 6]);
            // the quoted words score no clause of their own: 1000 for the
            // unquoted exact word + 1 per phrase word (+ BM25 parts),
            // the 2000 boost on line 6 only
            let score = |id: u64| r.scores().unwrap()[ids.iter().position(|&i| i == id).unwrap()];
            for id in [0, 1, 5] {
                assert!((1002.0..1012.0).contains(&score(id)), "line {id}: {}", score(id));
            }
            assert!((3002.0..3012.0).contains(&score(6)), "line 6: {}", score(6));
        } else {
            assert_eq!(r.notices(), [seforim_engine::NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string()]);
        }
    }
    assert_eq!(by_flavour[0], by_flavour[1]);
}

#[test]
fn cross_line_skips_line_edge_enumerators() {
    // Otzaria's content_range: the break joins content words; a trailing
    // enumerator of L and a leading one of L + 1 are skipped, for gaps and
    // for matching. One pair per book.
    const Q: &str = "\u{05e7}";
    let texts: Vec<String> = vec![
        format!("{XF} {XA} {{{Q}}}"), // 0 | 1: phrase across {q} | (q)
        format!("({Q}) {XB} {XC}"),
        format!("{XF} {XA} (49):"), // 2 | 3: trailing number
        format!("{XB} {XC}"),
        format!("{XF} {XA}"), // 4 | 5: q only as an enumerator
        format!("({Q}) {XF}"),
        format!("{XF} {XA}"), // 6 | 7: q as a word (control)
        format!("{XF} {Q}"),
        format!("({Q})"), // 8 | 9: a line of only an enumerator
        format!("{XA} {XB}"),
    ];
    let books = [1, 1, 2, 2, 3, 3, 4, 4, 5, 5];
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| xline(i as u64, books[i], t, false)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let phrase = SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
            cross_line: true,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB} {XC}"))
        };
        assert_eq!(passing(&index, &phrase, &texts), vec![(0, true), (2, true)], "positions={positions}");
        let gap = SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
            cross_line: true,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XC}"))
        };
        assert_eq!(passing(&index, &gap, &texts), vec![(0, true), (2, true)], "positions={positions}");
        let anywhere = SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&format!("{XA} {Q}")) };
        // line 0 holds q in-line (its own enumerator: in-line words are not edge-limited)
        assert_eq!(passing(&index, &anywhere, &texts), vec![(0, false), (6, true)], "positions={positions}");
        let none = SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&format!("{Q} {XA}")) };
        assert!(!passing(&index, &none, &texts).iter().any(|&(id, _)| id == 8), "positions={positions}");
    }
}

#[test]
fn cross_line_deleted_next_line_and_in_line_wins() {
    let texts: Vec<String> = vec![format!("{XF} {XA}"), format!("{XB} {XF}"), format!("{XA} {XB}"), format!("{XB}")];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &docs);
    let o = SearchOptions {
        proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
        cross_line: true,
        ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
    };
    // line 2 is in-line (its next line also continues: in-line wins)
    assert_eq!(passing(&index, &o, &texts), vec![(0, true), (2, false)]);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(1);
    w.commit(None).unwrap();
    assert_eq!(passing(&index, &o, &texts), vec![(2, false)]);
}

/// A phrase continuing to the next line is found when the two lines sit in
/// different segments: even lines in one segment, odd lines in another,
/// every word on one line only. A span weight reports each slot's terms in
/// every segment, also after a slot with none there (issue #53).
#[test]
fn cross_line_phrase_across_segments_finds_every_pair() {
    // three-letter words of letters that never spell a Divine Name
    const LETTERS: [char; 18] = [
        '\u{05d1}', '\u{05d2}', '\u{05d3}', '\u{05d6}', '\u{05d7}', '\u{05d8}', '\u{05db}', '\u{05dc}', '\u{05de}',
        '\u{05e0}', '\u{05e1}', '\u{05e2}', '\u{05e4}', '\u{05e6}', '\u{05e7}', '\u{05e8}', '\u{05e9}', '\u{05ea}',
    ];
    let word = |n: usize| -> String { [n / 324 % 18, n / 18 % 18, n % 18].iter().map(|&i| LETTERS[i]).collect() };
    let texts: Vec<String> = (0..40).map(|i| format!("{} {}", word(2 * i + 400), word(2 * i + 401))).collect();
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for parity in [0, 1] {
            for d in docs.iter().filter(|d| d.line_id % 2 == parity) {
                w.add(d).unwrap();
            }
            w.commit(None).unwrap();
        }
        assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), 2, "one segment per parity");
        for i in 0..39usize {
            // line i's last word, then line i + 1's first
            let o = SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                cross_line: true,
                ..ftslib_query_syntax::opts_plain(&format!("{} {}", word(2 * i + 401), word(2 * i + 402)))
            };
            assert_eq!(passing(&index, &o, &texts), vec![(i as u64, true)], "positions={positions} pair {i}");
        }
    }
}

/// A cap first reached while the terms of every segment are collected (no
/// scorer walked the word: each segment lacks an earlier one) is reported,
/// and `decline_over_cap` declines on it (issue #53).
#[test]
fn cross_line_cap_reached_only_across_segments_is_reported() {
    let p = "\u{05d8}\u{05db}\u{05dc}";
    // line 0 (first segment) ends with A; line 1 (second one) is B + the
    // first form of p* (kept by the cap: equal lengths, then term order);
    // the other forms are on lines of their own
    let forms = ['\u{05d1}', '\u{05d2}', '\u{05d3}', '\u{05d6}', '\u{05d7}'].map(|c| format!("{p}{c}"));
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&xline(0, 1, XA, false)).unwrap();
        w.commit(None).unwrap();
        w.add(&xline(1, 1, &format!("{XB} {}", forms[0]), false)).unwrap();
        for (i, form) in forms.iter().enumerate().skip(1) {
            w.add(&xline(i as u64 + 1, 1, form, false)).unwrap();
        }
        w.commit(None).unwrap();
        assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), 2);
        let o = |cap: usize, decline_over_cap: bool| SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
            cross_line: true,
            max_expanded_terms: cap,
            decline_over_cap,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB} {p}*"))
        };
        for (cap, truncated) in [(0, false), (3, true)] {
            let r = index.search_options(&o(cap, false)).unwrap();
            assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![0], "positions={positions} cap={cap}");
            assert_eq!(r.truncated(), truncated, "positions={positions} cap={cap}");
            assert_eq!(index.search_options(&o(cap, true)).unwrap().info().declined, truncated, "positions={positions} cap={cap}");
        }
    }
}

/// A negative word over its cap is reported, and `decline_over_cap` declines
/// on it, also when no line matches in-line and only the cross-line pass asks
/// the negative query; on one segment and on two.
#[test]
fn cross_line_negative_over_its_cap_is_reported() {
    let p = "\u{05d8}\u{05db}\u{05dc}";
    let mut texts = vec![XA.to_string(), XB.to_string()];
    texts.extend(['\u{05d1}', '\u{05d2}', '\u{05d3}', '\u{05d6}', '\u{05d7}'].map(|c| format!("{p}{c}")));
    for (positions, segments) in [(true, 1), (true, 2), (false, 1), (false, 2)] {
        let label = format!("positions={positions} segments={segments}");
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for (i, text) in texts.iter().enumerate() {
            w.add(&xline(i as u64, 1, text, false)).unwrap();
            if i == 0 && segments == 2 {
                w.commit(None).unwrap();
            }
        }
        w.commit(None).unwrap();
        assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), segments);
        let o = |cap: usize, decline_over_cap: bool| {
            let mut o = SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                cross_line: true,
                max_expanded_terms: cap,
                decline_over_cap,
                exclude: Some(ExcludeOptions::default()),
                ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
            };
            o.terms.extend(ftslib_query_syntax::negative(&format!("{p}*")));
            o
        };
        for (cap, truncated) in [(0, false), (3, true)] {
            assert_eq!(passing(&index, &o(cap, false), &texts), vec![(0, true)], "{label} cap={cap}");
            assert_eq!(index.search_options(&o(cap, false)).unwrap().truncated(), truncated, "{label} cap={cap}");
            assert_eq!(index.search_options(&o(cap, true)).unwrap().info().declined, truncated, "{label} cap={cap}");
        }
    }
}

/// A same-section excluded phrase whose first word is on no line: its later
/// word's cap is still reported, and `decline_over_cap` declines on it.
#[test]
fn same_section_adjacent_negative_over_its_cap_is_reported() {
    let p = "\u{05d8}\u{05db}\u{05dc}";
    let mut texts = vec![XA.to_string()];
    texts.extend(['\u{05d1}', '\u{05d2}', '\u{05d3}', '\u{05d6}', '\u{05d7}'].map(|c| format!("{p}{c}")));
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions { positions: true, keep_marks: false }, &docs);
    let phrase = PhraseOptions { terms: ftslib_query_syntax::opts_plain(&format!("{XB} {p}*")).terms, ..Default::default() };
    for (cap, truncated) in [(0, false), (3, true)] {
        let o = |decline_over_cap: bool| {
            let mut o = SearchOptions {
                max_expanded_terms: cap,
                decline_over_cap,
                exclude: Some(ExcludeOptions {
                    phrase_alternatives: vec![phrase.clone()],
                    same_section: true,
                    same_section_adjacent: true,
                    ..Default::default()
                }),
                ..ftslib_query_syntax::opts_plain(XA)
            };
            o.terms.extend(ftslib_query_syntax::negative(XF));
            o
        };
        assert_eq!(passing(&index, &o(false), &texts), vec![(0, false)], "cap={cap}");
        assert_eq!(index.search_options(&o(false)).unwrap().truncated(), truncated, "cap={cap}");
        assert_eq!(index.search_options(&o(true)).unwrap().info().declined, truncated, "cap={cap}");
    }
}

/// Words anywhere on a pair, no two of the first ones on one line: an AND
/// stops before it walks the later words, on one segment too. The pair is
/// found, and the cap reported, whatever the words' order.
#[test]
fn cross_line_words_sharing_no_line_are_found_in_any_order() {
    let p = "\u{05d8}\u{05db}\u{05dc}";
    let mut texts = vec![format!("{XB} {p}\u{05d1}"), XA.to_string()];
    texts.extend(['\u{05d2}', '\u{05d3}', '\u{05d6}', '\u{05d7}'].map(|c| format!("{p}{c}")));
    let (a, b, c) = (XA.to_string(), XB.to_string(), format!("{p}*"));
    let orders = [[&a, &b, &c], [&a, &c, &b], [&b, &a, &c], [&b, &c, &a], [&c, &a, &b], [&c, &b, &a]];
    for (positions, segments) in [(true, 1), (true, 2), (false, 1), (false, 2)] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for (i, text) in texts.iter().enumerate() {
            w.add(&xline(i as u64, 1, text, false)).unwrap();
            if i == 0 && segments == 2 {
                w.commit(None).unwrap();
            }
        }
        w.commit(None).unwrap();
        assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), segments);
        for (n, order) in orders.iter().enumerate() {
            for (cap, truncated) in [(0, false), (3, true)] {
                let o = |decline_over_cap: bool| SearchOptions {
                    cross_line: true,
                    max_expanded_terms: cap,
                    decline_over_cap,
                    ..ftslib_query_syntax::opts_plain(&order.map(String::as_str).join(" "))
                };
                let label = format!("positions={positions} segments={segments} order={n} cap={cap}");
                assert_eq!(passing(&index, &o(false), &texts), vec![(0, true)], "{label}");
                assert_eq!(index.search_options(&o(false)).unwrap().truncated(), truncated, "{label}");
                assert_eq!(index.search_options(&o(true)).unwrap().info().declined, truncated, "{label}");
            }
        }
    }
}

/// The cross-line pass equals a brute-force text reference
/// (`_cross_line::oracle`: every line located alone, else joined with the
/// next one, on the texts): the passing hits, crossed or not, and the
/// counts, over an enumerated fixture (phrases, ordered / any-order
/// distances, proximity, words anywhere, partial matching, a negative, a
/// book filter, resume, no-cross lines, edge enumerators, a deleted line) on
/// both flavours and on one segment as built, then on layouts of one to five
/// segments built deterministically (one indexing thread, a commit per
/// segment: pairs across a segment boundary), one updated line in a segment of its own
/// (its neighbours' pairs cross segments both ways) and one build on three
/// indexing threads (consecutive lines in different segments: boundary
/// lines everywhere). Filler words keep some query words away from the line
/// edges (a slot counts on a side only near that edge). A rare word (and a
/// wildcard over its two forms, and over a common word's) beside common
/// ones, and at least 2 of 3 slots (the driving slots' union). Three words
/// that are found on two lines only, the first two sharing none. The
/// reference's words come from a search of its own (an index with one more
/// line, holding every word), never from the search it checks.
#[test]
fn cross_line_pass_equals_text_reference() {
    const Q: &str = "\u{05e7}";
    const XR: &str = "\u{05e1}\u{05e2}\u{05e4}";
    const FILL: &str = "\u{05e8}\u{05e9}\u{05ea}";
    let words = [XA, XB, XC, XF];
    // an enumerated corpus: every line 1-3 words, some edge enumerators
    let mut texts: Vec<String> = Vec::new();
    for i in 0..40usize {
        let n = 1 + i % 3;
        let mut line: Vec<String> = (0..n).map(|j| words[(i * 7 + j * 3 + i / 5) % 4].to_string()).collect();
        if i % 9 == 4 {
            line.insert(0, format!("({Q})"));
        }
        if i % 11 == 6 {
            line.push(format!("{{{Q}}}"));
        }
        // the rare word, at a line's start or end (two forms: `XR*`)
        if i % 7 == 2 {
            if i % 2 == 0 {
                line.insert(0, XR.to_string());
            } else {
                line.push(format!("{XR}\u{05e6}"));
            }
        }
        // a second form of a common word (`XA*`)
        if i % 4 == 3 {
            line.push(format!("{XA}\u{05e9}"));
        }
        // filler words: the query words further from the line's edges
        if i % 5 == 0 {
            (0..1 + i % 3).for_each(|_| line.insert(0, FILL.to_string()));
        }
        if i % 5 == 3 {
            (0..1 + i % 4).for_each(|_| line.push(FILL.to_string()));
        }
        texts.push(line.join(" "));
    }
    // words on these two lines only: `XT` and `XU` before `XS`
    const XS: &str = "\u{05d2}\u{05de}\u{05e8}";
    const XT: &str = "\u{05d3}\u{05e4}\u{05e1}";
    const XU: &str = "\u{05d6}\u{05e7}\u{05e0}";
    texts.push(format!("{XT} {XU}"));
    texts.push(XS.to_string());
    let docs: Vec<LineDoc> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| xline(i as u64, 1 + (i / 13) as u64, t, i % 10 == 7))
        .collect();
    let requests: Vec<SearchOptions> = {
        let base = |q: String| SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&q) };
        vec![
            SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XA} {XB}")) },
            SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
                ..base(format!("{XA} {XB} {XC}"))
            },
            SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![2] }), ..base(format!("{XC} {XA}")) },
            SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 1 }), ..base(format!("{XB} {XF}")) },
            SearchOptions { max_word_distance: Some(2), require_ordered: true, ..base(format!("{XA} {XC}")) },
            SearchOptions { max_word_distance: Some(1), ..base(format!("{XF} {XB}")) },
            base(format!("{XA} {XB} {XC}")),
            base(format!("{XA} {Q}")),
            SearchOptions { word_match: Some(seforim_engine::search::options::WordMatchSpec::AtLeast { count: 2 }), ..base(format!("{XA} {XB} {XC}")) },
            {
                let mut o = base(format!("{XA} {XB}"));
                o.terms.extend(ftslib_query_syntax::negative(XF));
                o
            },
            SearchOptions { books: Some(vec![2]), ..base(format!("{XB} {XC}")) },
            SearchOptions {
                after_position: Some(15),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                ..base(format!("{XC} {XB}"))
            },
            SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XR}* {XB}")) },
            SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XA}* {XR}*")) },
            SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 1] }),
                ..base(format!("{XB} {XR}* {XC}"))
            },
            SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 2 }), ..base(format!("{XR} {XF}")) },
            base(format!("{XA}* {XR}*")),
            SearchOptions { word_match: Some(seforim_engine::search::options::WordMatchSpec::AtLeast { count: 2 }), ..base(format!("{XR}* {XA} {XB}")) },
            SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![3] }), ..base(format!("{XA} {XC}")) },
            SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 3 }), ..base(format!("{XR}* {XB}")) },
            SearchOptions { max_word_distance: Some(4), require_ordered: true, ..base(format!("{XB} {XA}*")) },
            SearchOptions { max_word_distance: Some(3), ..base(format!("{XC} {XR}*")) },
            base(format!("{XS} {XT} {XU}")),
            SearchOptions {
                phrase_alternatives: vec![PhraseOptions { terms: vec![WordSpec::new(XA), WordSpec::new(XB)], ..Default::default() }],
                ..base(format!("{XS} {XT} {XU}"))
            },
        ]
    };
    let mut crossed = 0;
    // one more line, with every word: a search over it walks every slot, so
    // its session holds each slot's terms whatever the tested search skipped
    let all_words = xline(1000, 1000, &texts.join(" "), false);
    for positions in [true, false] {
        let reference_dir = tempfile::tempdir().unwrap();
        let every: Vec<LineDoc> = docs.iter().chain([&all_words]).cloned().collect();
        let reference = build(reference_dir.path(), IndexOptions { positions, keep_marks: false }, &every);
        // 1..=5 segments: the docs split in order into `parts` commits (one
        // indexing thread); then 3 indexing threads, one commit. `edited`:
        // line 21 deleted, line 9 updated (one segment more)
        for (parts, threads, edited) in
            [(1, 1, false), (1, 1, true), (2, 1, true), (3, 1, true), (4, 1, true), (5, 1, true), (1, 3, true)]
        {
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
            let mut w = index.writer(50_000_000, threads).unwrap();
            for chunk in docs.chunks(docs.len().div_ceil(parts)) {
                for d in chunk {
                    w.add(d).unwrap();
                }
                w.commit(None).unwrap();
            }
            if edited {
                w.delete(21);
                w.commit(None).unwrap();
                // line 9 updated: its new copy in a segment of its own
                w.delete(9);
                w.commit(None).unwrap();
                w.add(&docs[9]).unwrap();
                w.commit(None).unwrap();
            } else {
                assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), 1);
            }
            let live: Vec<&LineDoc> = docs.iter().filter(|d| !edited || d.line_id != 21).collect();
            for (n, o) in requests.iter().enumerate() {
                let mut r = index.search_options(o).unwrap();
                // the negative word, located on the line's text by a search of its own
                let mut negative = o.terms.iter().any(|t| t.options.exclude == Some(true)).then(|| {
                    index.search_options(&ftslib_query_syntax::opts_plain(XF)).unwrap().session
                });
                let in_scope = |l: &LineDoc| {
                    o.books.as_ref().is_none_or(|b| b.contains(&l.book_id))
                        && o.after_position.is_none_or(|a| l.position > a)
                        && negative.as_mut().is_none_or(|s| s.locate(&l.text).is_none())
                };
                let mut by_text = reference.search_options(o).unwrap().session;
                let want = super::_cross_line::oracle::text_hits(&mut by_text, &live, in_scope);
                let hits = r.hits.clone();
                let got: Vec<(u64, bool)> = hits
                    .iter()
                    .filter_map(|h| {
                        let next = h.next_line_id.map(|x| texts[x as usize].as_str());
                        r.session.locate_pair(&texts[h.line_id as usize], next).map(|s| (h.line_id, s.break_at.is_some()))
                    })
                    .collect();
                let what = format!("positions={positions} segments={parts} threads={threads} edited={edited} request {n}");
                assert_eq!(got, want, "{what}");
                crossed += want.iter().filter(|&&(_, c)| c).count();
                if positions {
                    // decided on the positions: every hit passes
                    assert_eq!(got.len(), hits.len(), "{what}");
                }
                // the counts when the index decided every hit (no text needed)
                if !r.count_needs_text() {
                    let c = r.counts();
                    assert!(c.exact, "{what}");
                    assert_eq!(c.total, want.len() as u64, "{what}");
                }
            }
        }
    }
    assert!(crossed > 50, "too few crossed pairs to compare: {crossed}");
}

/// Adds `lines` to `index` in one commit, after deleting `gone`.
fn cross_edit(index: &LineIndex, gone: &[u64], lines: &[LineDoc]) {
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.no_merges();
    gone.iter().for_each(|&id| w.delete(id));
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
}

/// The kept boundary lines follow every change, on one open index searched
/// after each: the hits equal the text reference with a deleted line, gaps
/// between books, a peer attached (a book going on into it), a line updated
/// in the library and in the peer, a line deleted from a segment read
/// before, a gap filled from another segment, a deleted and a live copy of
/// one position in one segment, two books' lines on the same positions in
/// one segment, the peer detached, one merged segment. Every line ends with
/// A and starts with B, so every pair of neighbours crosses.
#[test]
fn cross_line_boundary_lines_follow_every_change() {
    const SHORT: &str = "\u{05e8}\u{05e9}\u{05ea}";
    let full = format!("{XB} {XF} {XA}");
    let at = |id: u64, book: u64| xline(id, book, &full, false);
    let base = |q: String| SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&q) };
    let requests = [
        SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XA} {XB}")) },
        SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 0 }), ..base(format!("{XB} {XA}")) },
        SearchOptions { max_word_distance: Some(0), require_ordered: true, ..base(format!("{XA} {XB}")) },
        SearchOptions {
            books: Some(vec![5, 7]),
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
            ..base(format!("{XA} {XB}"))
        },
    ];
    for positions in [true, false] {
        let options = IndexOptions { positions, keep_marks: false };
        let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
        let reference = build(dirs[0].path(), options, &[xline(0, 1, &format!("{full} {SHORT}"), false)]);
        let library = LineIndex::create_sample(dirs[1].path(), options).unwrap();
        let peer = std::sync::Arc::new(LineIndex::create_sample(dirs[2].path(), options).unwrap());
        let mut live = std::collections::BTreeMap::<u64, LineDoc>::new();
        let check = |live: &std::collections::BTreeMap<u64, LineDoc>, pairs: usize, step: &str| {
            let lines: Vec<&LineDoc> = live.values().collect();
            for (n, o) in requests.iter().enumerate() {
                let what = format!("positions={positions} {step} request {n}");
                let mut by_text = reference.search_options(&SearchOptions { books: None, ..o.clone() }).unwrap().session;
                let in_scope = |l: &LineDoc| o.books.as_ref().is_none_or(|b| b.contains(&l.book_id));
                let want = super::_cross_line::oracle::text_hits(&mut by_text, &lines, in_scope);
                let mut r = library.search_options(o).unwrap();
                let hits = r.hits.clone();
                let got: Vec<(u64, bool)> = hits
                    .iter()
                    .filter_map(|h| {
                        let next = h.next_line_id.map(|x| live[&x].text.as_str());
                        r.session.locate_pair(&live[&h.line_id].text, next).map(|s| (h.line_id, s.break_at.is_some()))
                    })
                    .collect();
                assert_eq!(got, want, "{what}");
                if n == 0 {
                    assert_eq!(want.len(), pairs, "{what}");
                }
            }
        };
        // six books of 10 lines, 15 positions apart: 9 pairs each
        let docs: Vec<LineDoc> = (0..60).map(|i| at(i / 10 * 15 + i % 10, i / 10)).collect();
        cross_edit(&library, &[], &docs);
        live.extend(docs.into_iter().map(|d| (d.line_id, d)));
        check(&live, 54, "one segment");
        cross_edit(&library, &[20], &[]);
        live.remove(&20);
        check(&live, 52, "a line deleted");
        // book 5 (75..=84) goes on in the peer, then a book of its own
        let mine: Vec<LineDoc> = (85..90).map(|i| at(i, 5)).chain((200..206).map(|i| at(i, 7))).collect();
        cross_edit(&peer, &[], &mine);
        live.extend(mine.into_iter().map(|d| (d.line_id, d)));
        library.attach_peers(vec![peer.clone()]).unwrap();
        check(&live, 62, "a peer attached");
        // the new text ends without A: its pair with the next line goes
        let short = |id: u64, book: u64| xline(id, book, &format!("{XB} {SHORT}"), false);
        cross_edit(&library, &[5], &[short(5, 0)]);
        live.insert(5, short(5, 0));
        check(&live, 61, "a library line updated");
        cross_edit(&peer, &[202], &[at(202, 7)]);
        check(&live, 61, "a peer line updated");
        cross_edit(&library, &[33], &[]);
        live.remove(&33);
        check(&live, 59, "a line deleted from a segment already read");
        cross_edit(&library, &[], &[at(10, 0), at(11, 0)]);
        live.extend([10, 11].map(|i| (i, at(i, 0))));
        check(&live, 61, "a gap filled from another segment");
        // 47 written, deleted and written again in one commit
        {
            let mut w = library.writer(50_000_000, 1).unwrap();
            w.no_merges();
            for _ in 0..2 {
                w.delete(47);
                w.add(&at(47, 3)).unwrap();
            }
            w.commit(None).unwrap();
        }
        check(&live, 61, "a line written twice in one commit");
        library.attach_peers(Vec::new()).unwrap();
        let own: std::collections::BTreeMap<u64, LineDoc> =
            live.iter().filter(|(&id, _)| id < 85).map(|(&id, d)| (id, d.clone())).collect();
        check(&own, 51, "the peer detached");
        library.writer(50_000_000, 1).unwrap().merge_all().unwrap();
        check(&own, 51, "one merged segment");

        if !positions {
            continue; // the next line is only a candidate there
        }
        // two books' live lines on the same positions in one segment (an
        // update before its repack): 300, 300, 302 hide a gap from a
        // difference of ends; 301 is in another segment
        let twin = |id: u64, position: u64, book: u64| LineDoc { position, ..at(id, book) };
        cross_edit(&library, &[], &[twin(300, 300, 8), twin(400, 300, 9), twin(302, 302, 8)]);
        cross_edit(&library, &[], &[twin(301, 301, 9)]);
        let r = library.search_options(&requests[0]).unwrap();
        let got: Vec<(u64, Option<u64>)> =
            r.hits.iter().filter(|h| h.line_id >= 300).map(|h| (h.line_id, h.next_line_id)).collect();
        assert_eq!(got, vec![(400, Some(301))]);
    }
}

/// A search with a peer attached reads a position per boundary line, the
/// same number whatever the size of the library: each segment's positions
/// are read once, and again only when its deletes change.
#[test]
fn cross_line_boundary_reads_do_not_grow_with_the_index() {
    let text = format!("{XB} {XF} {XA}");
    let options = SearchOptions {
        proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
        cross_line: true,
        ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
    };
    let scoped = SearchOptions { books: Some(vec![90]), ..options.clone() };
    let mut per_search = Vec::new();
    for lines in [500u64, 5000] {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let library = LineIndex::create_sample(dirs[0].path(), IndexOptions::default()).unwrap();
        let docs: Vec<LineDoc> = (0..lines).map(|i| xline(i, i / 100, &text, false)).collect();
        cross_edit(&library, &[], &docs);
        // the positions the boundary lines of `o`'s search cost
        let reads = |o: &SearchOptions, hits: u64| {
            let before = library.boundary_position_reads();
            assert_eq!(library.search_options(o).unwrap().hits.len() as u64, hits);
            library.boundary_position_reads() - before
        };
        let pairs = lines - lines / 100;
        assert_eq!(reads(&options, pairs), 0, "one segment without deletes");
        // two personal books of 3 lines, far apart
        let peer = std::sync::Arc::new(LineIndex::create_sample(dirs[1].path(), IndexOptions::default()).unwrap());
        let mine: Vec<LineDoc> = (0..6u64).map(|i| xline((1 << 40) + (i / 3 << 22) + i % 3, 90 + i / 3, &text, false)).collect();
        cross_edit(&peer, &[], &mine);
        library.attach_peers(vec![peer.clone()]).unwrap();
        // every line once, then a read per boundary line: each segment's last, the first book's last
        assert_eq!(reads(&options, pairs + 4), lines + 6 + 3);
        let next = [reads(&options, pairs + 4), reads(&scoped, 2)];
        assert_eq!(next, [3, 3]);
        // the peer changes: its own lines are read again, never the library's
        cross_edit(&peer, &[mine[5].line_id], &[]);
        let changed = reads(&options, pairs + 3);
        assert_eq!(changed, 6 + 3);
        per_search.push((next, changed));
    }
    assert_eq!(per_search[0], per_search[1]);
}

/// Searches scoped to books read each segment's book column once, with a
/// large and a small peer attached, whatever the segments' sizes: again
/// neither by the same search nor by a line regex nor after a delete, only
/// for a new segment (an update, a merge) or after `release_memory`.
#[test]
fn scoped_searches_read_each_segments_books_once() {
    let text = format!("{XB} {XF} {XA}");
    let books = Some(vec![2, 90, 91]);
    let word = SearchOptions { books: books.clone(), cap_in_scope: true, ..ftslib_query_syntax::opts_plain(XA) };
    let line = SearchOptions { books, line_regex: Some(format!("/{XB} .* {XA}/")), ..Default::default() };
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let open = |i: usize| LineIndex::create_sample(dirs[i].path(), IndexOptions::default()).unwrap();
    let run = |from: u64, n: u64, book: u64| (from..from + n).map(|i| xline(i, book, &text, false)).collect::<Vec<_>>();
    let library = open(0);
    // books 1..=3, 40 lines each; a peer over half that size and a small one
    cross_edit(&library, &[], &(0..3u64).flat_map(|b| run(b * 40, 40, b + 1)).collect::<Vec<_>>());
    let (large, small) = (std::sync::Arc::new(open(1)), std::sync::Arc::new(open(2)));
    cross_edit(&large, &[], &run(10_000, 80, 90));
    cross_edit(&small, &[], &run(20_000, 10, 91));
    library.attach_peers(vec![large.clone(), small]).unwrap();
    // each search twice: the live lines of the three books, `reads` segments read in all
    let mut live: std::collections::BTreeSet<u64> = (40..80).chain(10_000..10_080).chain(20_000..20_010).collect();
    let check = |live: &std::collections::BTreeSet<u64>, reads: u64, step: &str| {
        let before = library.book_map_reads();
        for o in [&word, &line, &word, &line] {
            let hits: std::collections::BTreeSet<u64> =
                library.search_options(o).unwrap().hits.iter().map(|h| h.line_id).collect();
            assert_eq!(&hits, live, "{step}");
        }
        assert_eq!(library.book_map_reads() - before, reads, "{step}");
    };
    check(&live, 3, "first searches");
    check(&live, 0, "again");
    cross_edit(&large, &[10_005], &[]);
    live.remove(&10_005);
    check(&live, 0, "a peer's line deleted");
    cross_edit(&large, &[], &run(10_080, 5, 90));
    live.extend(10_080..10_085);
    check(&live, 1, "lines added to the peer");
    cross_edit(&library, &(40..80).collect::<Vec<_>>(), &run(500, 41, 2));
    live.retain(|&id| !(40..80).contains(&id));
    live.extend(500..541);
    check(&live, 1, "a library book updated");
    library.writer(50_000_000, 1).unwrap().merge_all().unwrap();
    check(&live, 1, "the library merged");
    library.release_memory().unwrap();
    check(&live, 4, "memory released");
}

/// A streamed cross-line search decides each chunk of in-line hits with its
/// own lines, the slots' docsets going on from chunk to chunk: its hits
/// equal one pass over every line (`SearchPaths::stream` off).
/// Period 3 (an in-line hit, then a pair across the break) and over 1,024
/// in-line hits: several chunks, each ending right before a pair's first
/// line.
#[test]
fn cross_line_streamed_chunks_equal_one_pass() {
    let texts: Vec<String> = (0..4200usize)
        .map(|i| match i % 3 {
            0 => format!("{XA} {XB}"),
            1 => format!("{XF} {XA}"),
            _ => format!("{XB} {XF}"),
        })
        .collect();
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1 + (i / 700) as u64, t, false)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for d in &docs {
        w.add(d).unwrap();
    }
    w.commit(None).unwrap();
    let base = |q: String| SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&q) };
    let requests = [
        SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XA} {XB}")) },
        SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 1 }), ..base(format!("{XB} {XA}")) },
        base(format!("{XA} {XB}")),
    ];
    for (n, o) in requests.iter().enumerate() {
        let request = o.to_request(false).unwrap();
        index.set_search_paths(seforim_engine::SearchPaths::default());
        let mut s = index.search_streaming(&request, None).unwrap();
        while !s.pull(s.hits.len() + 1, Some(std::time::Duration::from_secs(10))).unwrap() {}
        index.set_search_paths(seforim_engine::SearchPaths { stream: false, ..Default::default() });
        let one = index.search(&request).unwrap();
        let got: Vec<(u64, Option<u64>)> = s.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect();
        let want: Vec<(u64, Option<u64>)> = one.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect();
        assert_eq!(got, want, "request {n}");
        // every pair line (1 mod 3) crosses, but a book's last line (1399, 3499)
        let crossed = got.iter().filter(|h| h.0 % 3 == 1 && h.1.is_some()).count();
        assert_eq!(crossed, 1398, "request {n}");
    }
    index.set_search_paths(seforim_engine::SearchPaths::default());
}

/// Two common slots over a large index (102,000 lines, a no-cross line
/// every 997): the streamed search equals one pass, and every pair line
/// but the no-cross ones and a book's last line crosses.
#[test]
fn cross_line_common_slots_streamed_equal_one_pass() {
    let texts: Vec<String> = (0..102_000usize)
        .map(|i| match i % 3 {
            0 => format!("{XA} {XF} {XB}"),
            1 => format!("{XF} {XA}"),
            _ => format!("{XB} {XF}"),
        })
        .collect();
    let docs: Vec<LineDoc> =
        texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1 + (i / 5000) as u64, t, i % 997 == 5)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(200_000_000, 1).unwrap();
    for d in &docs {
        w.add(d).unwrap();
    }
    w.commit(None).unwrap();
    let base = |q: String| SearchOptions { cross_line: true, ..ftslib_query_syntax::opts_plain(&q) };
    for (n, o) in [
        SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..base(format!("{XA} {XB}")) },
        SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 1 }), ..base(format!("{XB} {XA}")) },
    ]
    .iter()
    .enumerate()
    {
        let request = o.to_request(false).unwrap();
        let mut got = Vec::new();
        for stream in [true, false] {
            index.set_search_paths(seforim_engine::SearchPaths { stream, ..Default::default() });
            let mut s = index.search_streaming(&request, None).unwrap();
            while !s.pull(s.hits.len() + 1, Some(std::time::Duration::from_secs(60))).unwrap() {}
            got.push(s.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect::<Vec<_>>());
        }
        assert!(got.iter().all(|g| *g == got[0]), "request {n}");
        let crossed = got[0].iter().filter(|h| h.1.is_some()).count();
        assert!(crossed > 30_000, "request {n}: {crossed}");
    }
    index.set_search_paths(seforim_engine::SearchPaths::default());
}

/// A scan's first 1024 candidates are read in parts (64, doubling), or at once when each chunk is
/// decided on its positions: whatever the number of candidates (at a
/// chunk's end, one before, one after) and however many hits the host asks at once, the streamed
/// list is the list collected whole, with and without a decision per chunk, cross-line pairs, and
/// in catalog and generation order.
#[test]
fn streamed_scan_equals_the_whole_list_at_every_chunk_edge() {
    let sizes = [1usize, 63, 64, 65, 191, 192, 193, 448, 449, 1024, 1500];
    // book k: sizes[k] lines with both words side by side, each before a line that ends with A
    // and one that starts with B (a pair across the break)
    let mut docs = Vec::new();
    for (k, &n) in sizes.iter().enumerate() {
        for _ in 0..n {
            for text in [format!("{XA} {XB}"), format!("{XF} {XA}"), format!("{XB} {XF} {XA}")] {
                docs.push(xline(docs.len() as u64, k as u64, &text, false));
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for d in &docs {
        w.add(d).unwrap();
    }
    w.commit(None).unwrap();
    let base = |q: String| ftslib_query_syntax::opts_plain(&q);
    let near = Some(ProximitySpec::Ordered { gaps: vec![0] });
    let searches = [
        base(format!("{XA} {XB}")),
        // the third line of each three is a candidate its positions reject
        SearchOptions { max_word_distance: Some(0), require_ordered: true, ..base(format!("{XA} {XB}")) },
        SearchOptions { proximity: near, cross_line: true, ..base(format!("{XA} {XB}")) },
        SearchOptions { order: ResultsOrder::Generation, book_generations: vec![(3, 1), (9, 1), (6, 0)], ..base(XB.to_string()) },
    ];
    for (n, o) in searches.iter().enumerate() {
        let scopes = (0..sizes.len() as u64).map(|b| Some(vec![b])).chain([None]);
        for books in scopes {
            let request = SearchOptions { books: books.clone(), ..o.clone() }.to_request(false).unwrap();
            index.set_search_paths(SearchPaths { stream: false, ..Default::default() });
            let whole = index.search(&request).unwrap();
            index.set_search_paths(SearchPaths::default());
            let want: Vec<(u64, Option<u64>)> = whole.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect();
            assert!(!want.is_empty());
            for step in [1usize, 50, 64, 65, 700, usize::MAX] {
                let mut s = index.search_streaming(&request, None).unwrap();
                // (a cross-line chunk holds its pairs beside its 64 candidates; search 1 is decided)
                let most = if n == 1 { 1024 } else if o.cross_line { 129 } else { 64 };
                assert!(s.hits.len() <= most, "search {n}: first chunk {}", s.hits.len());
                while !s.pull(s.hits.len().saturating_add(step), None).unwrap() {}
                let got: Vec<(u64, Option<u64>)> = s.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect();
                assert_eq!(got, want, "search {n}, books {books:?}, step {step}");
            }
        }
    }
}

/// The 9,000 lines of the streamed orders' tests: books of 100 lines, then 20 books of 100 whose
/// lines alternate by tens (their doc ranges overlap).
fn order_lines() -> Vec<LineDoc> {
    (0..9_000u64)
        .map(|i| {
            let text = match (i * i + i / 7) % 5 {
                0 => format!("{XA} {XB}"),
                1 => format!("{XF} {XA}"),
                2 => format!("{XB} {XF} {XA}"),
                3 => format!("{XB} {XC}"),
                _ => XF.to_string(),
            };
            let book = if i < 7_000 { i / 100 } else { 100 + (i / 1_000) * 10 + (i / 10) % 10 };
            xline(i, book, &text, false)
        })
        .collect()
}

/// `lines` as one segment; or as three with updated and deleted lines; or so with every ninth book
/// in an attached index.
fn order_layout(dir: &std::path::Path, options: IndexOptions, lines: &[LineDoc], layout: usize) -> LineIndex {
    if layout == 0 {
        return build_one_segment(dir, options, lines);
    }
    let theirs = |l: &LineDoc| layout == 2 && l.book_id % 9 == 4;
    let part = |keep: &dyn Fn(u64) -> bool| -> Vec<LineDoc> {
        lines.iter().filter(|l| !theirs(l) && keep(l.line_id)).cloned().collect()
    };
    let index = LineIndex::create_sample(&dir.join("library"), options).unwrap();
    // every eleventh line first as a text of no search, updated by the second commit
    let mut first = part(&|i| i % 7 != 3);
    first.iter_mut().filter(|l| l.line_id % 11 == 5).for_each(|l| l.text = XF.to_string());
    cross_edit(&index, &[], &first);
    let updated = part(&|i| i % 7 != 3 && i % 11 == 5);
    cross_edit(&index, &updated.iter().map(|l| l.line_id).collect::<Vec<_>>(), &updated);
    cross_edit(&index, &(0..9_000).filter(|i| i % 31 == 9).collect::<Vec<_>>(), &part(&|i| i % 7 == 3 && i % 31 != 9));
    if layout == 2 {
        let peer = LineIndex::create_sample(&dir.join("peer"), options).unwrap();
        cross_edit(&peer, &[], &lines.iter().filter(|l| theirs(l)).cloned().collect::<Vec<_>>());
        index.attach_peers(vec![std::sync::Arc::new(peer)]).unwrap();
    }
    index
}

/// Catalog and generation order, streamed, equal the one-pass list (hits, their order, their next
/// lines, the counts) on one segment, on several with deletes and with an attached index; plain,
/// decided by distance and across lines; whole, within books and resumed; with a few large
/// generations and with one per book (bands of generations sorted together, the last ones past the
/// first band). Catches: segments read one after the other instead of merged by position, a
/// group's scan or cross-line pass starting where the last group's ended, a pair whose line is in
/// another group's book, a band handed out unsorted, a generation left out between bands.
#[test]
fn streamed_orders_equal_one_pass_on_every_layout() {
    let lines = order_lines();
    let few: Vec<(u64, u32)> = (0..300u64).filter(|b| b % 10 != 0).map(|b| (b, if b < 45 { 2 } else { (b % 2) as u32 })).collect();
    let each: Vec<(u64, u32)> = (0..300u64).filter(|b| b % 10 != 0).map(|b| (b, ((b * 77) % 301) as u32)).collect();
    let orders =
        [(ResultsOrder::Catalog, Vec::new()), (ResultsOrder::Generation, few), (ResultsOrder::Generation, each)];
    let base = |q: String| ftslib_query_syntax::opts_plain(&q);
    let near = || Some(ProximitySpec::Ordered { gaps: vec![0] });
    for positions in [true, false] {
        let options = IndexOptions { positions, keep_marks: false };
        let mut searches = vec![base(XB.to_string()), SearchOptions { proximity: near(), ..base(format!("{XA} {XB}")) }];
        if positions {
            searches.push(SearchOptions { proximity: near(), cross_line: true, ..base(format!("{XA} {XB}")) });
            let any = Some(ProximitySpec::AnyOrder { distance: 1 });
            searches.push(SearchOptions { proximity: any, cross_line: true, ..base(format!("{XC} {XA}")) });
        }
        for layout in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let index = order_layout(dir.path(), options, &lines, layout);
            for (n, search) in searches.iter().enumerate() {
                for (k, (order, generations)) in orders.iter().enumerate() {
                    let books: Vec<u64> = (0..300).filter(|b| b % 3 != 0).collect();
                    for (books, after_position) in [(None, None), (Some(books), None), (None, Some(4_321))] {
                        let o = SearchOptions {
                            order: *order,
                            book_generations: generations.clone(),
                            books,
                            after_position,
                            ..search.clone()
                        };
                        let at = format!("positions {positions}, layout {layout}, search {n}, order {k}, books {}, after {after_position:?}", o.books.is_some());
                        let request = o.to_request(false).unwrap();
                        index.set_search_paths(SearchPaths { stream: false, ..Default::default() });
                        let whole = index.search(&request).unwrap();
                        index.set_search_paths(SearchPaths::default());
                        let ids = |r: &SearchResult| r.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect::<Vec<_>>();
                        assert!(whole.hits.len() > 50, "{at}: {}", whole.hits.len());
                        assert!(!o.cross_line || whole.hits.iter().any(|h| h.next_line_id.is_some()), "{at}");
                        let mut s = index.search_streaming(&request, None).unwrap();
                        while !s.pull(s.hits.len() + 700, None).unwrap() {}
                        assert_eq!(ids(&s), ids(&whole), "{at}");
                        assert_eq!(s.counts(), whole.counts(), "{at}");
                    }
                }
            }
        }
    }
}

/// Two books' lines on the same positions in one segment (an update before its repack): each line
/// comes once, though every chunk of 64, 128, ... hits would end between two lines of one position,
/// the second an in-line hit that also goes on to its next line. Catches: a chunk cut inside a
/// position, whose second line goes out as a cross-line pair and again as the next chunk's hit.
#[test]
fn streamed_chunks_never_cut_between_lines_of_one_position() {
    // position 0 has one line, the others two; a position's second line is of the book whose line
    // is the first of the next position, so the two are neighbours in the segment
    let full = format!("{XB} {XA} {XB} {XA}");
    let at = |position: u64, book: u64| LineDoc { position, ..xline(position + (book - 8) * 10_000, book, &full, false) };
    let mut lines = vec![at(0, 8)];
    for p in 1..3_000u64 {
        let first = 8 + p % 2;
        lines.extend([at(p, first), at(p, 17 - first)]);
    }
    let dir = tempfile::tempdir().unwrap();
    let index = build_one_segment(dir.path(), IndexOptions::default(), &lines);
    for (order, book_generations) in [(ResultsOrder::Catalog, vec![]), (ResultsOrder::Generation, vec![(8, 1), (9, 1)])] {
        let o = SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
            cross_line: true,
            order,
            book_generations,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
        };
        let request = o.to_request(false).unwrap();
        index.set_search_paths(SearchPaths { stream: false, ..Default::default() });
        let whole = index.search(&request).unwrap();
        index.set_search_paths(SearchPaths::default());
        let streamed = index.search(&request).unwrap();
        let ids = |r: &SearchResult| r.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect::<Vec<_>>();
        assert_eq!(whole.hits.len(), lines.len(), "{order:?}");
        assert_eq!(ids(&streamed), ids(&whole), "{order:?}");
    }
}

/// The first page of a catalog or generation order reads a page's worth of candidates, not the
/// library: on one segment, on several, with an attached index, across lines, with one generation
/// per book. Every line matches; the candidates are counted ([`LineIndex::hits_read`]). Catches: an
/// order or a layout that goes back to collecting every hit before the first.
#[test]
fn a_first_page_reads_a_page_not_the_library() {
    const N: u64 = 40_000;
    let lines: Vec<LineDoc> = (0..N).map(|i| xline(i, i / 100, &format!("{XB} {XA}"), false)).collect();
    let part = |rest: u64| lines.iter().filter(|l| l.book_id % 4 == rest).cloned().collect::<Vec<_>>();
    let dir = tempfile::tempdir().unwrap();
    let one = build_one_segment(&dir.path().join("one"), IndexOptions::default(), &lines);
    let several = LineIndex::create_sample(&dir.path().join("several"), IndexOptions::default()).unwrap();
    (0..3).for_each(|k| cross_edit(&several, &[], &part(k)));
    let peer = LineIndex::create_sample(&dir.path().join("peer"), IndexOptions::default()).unwrap();
    cross_edit(&peer, &[], &part(3));
    several.attach_peers(vec![std::sync::Arc::new(peer)]).unwrap();
    let base = |q: String| ftslib_query_syntax::opts_plain(&q);
    let near = Some(ProximitySpec::Ordered { gaps: vec![0] });
    let searches = [
        base(XA.to_string()),
        SearchOptions { max_word_distance: Some(0), require_ordered: true, ..base(format!("{XB} {XA}")) },
        SearchOptions { proximity: near, cross_line: true, ..base(format!("{XB} {XA}")) },
    ];
    let each: Vec<(u64, u32)> = (0..N / 100).map(|b| (b, ((b * 77) % 401) as u32)).collect();
    let two: Vec<(u64, u32)> = (0..N / 100).map(|b| (b, u32::from(b % 2 == 0))).collect();
    let orders = [(ResultsOrder::Catalog, Vec::new()), (ResultsOrder::Generation, two), (ResultsOrder::Generation, each)];
    for (layout, index) in [("one", &one), ("several", &several)] {
        for (n, search) in searches.iter().enumerate() {
            for (k, (order, generations)) in orders.iter().enumerate() {
                let o = SearchOptions { order: *order, book_generations: generations.clone(), ..search.clone() };
                let before = index.hits_read();
                let mut s = index.search_streaming(&o.to_request(false).unwrap(), None).unwrap();
                let (page, read) = (s.hits.len(), index.hits_read() - before);
                // (one chunk of up to 1,024 candidates per segment, or the first band of 4,096)
                assert!(page > 0 && read <= 4_096, "{layout}, search {n}, order {k}: {read} candidates for {page} hits");
                assert!(s.pull(usize::MAX, None).unwrap());
                assert_eq!(s.hits.len() as u64, N, "{layout}, search {n}, order {k}");
            }
        }
    }
}

/// A search with no way of two words or more cannot cross a line: cross-line on is cross-line off,
/// hits, scores, counts, truncation and declines, in every order, on one segment and on two, with
/// and without positions.
#[test]
fn cross_line_with_one_word_equals_the_in_line_search() {
    let texts: Vec<String> = (0..900usize)
        .map(|i| match i % 4 {
            0 => format!("{XA} {XB}"),
            1 => format!("{XF} {XA}"),
            2 => format!("{XB} {XF}"),
            _ => format!("{XC} {XA}{XF}"),
        })
        .collect();
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, (i / 30) as u64, t, false)).collect();
    let generations: Vec<(u64, u32)> = (0..30u64).filter(|b| b % 4 != 0).map(|b| (b, ((b * 7) % 5) as u32)).collect();
    let one = || SearchRequest { groups: vec![word(XA, false)], ..Default::default() };
    let wild = || GroupSpec::Wildcard { pattern: format!("{XA}*"), ignore_quotes: false };
    let requests = [
        one(),
        SearchRequest { groups: vec![wild()], ..Default::default() },
        // the cap reached: truncated, or declined
        SearchRequest { groups: vec![wild()], max_expanded_terms: 1, ..Default::default() },
        SearchRequest { groups: vec![wild()], max_expanded_terms: 1, decline_over_cap: true, ..Default::default() },
        // any one of the words
        SearchRequest { groups: vec![word(XA, false), word(XB, false)], min_groups: Some(1), ..Default::default() },
        // a phrase alternative of one word; a negative word
        SearchRequest { phrase_alternatives: vec![vec![word(XB, false)]], ..one() },
        SearchRequest { exclude: Some(ExcludeSpec { groups: vec![word(XF, false)], ..Default::default() }), ..one() },
        SearchRequest { books: Some(vec![3, 4, 20]), after_position: Some(100), ..one() },
        // a word no line has
        SearchRequest { groups: vec![word(XC, false), word(&format!("{XC}{XC}"), false)], min_groups: Some(1), ..Default::default() },
        SearchRequest { groups: vec![word(&format!("{XC}{XC}"), false)], ..Default::default() },
    ];
    for positions in [true, false] {
        for segments in [1usize, 2] {
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
            let mut w = index.writer(50_000_000, 1).unwrap();
            for part in 0..segments {
                for d in docs.iter().filter(|d| d.line_id as usize % segments == part) {
                    w.add(d).unwrap();
                }
                w.commit(None).unwrap();
            }
            assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), segments);
            for (n, r) in requests.iter().enumerate() {
                for order in [ResultsOrder::Catalog, ResultsOrder::Generation, ResultsOrder::Relevance] {
                    let at = format!("positions={positions} segments={segments} request {n} {order:?}");
                    let off = SearchRequest { order, book_generations: generations.clone(), base_books: vec![2, 9], ..r.clone() };
                    let on = SearchRequest { cross_line: true, ..off.clone() };
                    let (a, b) = (index.search(&off).unwrap(), index.search(&on).unwrap());
                    let hits = |r: &SearchResult| r.hits.iter().map(|h| (h.line_id, h.position, h.book_id, h.next_line_id)).collect::<Vec<_>>();
                    assert_eq!(hits(&a), hits(&b), "{at}");
                    assert_eq!(a.scores(), b.scores(), "{at}");
                    assert_eq!((a.truncated(), a.info().declined, a.info().notices), (b.truncated(), b.info().declined, b.info().notices), "{at}");
                    assert_eq!(a.count_needs_text(), b.count_needs_text(), "{at}");
                    assert_eq!(index.count(&off, None).unwrap(), index.count(&on, None).unwrap(), "{at}");
                }
            }
            // generation order streams: the first page before the last hit
            if segments == 1 {
                let on = SearchRequest { cross_line: true, order: ResultsOrder::Generation, book_generations: generations.clone(), ..one() };
                let s = index.search_streaming(&on, None).unwrap();
                assert!(!s.hits.is_empty() && s.hits.len() <= 64, "positions={positions}: {}", s.hits.len());
            }
            // a phrase alternative of two words still crosses
            let phrase = SearchRequest { cross_line: true, phrase_alternatives: vec![vec![word(XF, false), word(XC, false)]], ..one() };
            assert!(index.search(&phrase).unwrap().hits.iter().any(|h| h.next_line_id.is_some()));
        }
    }
}

/// An index without the per-line data refuses cross-line matching, one word or several, a search
/// or a count; a word it does not hold finds nothing, no error.
#[test]
fn cross_line_with_one_word_still_needs_the_line_data() {
    let mut spec = seforim_engine::index::schema::sample_line_spec(true, false);
    spec.fields.retain(|f| !["line_first", "line_last", "line_flags"].contains(&f.name.as_str()));
    spec.roles.retain(|r, _| {
        !matches!(r, seforim_engine::index::schema::Role::FirstWord | seforim_engine::index::schema::Role::LastWord | seforim_engine::index::schema::Role::Flags)
    });
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&xline(0, 1, &format!("{XA} {XB}"), false)).unwrap();
    w.commit(None).unwrap();
    for words in [vec![XA], vec![XA, XB]] {
        let r = SearchRequest { groups: words.iter().map(|w| word(w, false)).collect(), cross_line: true, ..Default::default() };
        assert!(matches!(index.search(&r), Err(Error::Unsupported(_))), "{words:?}");
        assert!(matches!(index.count(&r, None), Err(Error::Unsupported(_))), "{words:?}");
        assert_eq!(index.search(&SearchRequest { cross_line: false, ..r }).unwrap().hits.len(), 1);
    }
    let none = SearchRequest { groups: vec![word(XC, false)], cross_line: true, ..Default::default() };
    assert_eq!(index.search(&none).unwrap().hits.len(), 0);
    assert_eq!(index.count(&none, None).unwrap().total, 0);
}

/// Resume after a position (FtsLib's `afterPosition`): cross-line hits
/// are bounded by their first line, like the in-line ones.
#[test]
fn resume_after_position_cross_line() {
    let texts: Vec<String> = vec![format!("{XF} {XA}"), format!("{XB} {XF}"), format!("{XA} {XB}"), format!("{XB}")];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let o = |after: Option<u64>| SearchOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
            cross_line: true,
            after_position: after,
            ..ftslib_query_syntax::opts_plain(&format!("{XA} {XB}"))
        };
        assert_eq!(passing(&index, &o(None), &texts), vec![(0, true), (2, false)]);
        assert_eq!(passing(&index, &o(Some(0)), &texts), vec![(2, false)]);
        assert_eq!(passing(&index, &o(Some(1)), &texts), vec![(2, false)]);
        assert_eq!(passing(&index, &o(Some(2)), &texts), vec![]);
        assert_eq!(index.search_options(&o(Some(2))).unwrap().hits.len(), 0);
    }
}

/// Scope keys as the hosts supply them (Otzaria's section rule, applied
/// here by `set_rule_scope_keys`): a heading line (`<h...`) opens a new
/// section and belongs to it; the lines before a book's first heading are
/// one section; a footnote line takes its anchor's section.
fn section_fixture() -> (Vec<String>, Vec<LineDoc>) {
    // book 1: S0 = lines 0..2 (A | B | F), S3 = lines 3..5 (heading F | A | C);
    // notes book 9 (fed right after its book, as the hosts do): line 6 (B),
    // a footnote of line 4 (in S3); book 2: line 7 (A B C); book 3: line 8 (A B)
    let texts: Vec<String> = vec![
        XA.to_string(),
        XB.to_string(),
        XF.to_string(),
        format!("<h2>{XF}</h2>"),
        XA.to_string(),
        XC.to_string(),
        XB.to_string(),
        format!("{XA} {XB} {XC}"),
        format!("{XA} {XB}"),
    ];
    let book = |i: usize| match i {
        6 => 9,
        7 => 2,
        8 => 3,
        _ => 1,
    };
    let mut docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, book(i), t, false)).collect();
    set_rule_scope_keys(&mut docs, &[(6, 4)].into());
    (texts, docs)
}

#[test]
fn same_section_follows_the_given_scope_keys() {
    let (texts, docs) = section_fixture();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let ids = |o: &SearchOptions| -> Vec<u64> { passing(&index, o, &texts).into_iter().map(|h| h.0).collect() };
        let same = |q: String| SearchOptions { same_section: true, ..ftslib_query_syntax::opts_plain(&q) };
        assert_eq!(ids(&same(format!("{XA} {XB}"))), vec![0, 1, 4, 6, 7, 8], "positions={positions}");
        // the heading belongs to the section it opens, not to the one before
        assert_eq!(ids(&same(format!("{XF} {XA}"))), vec![0, 2, 3, 4]);
        assert_eq!(ids(&same(format!("{XA} {XB} {XC}"))), vec![4, 5, 6, 7]);
        let two = SearchOptions { word_match: Some(WordMatchSpec::AtLeast { count: 2 }), ..same(format!("{XA} {XB} {XC}")) };
        assert_eq!(ids(&two), vec![0, 1, 4, 5, 6, 7, 8]);
        // negative scope: sections holding the negative word are dropped whole
        let neg = SearchOptions {
            exclude: Some(ExcludeOptions { same_section: true, ..Default::default() }),
            ..ftslib_query_syntax::opts_neg(XA, XC)
        };
        assert_eq!(ids(&neg), vec![0, 8]);
        assert!(!index.search_options(&neg).unwrap().count_needs_text());
    }
}

/// Each line's scope key as fed (`None` = the line's own id).
fn reference_sections(docs: &[LineDoc]) -> std::collections::HashMap<u64, u64> {
    docs.iter().map(|d| (d.line_id, d.scope_key.unwrap_or(d.line_id))).collect()
}

/// A brute-force same-section search over the texts: the lines holding a
/// word (whole-word, on the plain text) inside a section that holds at
/// least `min` of the words; minus the sections holding every `exclude`
/// word.
fn reference_same_section(docs: &[LineDoc], words: &[&str], min: usize, exclude: &[&str]) -> Vec<u64> {
    let sections = reference_sections(docs);
    let has = |d: &LineDoc, w: &str| {
        let plain = d.text.replace("<h2>", " ").replace("</h2>", " ");
        plain.split_whitespace().any(|t| t == w)
    };
    let mut words_in: std::collections::HashMap<u64, std::collections::HashSet<&str>> = Default::default();
    let mut excl_in: std::collections::HashMap<u64, std::collections::HashSet<&str>> = Default::default();
    for d in docs {
        for &w in words {
            if has(d, w) {
                words_in.entry(sections[&d.line_id]).or_default().insert(w);
            }
        }
        for &w in exclude {
            if has(d, w) {
                excl_in.entry(sections[&d.line_id]).or_default().insert(w);
            }
        }
    }
    let mut out: Vec<u64> = docs
        .iter()
        .filter(|d| {
            let s = sections[&d.line_id];
            words.iter().any(|w| has(d, w))
                && words_in.get(&s).map_or(0, |set| set.len()) >= min
                && (exclude.is_empty() || excl_in.get(&s).map_or(0, |set| set.len()) < exclude.len())
        })
        .map(|d| d.position)
        .collect();
    out.sort_unstable();
    out
}

/// Lines over four words and headings, several books and footnotes, fed
/// by several writers (a commit and a new writer every few lines: a
/// scope's lines spread over segments), each line with its scope key, and
/// searched against the brute-force reference.
#[test]
fn same_section_equals_a_brute_force_reference() {
    let words = [XA, XB, XC, XF];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut docs: Vec<LineDoc> = Vec::new();
    let mut anchors = std::collections::HashMap::new();
    let mut id = 0u64;
    for book in 1..=4u64 {
        let first_line = id;
        for _ in 0..25 {
            let r = next();
            let text = if r % 6 == 0 {
                format!("<h2>{}</h2>", words[(r >> 8) as usize % 4])
            } else {
                let n = 1 + (r >> 4) as usize % 2;
                (0..n).map(|k| words[(r >> (12 + 4 * k)) as usize % 4]).collect::<Vec<_>>().join(" ")
            };
            docs.push(xline(id, book, &text, false));
            id += 1;
        }
        // the book's notes book: footnotes of some of its lines
        for k in 0..4u64 {
            let r = next();
            let anchor = first_line + (r % 25);
            docs.push(xline(id, 100 + book, words[(r >> 8) as usize % 4], false));
            anchors.insert(id, anchor);
            let _ = k;
            id += 1;
        }
    }
    set_rule_scope_keys(&mut docs, &anchors);
    let texts: Vec<String> = docs.iter().map(|d| d.text.clone()).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        for chunk in docs.chunks(11) {
            let mut w = index.writer(50_000_000, 1).unwrap();
            for l in chunk {
                w.add(l).unwrap();
            }
            w.commit(None).unwrap();
        }
        let ids = |o: &SearchOptions| -> Vec<u64> { passing(&index, o, &texts).into_iter().map(|h| h.0).collect() };
        for (q, min) in [(vec![XA, XB], 2), (vec![XA, XC, XF], 3), (vec![XB, XC, XF], 2), (vec![XA, XB, XC, XF], 3)] {
            let o = SearchOptions {
                same_section: true,
                word_match: (min < q.len()).then_some(WordMatchSpec::AtLeast { count: min }),
                ..ftslib_query_syntax::opts_plain(&q.join(" "))
            };
            assert_eq!(ids(&o), reference_same_section(&docs, &q, min, &[]), "query {q:?} min {min} positions={positions}");
        }
        let neg = SearchOptions {
            exclude: Some(ExcludeOptions { same_section: true, ..Default::default() }),
            ..ftslib_query_syntax::opts_neg(XA, &format!("{XB} {XC}"))
        };
        assert_eq!(ids(&neg), reference_same_section(&docs, &[XA], 1, &[XB, XC]), "negative positions={positions}");
    }
}

#[test]
fn partial_modes_ignore_order_and_count_distinct_words() {
    // 0: B A (reverse order) | 1: A alone | 2: A C
    let texts: Vec<String> = vec![format!("{XB} {XA}"), XA.to_string(), format!("{XA} {XC}")];
    let docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 1, t, false)).collect();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let ids = |o: &SearchOptions| -> Vec<u64> { passing(&index, o, &texts).into_iter().map(|h| h.0).collect() };
        let ordered = |q: String, m: WordMatchSpec| SearchOptions {
            word_match: Some(m),
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0; 2] }),
            ..ftslib_query_syntax::opts_plain(&q)
        };
        // most of 2 = 2 and at least 2 need both words, in any order
        assert_eq!(ids(&ordered(format!("{XA} {XB}"), WordMatchSpec::MostWords)), vec![0], "positions={positions}");
        assert_eq!(ids(&ordered(format!("{XA} {XB}"), WordMatchSpec::AtLeast { count: 2 })), vec![0]);
        // a word typed twice counts once: A A B at least 2 = A and B
        assert_eq!(ids(&ordered(format!("{XA} {XA} {XB}"), WordMatchSpec::AtLeast { count: 2 })), vec![0]);
        assert_eq!(ids(&ordered(format!("{XA} {XA} {XB}"), WordMatchSpec::AnyWord)), vec![0, 1, 2]);
    }
}

// Otzaria's `scope_engine` fixture (otzaria_search_engine 5babbce,
// search_engine_tests.rs): one book, its lines in order. Otzaria's line id
// id_base + k is our line k - 1 (line id = position = ordinal), book 7.
// 0: h1 heading | 1: h2 heading (section A) | 2: S_EINO S_MITKAVEN S_BESHABAT
// 3: S_MITASEK S_BACHALAVIM | 4: h2 heading (section B) | 5: S_NADON ...
// 6: S_MITASEK ... S_EINO S_MITKAVEN ...
const S_MITKAVEN: &str = "\u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df}";
const S_MITASEK: &str = "\u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7}";
const S_BACHALAVIM: &str = "\u{05d1}\u{05d7}\u{05dc}\u{05d1}\u{05d9}\u{05dd}";
const S_NADON: &str = "\u{05e0}\u{05d3}\u{05d5}\u{05df}";
const S_BESHABAT: &str = "\u{05d1}\u{05e9}\u{05d1}\u{05ea}";

fn otzaria_scope_fixture() -> (Vec<String>, Vec<LineDoc>) {
    let texts: Vec<String> = vec![
        "<h1>\u{05e1}\u{05e4}\u{05e8} \u{05d4}\u{05d1}\u{05d3}\u{05d9}\u{05e7}\u{05d4}</h1>".into(),
        "<h2>\u{05e1}\u{05d9}\u{05de}\u{05df} \u{05d0}</h2>".into(),
        "\u{05d3}\u{05d9}\u{05df} \u{05d0}\u{05d9}\u{05e0}\u{05d5} \u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df} \u{05d1}\u{05e9}\u{05d1}\u{05ea}".into(),
        "\u{05d5}\u{05d3}\u{05d9}\u{05df} \u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7} \u{05d1}\u{05d7}\u{05dc}\u{05d1}\u{05d9}\u{05dd} \u{05d5}\u{05e2}\u{05e8}\u{05d9}\u{05d5}\u{05ea}".into(),
        "<h2>\u{05e1}\u{05d9}\u{05de}\u{05df} \u{05d1}</h2>".into(),
        "\u{05db}\u{05d0}\u{05df} \u{05e0}\u{05d3}\u{05d5}\u{05df} \u{05e8}\u{05e7} \u{05d1}\u{05de}\u{05dc}\u{05d0}\u{05db}\u{05ea} \u{05e9}\u{05d1}\u{05ea}".into(),
        "\u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7} \u{05d5}\u{05d2}\u{05dd} \u{05d0}\u{05d9}\u{05e0}\u{05d5} \u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df} \u{05d1}\u{05d0}\u{05d5}\u{05ea}\u{05d4} \u{05e9}\u{05d5}\u{05e8}\u{05d4}".into(),
    ];
    let mut docs: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| xline(i as u64, 7, t, false)).collect();
    set_rule_scope_keys(&mut docs, &Default::default());
    (texts, docs)
}

/// Runs `check` on the Otzaria scope fixture in both index flavours.
fn with_otzaria_scope(check: impl Fn(&LineIndex, &[String], bool)) {
    let (texts, docs) = otzaria_scope_fixture();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        check(&index, &texts, positions);
    }
}

fn scope_ids(index: &LineIndex, o: &SearchOptions, texts: &[String]) -> Vec<u64> {
    passing(index, o, texts).into_iter().map(|h| h.0).collect()
}

// Otzaria same_section_scope_matches_across_lines_under_one_heading (5babbce)
#[test]
fn otzaria_same_section_scope_matches_across_lines_under_one_heading() {
    with_otzaria_scope(|index, texts, positions| {
        let same = |q: String| SearchOptions { same_section: true, ..ftslib_query_syntax::opts_plain(&q) };
        assert_eq!(scope_ids(index, &same(format!("{S_MITKAVEN} {S_MITASEK}")), texts), vec![2, 3, 6], "positions={positions}");
        // the two words sit in different sections: no hit
        assert_eq!(scope_ids(index, &same(format!("{S_BESHABAT} {S_NADON}")), texts), Vec::<u64>::new(), "positions={positions}");
    });
}

// Otzaria same_section_negative_scope_excludes_whole_section (5babbce)
#[test]
fn otzaria_same_section_negative_scope_excludes_whole_section() {
    with_otzaria_scope(|index, texts, positions| {
        let neg = |ex: String| SearchOptions {
            same_section: true,
            exclude: Some(ExcludeOptions { same_section: true, ..Default::default() }),
            ..ftslib_query_syntax::opts_neg(S_MITKAVEN, &ex)
        };
        // section A holds both negative words (on line 3, not a hit line): dropped whole
        assert_eq!(scope_ids(index, &neg(format!("{S_MITASEK} {S_BACHALAVIM}")), texts), vec![6], "positions={positions}");
        // no section holds both negative words: nothing dropped
        assert_eq!(scope_ids(index, &neg(format!("{S_BACHALAVIM} {S_NADON}")), texts), vec![2, 6], "positions={positions}");
    });
}

// Otzaria same_section_scope_count_matches_search (5babbce)
#[test]
fn otzaria_same_section_scope_count_matches_search() {
    with_otzaria_scope(|index, texts, positions| {
        let o = SearchOptions { same_section: true, ..ftslib_query_syntax::opts_plain(&format!("{S_MITKAVEN} {S_MITASEK}")) };
        let mut r = index.search_options(&o).unwrap();
        let hit_texts: Vec<&str> = r.hits.iter().map(|h| texts[h.line_id as usize].as_str()).collect();
        if r.count_needs_text() {
            r.count_batch(&hit_texts).unwrap();
        }
        let c = r.counts();
        assert!(c.exact, "positions={positions}");
        assert_eq!(c.total, 3, "positions={positions}");
        assert_eq!(c.books, vec![(7, 3)], "positions={positions}");
    });
}

// Otzaria word_match_same_section_counts_distinct_words_per_section (5babbce)
#[test]
fn otzaria_word_match_same_section_counts_distinct_words_per_section() {
    with_otzaria_scope(|index, texts, positions| {
        let q = format!("{S_MITKAVEN} {S_BACHALAVIM} {S_NADON}");
        let mode = |m: WordMatchSpec| SearchOptions { same_section: true, word_match: Some(m), ..ftslib_query_syntax::opts_plain(&q.clone()) };
        // most of 3 = 2: section A has two words, section B has two
        assert_eq!(scope_ids(index, &mode(WordMatchSpec::MostWords), texts), vec![2, 3, 5, 6], "positions={positions}");
        // all three: no section holds them all
        assert_eq!(scope_ids(index, &mode(WordMatchSpec::AtLeast { count: 3 }), texts), Vec::<u64>::new(), "positions={positions}");
    });
}

// Otzaria any_word_in_section_scope_matches_lines_with_any_word (5babbce)
#[test]
fn otzaria_any_word_in_section_scope_matches_lines_with_any_word() {
    with_otzaria_scope(|index, texts, positions| {
        let o = SearchOptions {
            same_section: true,
            word_match: Some(WordMatchSpec::AnyWord),
            ..ftslib_query_syntax::opts_plain(&format!("{S_MITKAVEN} {S_BACHALAVIM}"))
        };
        assert_eq!(scope_ids(index, &o, texts), vec![2, 3, 6], "positions={positions}");
    });
}

/// Appendix H: words + flags end to end. `a >1 b`: b after a with at
/// most one word between; a pair without a gap has no limit (order kept);
/// a negative word with its own wildcard drops its lines.
#[test]
fn terms_with_flags_search() {
    let (a, b, c, x) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}", "\u{05D6}\u{05D7}");
    let texts = [
        format!("{a} {x} {b}"),             // 1
        format!("{a} {b} {c}"),             // 2
        format!("{b} {a}"),                 // 3
        format!("{a} {x} {x} {b}"),         // 4
        format!("{a} {b} {x} {x} {x} {c}"), // 5
        format!("{a} {b} {x}\u{05D8}"),     // 6
    ];
    let lines: Vec<LineDoc> = texts.iter().enumerate().map(|(i, t)| line(i as u64 + 1, i as u64, 1, t)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &lines);
    let ids = |terms: Vec<WordSpec>| -> Vec<u64> {
        let r = index.search_options(&SearchOptions { terms, ..Default::default() }).unwrap();
        r.hits.iter().map(|h| h.line_id).collect()
    };
    let w = |t: &str, gap: Option<u32>| {
        let mut s = WordSpec::new(t);
        s.options.gap_to_next = gap;
        s
    };
    assert_eq!(ids(vec![w(a, Some(1)), w(b, None)]), [1, 2, 5, 6]);
    assert_eq!(ids(vec![w(a, None), w(b, Some(0)), w(c, None)]), [2]);
    assert_eq!(ids(vec![w(a, None), w(b, None), w(c, None)]), [2, 5]);
    let mut neg = WordSpec::new(x);
    neg.options.exclude = Some(true);
    neg.options.wildcard = Some(format!("{x}*"));
    assert_eq!(ids(vec![w(a, None), w(b, None), neg]), [2, 3]);
}

/// Sets every line's `scope_key` by the rule the hosts apply
/// (Otzaria's sections, formerly the writer's): `docs` in feeding order,
/// `anchors` = a footnote line's anchor line by line id. A heading line
/// (`<h`) is its own key; an anchored line takes its anchor's key; any other
/// line takes the key of the plain line before it in the same group, else
/// its own id.
fn set_rule_scope_keys(docs: &mut [LineDoc], anchors: &std::collections::HashMap<u64, u64>) {
    let mut keys = std::collections::HashMap::new();
    let mut last: Option<(u64, u64)> = None;
    for d in docs {
        let anchor = anchors.get(&d.line_id);
        let key = match anchor {
            Some(anchor) => keys[anchor],
            None if d.text.starts_with("<h") => d.line_id,
            None => match last {
                Some((group, k)) if group == d.book_id => k,
                _ => d.line_id,
            },
        };
        if anchor.is_none() {
            last = Some((d.book_id, key));
        }
        keys.insert(d.line_id, key);
        d.scope_key = Some(key);
    }
}

// Issue #50 (Otzaria's review): words for the options below (escaped)
const I50_P: &str = "\u{05D0}\u{05D1}\u{05D2}";
const I50_Q: &str = "\u{05D3}\u{05D4}\u{05D5}";
const I50_R: &str = "\u{05D6}\u{05D7}\u{05D8}";
const I50_S: &str = "\u{05DB}\u{05DC}\u{05DD}";
const I50_T: &str = "\u{05E0}\u{05E1}\u{05E2}";
const I50_F: &str = "\u{05E4}\u{05E6}\u{05E7}";

/// NE-023: `LineIndex::count` gives a search's totals without its hits:
/// equal to the search's own exact counts (counted on the texts where they
/// decide), on both index flavours, with a book filter, negatives, a
/// phrase and a deleted line; inexact only where the texts decide.
#[test]
fn count_without_hits_equals_the_search_counts() {
    let (p, q, r, f) = (I50_P, I50_Q, I50_R, I50_F);
    let texts = [
        format!("{p} {q}"),
        format!("{p} {f} {q}"),
        format!("{q} {p}"),
        format!("{p} {r}"),
        format!("{r} {f}"),
        format!("{p} {q} {r}"),
        format!("{p}"),
        format!("{q} {f} {p} {q}"),
    ];
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<LineDoc> =
            texts.iter().enumerate().map(|(i, t)| line(i as u64, i as u64, 1 + i as u64 % 3, t)).collect();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &lines);
        // a deleted line is no hit and no count
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.delete(6);
        w.commit(None).unwrap();
        let plain = |s: String| ftslib_query_syntax::opts_plain(&s);
        let cases: Vec<SearchOptions> = vec![
            plain(p.to_string()),
            plain(format!("{p} {q}")),
            plain(format!("{p}*")),
            SearchOptions { books: Some(vec![2, 3]), ..plain(format!("{p} {q}")) },
            ftslib_query_syntax::opts_neg(p, r),
            plain(format!("\"{p} {q}\"")),
            SearchOptions { books: Some(vec![1]), ..plain(format!("\"{p} {q}\"")) },
            SearchOptions { order: ResultsOrder::Relevance, with_scores: true, ..plain(format!("{p} {q}")) },
        ];
        for o in cases {
            let c = index.count_options(&o, None).unwrap();
            let mut s = index.search_options(&SearchOptions { order: ResultsOrder::Catalog, with_scores: false, ..o.clone() }).unwrap();
            if s.count_needs_text() {
                let hit_texts: Vec<&str> = s.hits.iter().map(|h| texts[h.line_id as usize].as_str()).collect();
                s.count_batch(&hit_texts).unwrap();
            }
            let want = s.counts();
            assert!(want.exact);
            assert!(!c.declined && !c.truncated);
            if c.exact {
                assert_eq!((c.total, &c.books), (want.total, &want.books), "positions={positions} {o:?}");
            } else {
                // only where the texts decide: every candidate, an upper bound
                assert!(!positions && c.total >= want.total, "positions={positions} {o:?}");
            }
            // the plain AND / one word / book filter never need the texts
            if o.terms.iter().all(|t| t.options.exclude != Some(true) && t.options.phrase.is_none()) {
                assert!(c.exact, "positions={positions} {o:?}");
            }
            if positions {
                assert!(c.exact, "{o:?}");
            }
        }
    }
}

/// NE-015: `divine_name_spellings: false` searches the word as typed only.
#[test]
fn divine_name_spellings_can_be_turned_off() {
    // placeholder spellings only (never a Divine Name in test text)
    let qof = "\u{05D9}\u{05E7}\u{05D5}\u{05E7}";
    let dalet = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
    let docs = [line(1, 0, 1, &format!("{I50_P} {qof}")), line(2, 1, 1, &format!("{I50_P} {dalet}"))];
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let o = ftslib_query_syntax::opts_plain(qof);
        assert_eq!(located_ids(&index, &docs, &o), vec![1, 2], "positions={positions}");
        let off = SearchOptions { divine_name_spellings: false, ..o };
        assert_eq!(located_ids(&index, &docs, &off), vec![1], "positions={positions}");
        // a quoted phrase too
        let phrase = SearchOptions { divine_name_spellings: false, ..ftslib_query_syntax::opts_plain(&format!("\"{I50_P} {dalet}\"")) };
        assert_eq!(located_ids(&index, &docs, &phrase), vec![2], "positions={positions}");
    }
}

/// NE-019: `alternatives_as_phrases` searches a word's alternative of
/// several words as an adjacent, ordered phrase in the word's place; off,
/// each of its words joins the slot (today's results, unchanged).
#[test]
fn alternatives_of_several_words_as_phrases() {
    let (p, q, r, s, t, f) = (I50_P, I50_Q, I50_R, I50_S, I50_T, I50_F);
    let docs: Vec<LineDoc> = [
        format!("{p} {f}"),     // 0
        format!("{s} {t} {f}"), // 1
        format!("{s} {f} {t}"), // 2
        format!("{t} {s}"),     // 3
        format!("{f} {f}"),     // 4
        format!("{s} {t} {r}"), // 5
        format!("{s} {f} {t} {r}"), // 6
        format!("{p} {r}"),     // 7
        format!("{q} {q}"),     // 8
    ]
    .iter()
    .enumerate()
    .map(|(i, x)| line(i as u64, i as u64, 1, x))
    .collect();
    let with_alt = |q: &str| {
        let mut o = ftslib_query_syntax::opts_plain(q);
        o.terms[0].options.alternatives = vec![format!("{s} {t}").into()];
        o
    };
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let one = with_alt(p);
        assert_eq!(located_ids(&index, &docs, &one), vec![0, 1, 2, 3, 5, 6, 7], "positions={positions}");
        let phrase = SearchOptions { alternatives_as_phrases: true, ..one.clone() };
        assert_eq!(located_ids(&index, &docs, &phrase), vec![0, 1, 5, 7], "positions={positions}");
        // in order, adjacent: the phrase stands where the word stands
        let adjacent = SearchOptions { proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }), ..with_alt(&format!("{p} {r}")) };
        assert_eq!(located_ids(&index, &docs, &adjacent), vec![5, 6, 7], "positions={positions}");
        let adjacent_phrase = SearchOptions { alternatives_as_phrases: true, ..adjacent.clone() };
        assert_eq!(located_ids(&index, &docs, &adjacent_phrase), vec![5, 7], "positions={positions}");
        // the counts follow
        let c = index.count_options(&adjacent_phrase, None).unwrap();
        if c.exact {
            assert_eq!(c.total, 2, "positions={positions}");
        }
        // refused: any order, partial matching, same section
        for refused in [
            SearchOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 3 }), ..adjacent_phrase.clone() },
            SearchOptions { word_match: Some(WordMatchSpec::AtLeast { count: 1 }), ..adjacent_phrase.clone() },
            SearchOptions { same_section: true, ..adjacent_phrase.clone() },
        ] {
            assert!(matches!(refused.to_request(false), Err(Error::Unsupported(_))), "{refused:?}");
        }
        // no alternative of several words: the option changes nothing
        let mut single = ftslib_query_syntax::opts_plain(p);
        single.terms[0].options.alternatives = vec![q.into()];
        let single_on = SearchOptions { alternatives_as_phrases: true, ..single.clone() };
        assert_eq!(located_ids(&index, &docs, &single), located_ids(&index, &docs, &single_on));
        assert_eq!(located_ids(&index, &docs, &single_on), vec![0, 7, 8]);
    }
}

/// NE-009: with `same_section_adjacent`, a negative quoted phrase drops
/// only a section holding it adjacent and in order.
#[test]
fn same_section_negative_phrase_adjacent() {
    let (p, q, r, f) = (I50_P, I50_Q, I50_R, I50_F);
    let mut docs = vec![
        line(1, 0, 1, &format!("{p} {f}")),
        line(2, 1, 1, &format!("{q} {f} {r}")),
        line(3, 2, 1, &format!("{p} {f}")),
        line(4, 3, 1, &format!("{q} {r}")),
    ];
    docs[0].scope_key = Some(1);
    docs[1].scope_key = Some(1);
    docs[2].scope_key = Some(3);
    docs[3].scope_key = Some(3);
    let mut o = ftslib_query_syntax::opts_plain(p);
    for w in [q, r] {
        let mut n = WordSpec::new(w);
        n.options.exclude = Some(true);
        n.options.phrase = Some(1);
        o.terms.push(n);
    }
    o.exclude = Some(ExcludeOptions { same_section: true, ..Default::default() });
    let adjacent = SearchOptions {
        exclude: Some(ExcludeOptions { same_section: true, same_section_adjacent: true, ..Default::default() }),
        ..o.clone()
    };
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        // default: each negative word anywhere in the section drops it
        assert!(located_ids(&index, &docs, &o).is_empty(), "positions={positions}");
        if positions {
            assert_eq!(located_ids(&index, &docs, &adjacent), vec![1]);
        } else {
            assert!(index.search_options(&adjacent).is_err(), "needs positions");
        }
    }
}

/// NE-013: with `cap_in_scope`, a book filter's walk counts only the terms
/// found in its books: the cap and `truncated` are the filtered search's
/// own. Off, the cap counts the whole index (today's results).
#[test]
fn expansion_cap_follows_the_book_filter() {
    let p = I50_P;
    let mut docs: Vec<LineDoc> = ('\u{05D0}'..='\u{05EA}')
        .enumerate()
        .map(|(i, c)| line(i as u64, i as u64, 1, &format!("{p}{c} {I50_F}")))
        .collect();
    let n = docs.len() as u64;
    docs.push(line(n, n, 2, &format!("{p}\u{05EA}\u{05EA}\u{05EA}")));
    docs.push(line(n + 1, n + 1, 2, &format!("{p}\u{05E9}\u{05E9}\u{05E9} {I50_F}")));
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions { positions, keep_marks: false }, &docs);
        let o = SearchOptions { books: Some(vec![2]), max_expanded_terms: 5, ..ftslib_query_syntax::opts_plain(&format!("{p}*")) };
        let off = index.search_options(&o).unwrap();
        assert!(off.truncated(), "positions={positions}");
        assert!(off.hits.is_empty(), "the five shortest terms are book 1's");
        let scoped = SearchOptions { cap_in_scope: true, ..o.clone() };
        let on = index.search_options(&scoped).unwrap();
        assert!(!on.truncated(), "positions={positions}");
        assert_eq!(on.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![n, n + 1]);
        let c = index.count_options(&scoped, None).unwrap();
        assert_eq!((c.total, c.truncated), (2, false));
        // a scope with more terms than the cap is still truncated
        let all = SearchOptions { books: Some(vec![1, 2]), ..scoped.clone() };
        assert!(index.search_options(&all).unwrap().truncated());
        // no filter: the option changes nothing
        let plain = SearchOptions { books: None, ..o.clone() };
        let plain_on = SearchOptions { books: None, ..scoped };
        let ids = |o: &SearchOptions| index.search_options(o).unwrap().hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        assert_eq!(ids(&plain), ids(&plain_on));
    }
}

/// NE-027: `first_values` reads a column's first value per line id.
#[test]
fn first_values_per_hit() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &[line(5, 0, 7, I50_P), line(9, 1, 8, I50_P)]);
    let r = index.search_options(&ftslib_query_syntax::opts_plain(I50_P)).unwrap();
    let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
    assert_eq!(index.first_values("book_id", &ids).unwrap(), vec![7, 8]);
    assert_eq!(index.first_values("book_id", &[42]).unwrap(), vec![0]);
}

/// `line_ranges` (an in-book search): the lines of a book's range, the same
/// as the whole search filtered to them; `max_hits` counts only them; a
/// second segment (a per-book update's copy) and other books are left out.
#[test]
fn line_ranges_are_the_full_search_filtered() {
    let dir = tempfile::tempdir().unwrap();
    let w = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
    // books 1, 2, 3 of 10 lines each at positions 0..30; every line holds the word
    let lines: Vec<LineDoc> = (0..30u64).map(|i| line(1000 + i, i, 1 + i / 10, &format!("{w} {i}"))).collect();
    let index = build(dir.path(), IndexOptions::default(), &lines);
    let opts = |ranges: Option<Vec<(u64, u64, u64)>>| SearchOptions {
        line_ranges: ranges,
        ..ftslib_query_syntax::opts_plain(w)
    };
    let found = |o: SearchOptions| -> Vec<u64> { index.search_options(&o).unwrap().hits.iter().map(|h| h.line_id).collect() };
    let all = found(opts(None));
    assert_eq!(all.len(), 30);
    // book 2's lines 3..=6: positions 13..=16
    let want: Vec<u64> = all.iter().copied().filter(|id| (1013..=1016).contains(id)).collect();
    assert_eq!(found(opts(Some(vec![(2, 3, 6)]))), want);
    // two books, a range past the book's end, an empty range, an unknown book
    assert_eq!(
        found(opts(Some(vec![(3, 8, 50), (1, 0, 0), (2, 5, 4), (99, 0, 9)]))),
        vec![1000, 1028, 1029]
    );
    assert!(found(opts(Some(vec![]))).is_empty());
    // max_hits counts after the filter
    let capped = index
        .search_options(&SearchOptions { max_hits: Some(2), ..opts(Some(vec![(3, 0, 9)])) })
        .unwrap();
    assert_eq!(capped.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![1020, 1021]);
    // ANDed with position_ranges and books
    assert_eq!(found(SearchOptions { position_ranges: Some(vec![(14, 100)]), ..opts(Some(vec![(2, 3, 6)])) }), vec![1014, 1015, 1016]);
    assert!(found(SearchOptions { books: Some(vec![1]), ..opts(Some(vec![(2, 3, 6)])) }).is_empty());
    // book 2 written again in a new segment (its old copy deleted): its lines counted from its new first position
    let mut wr = index.writer(50_000_000, 1).unwrap();
    wr.delete_book(2).unwrap();
    for i in 0..10u64 {
        wr.add(&line(2000 + i, 100 + i, 2, &format!("{w} {i}"))).unwrap();
    }
    wr.commit(None).unwrap();
    index.reload().unwrap();
    assert_eq!(found(opts(Some(vec![(2, 3, 6)]))), vec![2003, 2004, 2005, 2006]);
    // the count takes the ranges too
    assert_eq!(index.count_options(&opts(Some(vec![(2, 3, 6)])), None).unwrap().total, 4);
}

/// An index with positions whose segment lost its positions file is refused
/// at the open with the rebuild error (tantivy would read it as empty and
/// every phrase search fail).
#[test]
fn missing_positions_file_needs_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions { positions: true, keep_marks: false }, &[line(1, 0, 1, "\u{05D0}\u{05D1}")]);
    drop(index);
    let pos: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "pos"))
        .collect();
    assert_eq!(pos.len(), 1);
    assert!(LineIndex::open(dir.path()).is_ok());
    std::fs::remove_file(&pos[0]).unwrap();
    let refused = LineIndex::open(dir.path()).err().expect("refused");
    assert_eq!(refused.kind(), seforim_engine::ErrorKind::NeedsRebuild);
    let err = refused.to_string();
    assert!(err.starts_with(NEEDS_REBUILD_PREFIX), "{err}");
    // an index without positions has none to lose
    let dir = tempfile::tempdir().unwrap();
    drop(build(dir.path(), IndexOptions { positions: false, keep_marks: false }, &[line(1, 0, 1, "\u{05D0}\u{05D1}")]));
    assert!(LineIndex::open(dir.path()).is_ok());
}

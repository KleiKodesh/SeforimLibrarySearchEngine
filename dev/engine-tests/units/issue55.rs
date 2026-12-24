//! Issue #55 fixes: one check each (negative quoted phrase, an alternative's
//! cap, quote-free wildcards, replace in place
//! after a rollback / an uncommitted close, the writer's merge policy after
//! a rollback).

use seforim_engine::*;

fn line(id: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position: id,
        book_id: 1 + id % 2,
        text: text.into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    }
}

fn build(dir: &std::path::Path, positions: bool, lines: &[LineDoc]) -> LineIndex {
    let index = LineIndex::create_sample(
        dir,
        IndexOptions {
            positions,
            keep_marks: false,
        },
    )
    .unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    index
}

fn ids(index: &LineIndex, json: &str) -> Vec<u64> {
    let o: SearchOptions = serde_json::from_str(json).unwrap();
    let mut v: Vec<u64> = index
        .search_options(&o)
        .unwrap()
        .hits
        .iter()
        .map(|h| h.line_id)
        .collect();
    v.sort_unstable();
    v
}

/// Item 23: a negative quoted phrase drops only the lines holding it as
/// typed (adjacent, in order); a mix with another negative word is refused.
#[test]
fn a_negative_quoted_phrase_drops_only_the_phrase() {
    for positions in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            positions,
            &[
                line(1, "תורה משה קבל מסיני"),
                line(2, "תורה קבל משה"),
                line(3, "תורה משה אז קבל"),
                line(4, "תורה בלבד"),
            ],
        );
        let q = r#"{"terms":[{"text":"תורה"},{"text":"משה","exclude":true,"phrase":1},{"text":"קבל","exclude":true,"phrase":1}]}"#;
        if positions {
            assert_eq!(ids(&index, q), vec![2, 3, 4]);
        } else {
            // without positions the phrase is checked on the text when each hit is located
            let o: SearchOptions = serde_json::from_str(q).unwrap();
            let mut r = index.search_options(&o).unwrap();
            let located = r.session.locate_many(&[
                "תורה משה קבל מסיני",
                "תורה קבל משה",
                "תורה משה אז קבל",
                "תורה בלבד",
            ]);
            let kept: Vec<bool> = located.iter().map(Option::is_some).collect();
            assert_eq!(kept, vec![false, true, true, true]);
        }
        let mixed = r#"{"terms":[{"text":"תורה"},{"text":"משה","exclude":true,"phrase":1},{"text":"קבל","exclude":true,"phrase":1},{"text":"אז","exclude":true}]}"#;
        let o: SearchOptions = serde_json::from_str(mixed).unwrap();
        assert!(index.search_options(&o).is_err(), "positions {positions}");
        // without the phrase id the words still count anywhere in the line
        let words = r#"{"terms":[{"text":"תורה"},{"text":"משה","exclude":true},{"text":"קבל","exclude":true}]}"#;
        assert_eq!(ids(&index, words), vec![4], "positions {positions}");
        let _ = &index;
    }
}

/// Item 24: a word's `max_expanded_terms` reaches its alternatives; a word
/// alternative's own value wins.
#[test]
fn a_words_cap_reaches_its_alternatives() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        false,
        &[
            line(1, "שלום"),
            line(2, "שמש"),
            line(3, "שבת"),
            line(4, "אחר"),
        ],
    );
    let all = r#"{"terms":[{"text":"קקק","alternatives":[{"text":"ש*","wildcard":"ש*"}]}]}"#;
    assert_eq!(ids(&index, all), vec![1, 2, 3]);
    let capped = r#"{"terms":[{"text":"קקק","max_expanded_terms":1,"alternatives":[{"text":"ש*","wildcard":"ש*"}]}]}"#;
    assert_eq!(ids(&index, capped).len(), 1);
    let own = r#"{"terms":[{"text":"קקק","max_expanded_terms":1,"alternatives":[{"text":"ש*","wildcard":"ש*","max_expanded_terms":0}]}]}"#;
    assert_eq!(ids(&index, own), vec![1, 2, 3]);
}

/// Item 25: without `exact_quotes` a wildcard and a `%` word match a term
/// by its quote-free form, as the plain word does.
#[test]
fn a_wildcard_never_finds_fewer_lines_than_the_word() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        false,
        &[
            line(1, "כתב רמב\"ם בהלכות"),
            line(2, "רמבם אחר"),
            line(3, "שונה"),
        ],
    );
    let word = ids(&index, r#"{"terms":[{"text":"רמבם"}]}"#);
    assert_eq!(word, vec![1, 2]);
    assert_eq!(
        ids(&index, r#"{"terms":[{"text":"רמבם*","wildcard":"רמבם*"}]}"#),
        word
    );
    assert_eq!(
        ids(
            &index,
            r#"{"terms":[{"text":"רמבם","ftslib_grammar":{"prefixes":true,"suffixes":true}}]}"#
        ),
        word
    );
    // exact quotes: as written only
    assert_eq!(
        ids(
            &index,
            r#"{"terms":[{"text":"רמבם*","wildcard":"רמבם*","exact_quotes":true}]}"#
        ),
        vec![2]
    );
}

fn all_ids(index: &LineIndex) -> Vec<u64> {
    index.reload().unwrap();
    let mut v: Vec<u64> = index
        .search(&SearchRequest {
            groups: vec![GroupSpec::Word {
                word: "שורה".into(),
                options: WalkOptionsSpec::default(),
            }],
            ..Default::default()
        })
        .unwrap()
        .hits
        .iter()
        .map(|h| h.line_id)
        .collect();
    v.sort_unstable();
    v
}

/// Item 84: a replace in place survives a rollback and a close without a
/// commit: the next commit holds only the new lines.
#[test]
fn replace_in_place_survives_rollback_and_uncommitted_close() {
    let dir = tempfile::tempdir().unwrap();
    let old = build(
        dir.path(),
        false,
        &[line(1, "שורה ישנה"), line(2, "שורה ישנה")],
    );
    // a create over the open index keeps it and replaces it at the next commit
    let new = LineIndex::create_sample(
        dir.path(),
        IndexOptions {
            positions: false,
            keep_marks: false,
        },
    )
    .unwrap();
    {
        let mut w = new.writer(50_000_000, 1).unwrap();
        w.add(&line(7, "שורה חדשה")).unwrap();
        w.rollback().unwrap();
        w.add(&line(8, "שורה חדשה")).unwrap();
        w.commit(None).unwrap();
    }
    assert_eq!(all_ids(&new), vec![8]);
    drop(old);
    drop(new);

    let dir = tempfile::tempdir().unwrap();
    let old = build(dir.path(), false, &[line(1, "שורה ישנה")]);
    let new = LineIndex::create_sample(
        dir.path(),
        IndexOptions {
            positions: false,
            keep_marks: false,
        },
    )
    .unwrap();
    {
        let mut w = new.writer(50_000_000, 1).unwrap();
        w.add(&line(7, "שורה חדשה")).unwrap();
        // closed without a commit
    }
    {
        let mut w = new.writer(50_000_000, 1).unwrap();
        w.add(&line(9, "שורה חדשה")).unwrap();
        w.commit(None).unwrap();
    }
    assert_eq!(all_ids(&new), vec![9]);
    drop(old);
}

/// Item 97: after a rollback a writer of a no-merge handle still never merges
/// on its own (the rollback keeps the writer's merge policy).
#[test]
fn a_rollback_keeps_the_writers_merge_policy() {
    let dir = tempfile::tempdir().unwrap();
    drop(build(dir.path(), false, &[line(1, "שורה")]));
    let index = LineIndex::open_ex(
        dir.path(),
        OpenFlags {
            no_merge: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(2, "שורה")).unwrap();
    w.rollback().unwrap();
    for id in 3..20 {
        w.add(&line(id, "שורה")).unwrap();
        w.commit(None).unwrap();
    }
    w.close_wait().unwrap();
    index.reload().unwrap();
    // the first commit + 17 more, each its own segment: none merged away
    assert_eq!(index.searcher().segment_readers().len(), 18);
}

/// Item 89: merge_all rewrites one segment that holds deleted lines.
#[test]
fn merge_all_purges_the_deletes_of_one_segment() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        false,
        &[line(1, "שורה"), line(2, "שורה"), line(3, "שורה")],
    );
    let w = index.writer(50_000_000, 1).unwrap();
    w.merge_all().unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(2);
    w.commit(None).unwrap();
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(index.searcher().segment_readers()[0].num_deleted_docs(), 1);
    w.merge_all().unwrap();
    index.reload().unwrap();
    let segments = index.searcher().segment_readers().to_vec();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].num_deleted_docs(), 0);
    assert_eq!(all_ids(&index), vec![1, 3]);
}

/// Items 85 / 86: a finished re-sort clears an earlier recorded repack, so
/// the next open does not rewrite the index back to the recorded order.
#[test]
fn a_resort_clears_an_earlier_repack_record() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(
        dir.path(),
        false,
        &[line(1, "שורה"), line(2, "שורה"), line(3, "שורה")],
    );
    index.record_background_merge(Some(vec![2, 1])).unwrap();
    assert!(index.background_merge_pending());
    let w = index.writer(50_000_000, 1).unwrap();
    w.resort_and_close(&[1, 2], None, None).unwrap();
    assert!(!index.background_merge_pending());
}

/// Item 69: find in an open text takes a paired reading typed among the
/// words as the text holds it, one position (both readings marked).
#[test]
fn find_in_text_takes_a_typed_paired_reading_as_one_position() {
    let text = "\u{05D0}\u{05D1} (\u{05D2}\u{05D3}) [\u{05D4}\u{05D5}] \u{05D6}\u{05D7}";
    let typed: [&[&str]; 2] = [
        &["\u{05D0}\u{05D1}", "(\u{05D2}\u{05D3})", "[\u{05D4}\u{05D5}]", "\u{05D6}\u{05D7}"],
        &["\u{05D0}\u{05D1} (\u{05D2}\u{05D3}) [\u{05D4}\u{05D5}] \u{05D6}\u{05D7}"],
    ];
    for words in typed {
        let p = PreparedQueryGroups::from_text_words(words, false, false);
        assert_eq!(p.group_count(), 3, "{words:?}");
        let marks = SnippetWindowLocator::new(8).find_all_matches(text, &p, true, false).to_vec();
        assert_eq!(marks.len() / 3, 4, "{words:?}: {marks:?}");
    }
    // without a paired reading every word is still its own group
    let p = PreparedQueryGroups::from_text_words(&["\u{05D0}\u{05D1}", "\u{05D6}\u{05D7}"], false, false);
    assert_eq!(p.group_count(), 2);
}

/// Item 75: autocomplete reads a line of parts as the index does: a phrase
/// and its continuation never span two parts.
#[test]
fn autocomplete_continues_no_phrase_into_the_next_part() {
    use seforim_engine::index::schema::{sample_line_spec, Role};
    use seforim_engine::inline_suggest::{CompletionOptions, CompletionStep};
    let texts = [
        join_parts("\u{05D0}\u{05D1} \u{05D2}\u{05D3}", &["\u{05D4}\u{05D5} \u{05D6}\u{05D7}"]),
        "\u{05D8}\u{05D9} \u{05DB}\u{05DC} \u{05DE}\u{05E0} \u{05E1}\u{05E2}".to_string(),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut spec = sample_line_spec(true, false);
    let text = spec.roles[&Role::Text].clone();
    let field = spec.fields.iter_mut().find(|f| f.name == text).unwrap();
    field.tokenizer = Some(HEBREW_PARTS_TOKENIZER_NAME.into());
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, t) in texts.iter().enumerate() {
        w.add(&LineDoc { line_id: 1 + i as u64, position: i as u64, book_id: 1, text: t.clone(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let complete = |typed: &str| {
        let mut s = index.completion(CompletionOptions::default());
        s.set_text(typed);
        loop {
            match s.next(&index, None).unwrap() {
                CompletionStep::NeedTexts { line_ids } => {
                    s.add_texts(line_ids.iter().map(|id| (*id, texts.get(*id as usize - 1).cloned())).collect::<Vec<_>>());
                }
                CompletionStep::Paused => {}
                done => return done,
            }
        }
    };
    // inside one line of one part: offered
    let CompletionStep::Found { completion } = complete("\u{05D8}\u{05D9} \u{05DB}\u{05DC} ") else { panic!("a one-part line completes") };
    assert_eq!(completion.words.join(" "), "\u{05DE}\u{05E0} \u{05E1}\u{05E2}");
    // the first part ends after the phrase: nothing from the note
    assert!(!matches!(complete("\u{05D0}\u{05D1} \u{05D2}\u{05D3} "), CompletionStep::Found { .. }));
}

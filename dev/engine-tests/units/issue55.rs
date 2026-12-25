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
        &[
            "\u{05D0}\u{05D1}",
            "(\u{05D2}\u{05D3})",
            "[\u{05D4}\u{05D5}]",
            "\u{05D6}\u{05D7}",
        ],
        &["\u{05D0}\u{05D1} (\u{05D2}\u{05D3}) [\u{05D4}\u{05D5}] \u{05D6}\u{05D7}"],
    ];
    for words in typed {
        let p = PreparedQueryGroups::from_text_words(words, false, false);
        assert_eq!(p.group_count(), 3, "{words:?}");
        let marks = SnippetWindowLocator::new(8)
            .find_all_matches(text, &p, true, false)
            .to_vec();
        assert_eq!(marks.len() / 3, 4, "{words:?}: {marks:?}");
    }
    // without a paired reading every word is still its own group
    let p = PreparedQueryGroups::from_text_words(
        &["\u{05D0}\u{05D1}", "\u{05D6}\u{05D7}"],
        false,
        false,
    );
    assert_eq!(p.group_count(), 2);
}

/// Item 75: autocomplete reads a line of parts as the index does: a phrase
/// and its continuation never span two parts.
#[test]
fn autocomplete_continues_no_phrase_into_the_next_part() {
    use seforim_engine::index::schema::{sample_line_spec, Role};
    use seforim_engine::inline_suggest::{CompletionOptions, CompletionStep};
    let texts = [
        join_parts(
            "\u{05D0}\u{05D1} \u{05D2}\u{05D3}",
            &["\u{05D4}\u{05D5} \u{05D6}\u{05D7}"],
        ),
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
        w.add(&LineDoc {
            line_id: 1 + i as u64,
            position: i as u64,
            book_id: 1,
            text: t.clone(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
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
                    s.add_texts(
                        line_ids
                            .iter()
                            .map(|id| (*id, texts.get(*id as usize - 1).cloned()))
                            .collect::<Vec<_>>(),
                    );
                }
                CompletionStep::Paused => {}
                done => return done,
            }
        }
    };
    // inside one line of one part: offered
    let CompletionStep::Found { completion } = complete("\u{05D8}\u{05D9} \u{05DB}\u{05DC} ")
    else {
        panic!("a one-part line completes")
    };
    assert_eq!(
        completion.words.join(" "),
        "\u{05DE}\u{05E0} \u{05E1}\u{05E2}"
    );
    // the first part ends after the phrase: nothing from the note
    assert!(!matches!(
        complete("\u{05D0}\u{05D1} \u{05D2}\u{05D3} "),
        CompletionStep::Found { .. }
    ));
}

/// Items 101, 105: a sidecar with a cycle in its wavelet tree, a broken C
/// table or a child count that does not add up is an Err at open (never an
/// endless recursion or a panic); a damaged rank block or row id passes the
/// open but fails `verify`, so a build replaces it.
#[test]
fn a_corrupt_fm_sidecar_is_an_error_never_a_panic() {
    let good =
        seforim_engine::index::fm_index::build(["אב", "בג", "גד", "דה", "אגד"].iter().copied())
            .unwrap();
    let fm = FmIndex::open(Box::new(good.clone())).unwrap();
    fm.verify().unwrap();
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let sigma = u32_at(&good, 8) as usize;
    let nodes = u32_at(&good, 16) as usize;
    let chars = if u32_at(&good, 32) & 2 != 0 { 4 } else { 2 };
    let c_at = 40 + chars * sigma;
    let nodes_at = c_at + 4 * (sigma + 1);
    let open = |b: Vec<u8>| FmIndex::open(Box::new(b)).map(|_| ());
    // a cycle: the root's left child is the root itself
    let mut cyclic = good.clone();
    let root = nodes_at + 24 * (nodes - 1);
    cyclic[root..root + 4].copy_from_slice(&((nodes - 1) as i32).to_le_bytes());
    assert!(open(cyclic).is_err());
    // the C table out of order
    let mut c_table = good.clone();
    c_table[c_at + 4..c_at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(open(c_table).is_err());
    // a node's bit count that its parent does not send it
    let mut count = good.clone();
    let first = nodes_at + 8;
    let n = u32_at(&count, first);
    count[first..first + 4].copy_from_slice(&(n + 1).to_le_bytes());
    assert!(open(count).is_err());
    // a rank block's running count changed: opens, fails verify
    let bitvectors = nodes_at + 24 * nodes;
    let mut rank = good.clone();
    let first_block_after = bitvectors + 64; // the second block of the first node, or the next node's first
    rank[first_block_after] ^= 0x55;
    if let Ok(fm) = FmIndex::open(Box::new(rank)) {
        assert!(fm.verify().is_err());
    }
}

/// Item 92: book deletes asked one after another are one delete, with the
/// same effect: every line of those books goes, a line added after them stays.
#[test]
fn book_deletes_together_keep_the_lines_added_after() {
    let dir = tempfile::tempdir().unwrap();
    let mut lines: Vec<LineDoc> = (1..=6).map(|i| line(i, "שורה")).collect();
    for (i, l) in lines.iter_mut().enumerate() {
        l.book_id = 10 + i as u64 % 3;
    }
    let index = build(dir.path(), false, &lines);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(10).unwrap();
    w.delete_book(11).unwrap();
    let mut again = line(7, "שורה");
    again.book_id = 10;
    w.add(&again).unwrap();
    w.delete_book(12).unwrap();
    w.commit(None).unwrap();
    assert_eq!(all_ids(&index), [7]);
}

/// Item 95: `terms` with a limit over several segments gives the first terms
/// of the unlimited answer, with the same counts.
#[test]
fn doc_terms_with_a_limit_over_segments() {
    use seforim_engine::index::documents::DocIndex;
    use seforim_engine::index::schema::SchemaSpec;
    let spec = r#"{"fields":[{"name":"id","type":"u64","indexed":true,"fast":true},
        {"name":"tags","type":"text","indexed":true}],"roles":{"key":"id"}}"#;
    let dir = tempfile::tempdir().unwrap();
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        for (i, tags) in ["aa ab ac", "ab ad", "aa ae af", "ag ab"]
            .iter()
            .enumerate()
        {
            w.add(&serde_json::json!({"id": i as u64 + 1, "tags": tags}))
                .unwrap();
            w.commit(None).unwrap(); // one segment each
        }
    }
    index.reload().unwrap();
    let all = index.terms("tags", "a", 0).unwrap();
    for limit in 1..=all.len() + 1 {
        assert_eq!(
            index.terms("tags", "a", limit).unwrap(),
            all[..limit.min(all.len())]
        );
    }
}

/// Items 81, 82: a second handle on a directory leaves the background merge
/// started through the first alone, at open and when it is dropped.
#[test]
fn a_second_handle_leaves_the_merge_alone() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), false, &[line(1, "שורה"), line(2, "שורה")]);
    {
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&line(3, "שורה")).unwrap();
        w.commit(None).unwrap();
    }
    assert!(index.start_background_merge(None).unwrap());
    let other = LineIndex::open(dir.path()).unwrap();
    drop(other);
    let read_only = LineIndex::open_read_only(dir.path()).unwrap();
    drop(read_only);
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(all_ids(&index), [1, 2, 3]);
}

/// The segment files of an index.
const SEGMENT_FILES: [&str; 6] = ["term", "idx", "pos", "fast", "fieldnorm", "store"];

/// One committed segment's doc store, overwritten: every merge of the segment
/// fails after it wrote its other files. Returns the file and its sound bytes.
/// Written in place, so the open maps see it too.
fn break_a_store(dir: &std::path::Path) -> (std::path::PathBuf, Vec<u8>) {
    let file = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "store"))
        .unwrap();
    let sound = std::fs::read(&file).unwrap();
    write_in_place(&file, &vec![0xffu8; sound.len()]);
    (file, sound)
}

fn write_in_place(file: &std::path::Path, bytes: &[u8]) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    f.write_all(bytes).unwrap();
}

/// The segments that have a file in `dir`.
fn segments_on_disk(dir: &std::path::Path) -> std::collections::BTreeSet<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| SEGMENT_FILES.iter().any(|s| x == *s))
        })
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// Item 79: a merge the writer started on its own that fails is the error of
/// `close_wait`; every commit is kept.
#[test]
fn close_wait_reports_a_failed_automatic_merge() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), false, &[line(1, "שורה")]);
    let mut w = index.writer(50_000_000, 1).unwrap();
    let (file, sound) = break_a_store(dir.path());
    for id in 2..=8 {
        w.add(&line(id, "שורה")).unwrap();
        w.commit(None).unwrap();
    }
    assert!(w.close_wait().is_err());
    write_in_place(&file, &sound);
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 8);
    assert_eq!(all_ids(&index), (1..=8).collect::<Vec<_>>());
    // the cause gone, the next writer merges them
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(9, "שורה")).unwrap();
    w.commit(None).unwrap();
    w.close_wait().unwrap();
    index.reload().unwrap();
    assert!(index.searcher().segment_readers().len() < 8);
    assert_eq!(all_ids(&index), (1..=9).collect::<Vec<_>>());
}

/// Item 79: a plain background merge that fails is reported and its record
/// stays, so the merge runs again once the cause is gone.
#[test]
fn a_failed_background_merge_keeps_its_record() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), false, &[line(1, "שורה")]);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(2, "שורה")).unwrap();
    w.commit(None).unwrap();
    w.close_wait().unwrap();
    let (file, sound) = break_a_store(dir.path());
    assert!(index.start_background_merge(None).unwrap());
    // the failure keeps the merge thread's error kind
    let failed = index.wait_background_merge().unwrap_err();
    assert_eq!(failed.kind(), ErrorKind::Damaged, "{failed}");
    assert!(
        failed.to_string().starts_with("background merge failed: "),
        "{failed}"
    );
    assert!(index.background_merge_pending());
    write_in_place(&file, &sound);
    assert!(index.start_background_merge(None).unwrap());
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(all_ids(&index), [1, 2]);
}

/// Item 87: a merge that fails for good is returned at once by both writers'
/// `merge_all`, and none of its partial files stays.
#[test]
fn a_failed_merge_all_leaves_no_partial_files() {
    use seforim_engine::index::documents::DocIndex;
    use seforim_engine::index::schema::SchemaSpec;
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), false, &[line(1, "שורה")]);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&line(2, "שורה")).unwrap();
    w.commit(None).unwrap();
    break_a_store(dir.path());
    let before = segments_on_disk(dir.path());
    assert!(w.merge_all().is_err());
    assert_eq!(segments_on_disk(dir.path()), before);

    let dir = tempfile::tempdir().unwrap();
    let spec =
        r#"{"fields":[{"name":"id","type":"u64","indexed":true,"fast":true,"stored":true}]}"#;
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    let mut w = index.writer(20_000_000, 1).unwrap();
    for id in [1, 2] {
        w.add(&serde_json::json!({ "id": id })).unwrap();
        w.commit(None).unwrap();
    }
    let (file, sound) = break_a_store(dir.path());
    let before = segments_on_disk(dir.path());
    assert!(w.merge_all().is_err());
    assert_eq!(segments_on_disk(dir.path()), before);
    // the cause gone, the same writer merges
    write_in_place(&file, &sound);
    w.merge_all().unwrap();
    assert_eq!(segments_on_disk(dir.path()).len(), 1);
}

/// Item 87: a merge is tried again only after an I/O error that may pass; a
/// full disk, damage and a failed merge thread are final.
#[test]
fn only_a_passing_io_error_is_tried_again() {
    use std::io::ErrorKind as K;
    let soon = |kind: K| {
        let io = Error::Io(kind.into()).may_pass_soon();
        let merge = Error::Tantivy(std::io::Error::from(kind).into()).may_pass_soon();
        assert_eq!(io, merge, "{kind:?}");
        io
    };
    for kind in [K::PermissionDenied, K::ResourceBusy, K::Interrupted] {
        assert!(soon(kind), "{kind:?}");
    }
    for kind in [
        K::StorageFull,
        K::QuotaExceeded,
        K::ReadOnlyFilesystem,
        K::InvalidData,
        K::NotFound,
    ] {
        assert!(!soon(kind), "{kind:?}");
    }
    let panicked = tantivy::TantivyError::SystemError("Merge thread panicked".into());
    assert!(!Error::Tantivy(panicked).may_pass_soon());
    assert!(!Error::Cancelled.may_pass_soon());
}

/// A failure told again, or with where it happened, keeps its kind and whether a retry may
/// pass: a stream's later pulls and a background merge's waiter read these.
#[test]
fn an_error_told_again_keeps_its_kind() {
    use seforim_engine::{Error, ErrorKind};
    use std::io::{Error as Io, ErrorKind as K};
    use tantivy::TantivyError as T;
    let io = |k: K| Error::Io(Io::new(k, "read"));
    let cases = [
        (io(K::PermissionDenied), ErrorKind::Passing, true),
        (io(K::StorageFull), ErrorKind::Passing, false),
        (io(K::NotFound), ErrorKind::Damaged, false),
        (
            Error::Io(Io::from_raw_os_error(2)),
            ErrorKind::Damaged,
            false,
        ),
        (
            Error::Tantivy(T::from(Io::new(K::TimedOut, "read"))),
            ErrorKind::Passing,
            true,
        ),
        (
            Error::Tantivy(T::SystemError("no thread".into())),
            ErrorKind::Passing,
            false,
        ),
        (
            Error::Tantivy(T::SchemaError("no field".into())),
            ErrorKind::Damaged,
            false,
        ),
        (Error::Busy("busy: held".into()), ErrorKind::Busy, false),
        (
            Error::SavedMatcher("old bytes".into()),
            ErrorKind::SavedMatcher,
            false,
        ),
        (
            Error::NeedsRebuild("old layout".into()),
            ErrorKind::NeedsRebuild,
            false,
        ),
        (Error::StaleResume, ErrorKind::StaleResume, false),
        (Error::Cancelled, ErrorKind::Cancelled, false),
        (Error::Unsupported("no".into()), ErrorKind::Other, false),
    ];
    for (error, kind, retry) in cases {
        let (again, within) = (error.clone(), error.within("the merge"));
        for (e, how) in [(&error, "itself"), (&again, "again"), (&within, "within")] {
            assert_eq!((e.kind(), e.may_pass_soon()), (kind, retry), "{how}: {e}");
        }
        assert_eq!(again.to_string(), error.to_string());
    }
    assert_eq!(
        Error::Unsupported("no".into())
            .within("the merge")
            .to_string(),
        "the merge: no"
    );
}

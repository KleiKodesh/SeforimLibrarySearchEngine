//! The tests of `seforim_engine::search::_regex::line::library`: Otzaria's
//! line kind of user regex over the whole library, the hits candidates the
//! texts decide.

use seforim_engine::*;

fn build(dir: &std::path::Path, options: IndexOptions, texts: &[(u64, &str)]) -> LineIndex {
    let index = LineIndex::create_sample(dir, options).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, (book, text)) in texts.iter().enumerate() {
        w.add(&LineDoc {
            line_id: 100 + i as u64,
            position: i as u64,
            book_id: *book,
            text: (*text).into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    index
}

const TEXTS: &[(u64, &str)] = &[
    (1, "שמע ישראל אמר משה"),
    (1, "ישראל שמע"),
    (1, "(א) שמע בני מוסר אביך"),
    (2, "אמר רבי שמע ישראל"),
    (2, "שמעון אמר ישראל"),
    (2, "ספר"),
    (3, "ספר תורה"),
    (3, "<b>שמע</b> ישראל"),
];

fn text_of<'a>(index_text: &[(u64, &'a str)], line_id: u64) -> &'a str {
    index_text[(line_id - 100) as usize].1
}

/// The matching lines of a line regex (ids) and the counts, fed as a host does.
fn run(index: &LineIndex, options: SearchOptions) -> (Vec<u64>, HitCounts, usize) {
    let mut r = index.search_options_streaming(&options, None).unwrap_or_else(|e| panic!("{:?}: {e}", options.line_regex));
    r.pull(usize::MAX, None).unwrap();
    assert!(r.count_needs_text(), "a line regex is decided by the texts");
    assert!(r.session.is_line_regex());
    let texts: Vec<&str> = r.hits.iter().map(|h| text_of(TEXTS, h.line_id)).collect();
    let snippets = r.session.try_locate_many(&texts).unwrap();
    let matched: Vec<u64> = r.hits.iter().zip(&snippets).filter(|(_, s)| s.is_some()).map(|(h, _)| h.line_id).collect();
    r.count_batch(&texts).unwrap();
    (matched, r.counts(), r.hits.len())
}

fn regex(q: &str) -> SearchOptions {
    SearchOptions { line_regex: Some(q.into()), ..Default::default() }
}

#[test]
fn anchored_and_cross_space_patterns_over_the_library() {
    for options in [
        IndexOptions { positions: true, keep_marks: false },
        IndexOptions { positions: false, keep_marks: false },
        IndexOptions { positions: true, keep_marks: true },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), options, TEXTS);
        // `^` anchors the line, past a leading enumerator `(x) `; markup is no text
        let (ids, counts, candidates) = run(&index, regex("/^שמע /"));
        assert_eq!(ids, vec![100, 102, 107], "{options:?}");
        assert_eq!(counts.total, 3);
        assert!(counts.exact);
        assert_eq!(counts.books, vec![(1, 2), (3, 1)]);
        assert!(candidates >= 3 && candidates <= TEXTS.len());
        // `$`, and a pattern crossing a space
        assert_eq!(run(&index, regex("/ישראל$/")).0, vec![103, 104, 107], "{options:?}");
        assert_eq!(run(&index, regex("/שמע[ ,].*משה/")).0, vec![100], "{options:?}");
        // a whole line of one word (no fixed word narrows past it: the word itself)
        assert_eq!(run(&index, regex("/^ספר$/")).0, vec![105], "{options:?}");
        // a word fragment glued in a longer term (`שמעון`) is a candidate, never a match
        let (ids, _, candidates) = run(&index, regex("/^שמע\\b/"));
        assert_eq!(ids, vec![100, 102, 107]);
        assert!(candidates >= 4, "the term `שמעון` is a candidate of the open fragment");
        // no selective fixed word: every line is a candidate
        let (ids, _, candidates) = run(&index, regex("/^\\S+ \\S+$/"));
        assert_eq!(ids, vec![101, 106, 107], "{options:?}");
        assert_eq!(candidates, TEXTS.len());
    }
}

#[test]
fn filters_resume_order_and_snippets() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), TEXTS);
    // book filter and resume
    let books = SearchOptions { books: Some(vec![2, 3]), ..regex("/ישראל$/") };
    assert_eq!(run(&index, books).0, vec![103, 104, 107]);
    let books = SearchOptions { books: Some(vec![1]), ..regex("/ישראל$/") };
    assert!(run(&index, books).0.is_empty());
    let after = SearchOptions { after_position: Some(3), ..regex("/ישראל$/") };
    assert_eq!(run(&index, after).0, vec![104, 107]);
    // generation order: the generations decide, catalog inside a generation
    let generation = SearchOptions {
        order: ResultsOrder::Generation,
        book_generations: vec![(1, 3), (2, 2), (3, 1)],
        ..regex("/^שמע /")
    };
    assert_eq!(run(&index, generation).0, vec![107, 100, 102]);
    // relevance is served in catalog order, with a notice
    let mut r = index.search_options(&SearchOptions { order: ResultsOrder::Relevance, ..regex("/^שמע /") }).unwrap();
    assert!(r.notices().iter().any(|n| n == search::_regex::line::library::NOTICE_LINE_REGEX_CATALOG));
    // the snippet: the whole line, every match marked, the pattern its one term
    let text = "שמע ישראל אמר שמע ישראל";
    let s = r.session.locate(text).unwrap();
    assert_eq!((s.start, s.end), (0, text.encode_utf16().count()));
    assert_eq!(s.marks, vec![0, 3, 0]);
    let mut every = index.search_options(&regex("/שמע[ ,]ישראל/")).unwrap();
    assert_eq!(every.session.locate(text).unwrap().marks, vec![0, 9, 0, 14, 9, 0]);
    assert!(!s.is_short(8));
    assert_eq!(r.session.all_terms(), ["/^שמע /"]);
    // a candidate that does not match: no snippet, not counted
    assert!(r.session.locate("שמעון אמר").is_none());
}

#[test]
fn open_fragments_read_the_fm_sidecar_like_the_walk() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), TEXTS);
    let walked: Vec<_> = ["/\\w*מע .*ראל$/", "/\\w+מע[ ,]ישר\\w*/", "/אמר .*/"].iter().map(|q| run(&index, regex(q))).collect();
    assert!(index.build_fm_sidecar().unwrap());
    let read: Vec<_> = ["/\\w*מע .*ראל$/", "/\\w+מע[ ,]ישר\\w*/", "/אמר .*/"].iter().map(|q| run(&index, regex(q))).collect();
    assert_eq!(walked, read);
    assert_eq!(read[0].0, vec![103, 107]);
    assert_eq!(read[1].0, vec![100, 103, 107]);
    assert_eq!(read[2].0, vec![100, 103, 104]);
}

#[test]
fn a_word_too_long_to_be_a_term_is_still_a_candidate() {
    // the long word holds the fixed word, but no index term names it
    let line = format!("אחר שמע{}", "א".repeat(200));
    let texts: Vec<(u64, &str)> = vec![(1, "אחר"), (1, &line), (1, "שמע ישראל")];
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), &texts);
    let mut r = index.search_options(&regex("/שמע\\w+$/")).unwrap();
    let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
    assert_eq!(ids, vec![101, 102]);
    assert!(r.session.locate(&line).is_some());
    assert!(r.session.locate("שמע ישראל").is_none());
}

/// The flagged docs read in blocks are the ones the per-line rule names: over several blocks, at
/// their edges, with lower and higher bits set beside the flag or without it, with lines that hold
/// no value, and with every line the same.
#[test]
fn docs_with_flag_equals_the_per_line_rule() {
    use seforim_engine::search::_regex::line::library::docs_with_flag;
    const N: u64 = 50_000;
    let edges = [0, 16_383, 16_384, 32_767, 32_768, N - 1];
    type Value = Box<dyn Fn(u64) -> Option<u64>>;
    let columns: Vec<(&str, Value)> = vec![
        ("few flagged", Box::new(move |i| Some(if edges.contains(&i) || i % 7_919 == 5 { 8 | (i % 8) } else { i % 8 }))),
        ("a later bit", Box::new(move |i| Some((i % 5) | if i % 3 == 0 { 16 } else { 0 } | if i % 1_009 == 0 { 8 } else { 0 }))),
        ("a high bit", Box::new(|i| Some(if i % 11 == 0 { 1 << 40 } else { 0 } | if i % 13 == 0 { 8 } else { 1 }))),
        ("lines without a value", Box::new(|i| (i % 3 != 1).then_some(if i % 100 == 0 { 9 } else { 2 }))),
        ("none flagged", Box::new(|i| Some(i % 8))),
        ("only a later bit", Box::new(|_| Some(16))),
        ("every line", Box::new(|_| Some(8))),
        ("no value at all", Box::new(|_| None)),
    ];
    for (name, value) in columns {
        let mut schema = tantivy::schema::Schema::builder();
        let field = schema.add_u64_field("flags", tantivy::schema::FAST);
        let index = tantivy::Index::create_in_ram(schema.build());
        let mut w: tantivy::IndexWriter = index.writer_with_num_threads(1, 50_000_000).unwrap();
        for i in 0..N {
            let mut d = tantivy::TantivyDocument::default();
            if let Some(v) = value(i) {
                d.add_u64(field, v);
            }
            w.add_document(d).unwrap();
        }
        w.commit().unwrap();
        for segment in index.reader().unwrap().searcher().segment_readers() {
            let column = segment.fast_fields().u64("flags").unwrap();
            for flag in [1u64, 8] {
                let want: Vec<u32> = (0..segment.max_doc()).filter(|&d| column.first(d).is_some_and(|f| f & flag != 0)).collect();
                assert_eq!(docs_with_flag(&column, segment.max_doc(), flag), want, "{name}, flag {flag}");
            }
        }
    }
}

#[test]
fn cancel_stops_the_search() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), TEXTS);
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(index.search_options_cancellable(&regex("/^שמע /"), Some(token)), Err(Error::Cancelled)));
}

/// The infallible `locate` answers as every other search's does, a
/// cancelled token or not (it has no way to say "cancelled"); the fallible
/// calls report the cancel.
#[test]
fn locate_after_cancel_answers_and_the_try_calls_report_it() {
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions::default(), TEXTS);
    let token = CancelToken::new();
    let mut r = index.search_options_cancellable(&regex("/^שמע ישראל/"), Some(token.clone())).unwrap();
    token.cancel();
    let snippet = r.session.locate(TEXTS[0].1);
    assert!(snippet.is_some_and(|s| s.marks.len() == 3), "the line matches: a snippet, not a hidden cancel");
    assert!(r.session.locate(TEXTS[1].1).is_none());
    let windows = [(WordWindow::NONE, TEXTS[0].1, None)];
    assert!(matches!(r.session.try_finish_windows(&windows), Err(Error::Cancelled)));
    assert!(matches!(r.session.try_locate_many(&[TEXTS[0].1]), Err(Error::Cancelled)));
}

/// An index whose schema has no line flags (no first / last word roles):
/// nothing tells which lines hold a word too long to be a term, so the
/// fixed words do not narrow (every line a candidate) and the long-word
/// line is still found.
#[test]
fn without_line_flags_a_long_word_line_is_still_a_candidate() {
    let line = format!("אחר שמע{}", "א".repeat(200));
    let dir = tempfile::tempdir().unwrap();
    let mut spec = seforim_engine::index::schema::sample_line_spec(true, false);
    spec.fields.retain(|f| !["line_first", "line_last", "line_flags"].contains(&f.name.as_str()));
    spec.roles.retain(|r, _| {
        !matches!(r, seforim_engine::index::schema::Role::FirstWord | seforim_engine::index::schema::Role::LastWord | seforim_engine::index::schema::Role::Flags)
    });
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, text) in ["אחר", line.as_str(), "שמע ישראל"].iter().enumerate() {
        w.add(&LineDoc { line_id: 100 + i as u64, position: i as u64, book_id: 1, text: (*text).into(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
    }
    w.commit(None).unwrap();
    let r = index.search_options(&regex("/שמע\\w+$/")).unwrap();
    let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
    assert!(ids.contains(&101), "the long-word line is a candidate: {ids:?}");
}

/// `n` lines, all matching `/^שמע ישראל/`, committed in two segments (no
/// catalog-ordered single segment: the merged stream of several).
fn many_lines(dir: &std::path::Path, n: usize) -> LineIndex {
    let index = LineIndex::create_sample(dir, IndexOptions::default()).unwrap();
    let mut w = index.writer(100_000_000, 1).unwrap();
    for i in 0..n {
        w.add(&LineDoc { line_id: i as u64, position: i as u64, book_id: 1 + (i / 1000) as u64, text: "שמע ישראל".into(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
        if i == n / 2 {
            w.commit(None).unwrap();
        }
    }
    w.commit(None).unwrap();
    index
}

/// A line regex in catalog and generation order over several segments with deleted lines and an
/// attached index, whole, within books and resumed: exactly the live matching lines, in the order
/// (generation, then position), for a few generations and for one per book; and its first page
/// reads a page's worth of candidates, not every line (issue #55 items 45, 61). Catches: a segment
/// or the attached index left out or read after the others, a deleted line given back, generations
/// out of order, every candidate collected and sorted before the first hit.
#[test]
fn line_regex_orders_stream_on_every_layout() {
    const N: u64 = 24_000;
    let (short, long) = ("\u{05d0}\u{05d1}\u{05d2} \u{05d3}\u{05d4}\u{05d5}", "\u{05d3}\u{05d4}\u{05d5} \u{05d0}\u{05d1}\u{05d2} \u{05d9}\u{05db}\u{05dc}");
    let text = |i: u64| if i % 3 == 0 { short } else { long };
    let deleted = |i: u64| i % 13 == 6;
    // position i, book i / 100; every fifth book in the attached index
    let dir = tempfile::tempdir().unwrap();
    let add = |index: &LineIndex, gone: Vec<u64>, keep: &dyn Fn(u64) -> bool| {
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.no_merges();
        gone.into_iter().for_each(|i| w.delete(i));
        for i in (0..N).filter(|&i| keep(i)) {
            let line = LineDoc { line_id: i, position: i, book_id: i / 100, text: text(i).into(), scope_key: None, no_cross: false, extra: Vec::new() };
            w.add(&line).unwrap();
        }
        w.commit(None).unwrap();
    };
    let index = LineIndex::create_sample(&dir.path().join("library"), IndexOptions::default()).unwrap();
    let theirs = |i: u64| (i / 100) % 5 == 2;
    add(&index, Vec::new(), &|i| !theirs(i) && i % 2 == 0);
    add(&index, (0..N).filter(|&i| i % 2 == 0 && deleted(i)).collect(), &|i| !theirs(i) && i % 2 == 1 && !deleted(i));
    let peer = LineIndex::create_sample(&dir.path().join("peer"), IndexOptions::default()).unwrap();
    add(&peer, Vec::new(), &|i| theirs(i) && !deleted(i));
    index.attach_peers(vec![std::sync::Arc::new(peer)]).unwrap();

    let few = |b: u64| (b % 4 != 0).then_some((b % 3) as u32);
    let each = |b: u64| (b % 4 != 0).then_some(((b * 77) % 241) as u32);
    let none = |_: u64| None;
    let generations: [&dyn Fn(u64) -> Option<u32>; 3] = [&none, &few, &each];
    // the first pattern matches every line, so every line is a candidate
    for (n, pattern) in ["/^\\S+ \\S+/", "/^\u{05d0}\u{05d1}\u{05d2} /"].into_iter().enumerate() {
        for (k, generation) in generations.iter().enumerate() {
            for (books, after) in [(None, None), (Some((0..240).filter(|b| b % 7 != 1).collect::<Vec<u64>>()), None), (None, Some(9_876))] {
                let mut want: Vec<u64> = (0..N)
                    .filter(|&i| !deleted(i) && (n == 0 || text(i) == short))
                    .filter(|&i| books.as_ref().is_none_or(|b| b.contains(&(i / 100))) && after.is_none_or(|a| i > a))
                    .collect();
                want.sort_by_key(|&i| (generation(i / 100).map_or(u64::MAX, u64::from), i));
                let options = SearchOptions {
                    order: if k == 0 { ResultsOrder::Catalog } else { ResultsOrder::Generation },
                    book_generations: (0..240).filter_map(|b| generation(b).map(|g| (b, g))).collect(),
                    books: books.clone(),
                    after_position: after,
                    ..regex(pattern)
                };
                let at = format!("{pattern}, order {k}, books {}, after {after:?}", books.is_some());
                let before = index.hits_read();
                let mut r = index.search_options_streaming(&options, None).unwrap();
                let read = index.hits_read() - before;
                assert!(!r.hits.is_empty() && read <= 4_096, "{at}: {read} candidates for the first page");
                r.pull(usize::MAX, None).unwrap();
                let texts: Vec<&str> = r.hits.iter().map(|h| text(h.line_id)).collect();
                let found = r.session.try_locate_many(&texts).unwrap();
                let got: Vec<u64> = r.hits.iter().zip(&found).filter(|(_, s)| s.is_some()).map(|(h, _)| h.line_id).collect();
                assert!(got == want, "{at}: {} lines, {} expected", got.len(), want.len());
            }
        }
    }
}

/// Counts every hit as a host does (texts in hit order), pulling as it goes.
fn count_all(r: &mut SearchResult) {
    let mut counted = 0;
    loop {
        r.pull(counted + 4096, None).unwrap();
        let end = r.hits.len().min(counted + 4096);
        if end <= counted {
            break;
        }
        let texts = vec!["שמע ישראל"; end - counted];
        r.count_batch(&texts).unwrap();
        counted = r.counts().validated as usize;
    }
}

/// `max_hits` (Otzaria's profile sends its `MAX_LINE_HITS`, 100,000, as Otzaria's
/// `run_line_search`): at most that many matching lines, truncated when another one exists:
/// the count that meets one more passing line drops it and every hit after it.
#[test]
fn at_most_max_hits_matching_lines_then_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 1_050);
    let mut r = index
        .search_options_streaming(&SearchOptions { max_hits: Some(1_000), ..regex("/^שמע ישראל/") }, None)
        .unwrap();
    count_all(&mut r);
    let c = r.counts();
    assert_eq!((c.total, c.exact), (1_000, true));
    assert_eq!(r.hits.len(), 1_000);
    assert!(r.truncated());
    // catalog order across the two segments
    assert!(r.hits.windows(2).all(|w| w[0].position < w[1].position));
    // no max_hits: every matching line (the engine has no cap of its own)
    let mut r = index.search_options_streaming(&regex("/^שמע ישראל/"), None).unwrap();
    count_all(&mut r);
    assert_eq!(r.counts().total, 1_050);
    assert!(!r.truncated());
}

/// Exactly `max_hits` matching lines: all kept, not truncated (Otzaria sets
/// `truncated` only when a further line matches).
#[test]
fn exactly_max_hits_matching_lines_are_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 1_000);
    let mut r = index
        .search_options_streaming(&SearchOptions { max_hits: Some(1_000), ..regex("/^שמע ישראל/") }, None)
        .unwrap();
    count_all(&mut r);
    let c = r.counts();
    assert_eq!((c.total, c.exact), (1_000, true));
    assert!(!r.truncated());
}

/// `max_hits` on hits the index decides (a plain word, streamed or not, and the count): the
/// first that many in catalog order, the stream ended, truncated; never a choice of the best.
#[test]
fn max_hits_on_decided_hits() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 1_050);
    let words = |max: Option<u64>| SearchOptions { max_hits: max, ..ftslib_query_syntax::opts_plain("שמע") };
    for streaming in [false, true] {
        let mut r = if streaming {
            index.search_options_streaming(&words(Some(700)), None).unwrap()
        } else {
            index.search_options(&words(Some(700))).unwrap()
        };
        r.pull(usize::MAX, None).unwrap();
        assert_eq!(r.hits.len(), 700, "streaming {streaming}");
        assert!(r.truncated() && r.is_complete());
        assert!(r.hits.iter().enumerate().all(|(i, h)| h.position == i as u64));
        assert_eq!(r.counts().total, 700);
    }
    let all = index.search_options(&words(Some(1_050))).unwrap();
    assert_eq!(all.hits.len(), 1_050);
    assert!(!all.truncated());
    let c = index.count(&words(Some(700)).to_request(false).unwrap(), None).unwrap();
    assert_eq!((c.total, c.truncated), (700, true));
}

/// The candidates stream with back pressure: a host that reads one page
/// does not make the engine collect every candidate behind it.
#[test]
fn the_stream_waits_for_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 200_000);
    let mut r = index.search_options_streaming(&regex("/^.{3} .{5}$/"), None).unwrap();
    r.pull(1, None).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    r.pull(0, None).unwrap();
    assert!(r.hits.len() < 200_000, "{} hits taken in after one page", r.hits.len());
    assert!(!r.is_complete());
}


/// A cancelled search whose result the host still holds lets its producer
/// go (it waits for the host with the cancel token in view): no thread, and
/// no index snapshot, stays pinned.
#[cfg(target_os = "linux")]
#[test]
fn a_cancelled_stream_frees_its_producer() {
    // counts threads: alone in a process of its own (other tests stream too)
    const CHILD: &str = "SEFORIM_TEST_ALONE";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["search::_regex::library::a_cancelled_stream_frees_its_producer", "--exact", "--test-threads=1"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the check in its own process failed");
        return;
    }
    // the producer threads, by their own name (the pool's differ)
    fn streams() -> usize {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("comm")).ok())
            .filter(|c| c.trim_end() == "seforim-stream")
            .count()
    }
    fn wait_for(n: usize) -> usize {
        for _ in 0..200 {
            if streams() == n {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        streams()
    }
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 200_000);
    assert_eq!(wait_for(0), 0, "no producer before the search");
    let token = CancelToken::new();
    let mut r = index.search_options_streaming(&regex("/^.{3} .{5}$/"), Some(token.clone())).unwrap();
    r.pull(1, None).unwrap();
    assert_eq!(wait_for(1), 1, "the producer waits for the host");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(streams(), 1, "the producer still waits for the host");
    token.cancel();
    assert_eq!(wait_for(0), 0, "cancelled, the producer is gone while the result is held");
    assert!(matches!(r.pull(usize::MAX, None), Err(Error::Cancelled)), "the host reads the cancel");
    drop(r);
}


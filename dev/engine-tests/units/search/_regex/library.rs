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

/// Otzaria's `run_line_search` keeps at most 100,000 matching lines
/// (`MAX_LINE_HITS`) and is truncated when another one exists: the count
/// that meets the 100,001st passing line drops it and every hit after it.
#[test]
fn at_most_100_000_matching_lines_then_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 100_050);
    let mut r = index.search_options_streaming(&regex("/^שמע ישראל/"), None).unwrap();
    count_all(&mut r);
    let c = r.counts();
    assert_eq!((c.total, c.exact), (100_000, true));
    assert_eq!(r.hits.len(), 100_000);
    assert!(r.truncated());
    // catalog order across the two segments
    assert!(r.hits.windows(2).all(|w| w[0].position < w[1].position));
}

/// Exactly 100,000 matching lines: all kept, not truncated (Otzaria sets
/// `truncated` only when a further line matches).
#[test]
fn exactly_100_000_matching_lines_are_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let index = many_lines(dir.path(), 100_000);
    let mut r = index.search_options_streaming(&regex("/^שמע ישראל/"), None).unwrap();
    count_all(&mut r);
    let c = r.counts();
    assert_eq!((c.total, c.exact), (100_000, true));
    assert!(!r.truncated());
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

/// A small deterministic generator (xorshift64*) for the property test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const VOCAB: &[&str] = &["אמר", "רבי", "יוחנן", "שמע", "ישראל", "אמרו", "ורבי", "אבא", "בר", "ר'", "ש\"ס", "מר", "רבא", "אמר", "רבי", "12", "Abc", "תורה", "ספר"];

/// A random line: words with punctuation, markup, nikud, a maqaf, an
/// entity, a paired reading and edge enumerators now and then.
fn random_line(r: &mut Rng) -> String {
    let mut out = String::new();
    if r.chance(15) {
        out.push_str(r.pick(&["(א) ", "[ב] ", "(12) ", "{ג} ", "(א'''ב) "]));
    }
    let n = 1 + r.below(10);
    for i in 0..n {
        if i > 0 {
            out.push_str(r.pick(&[" ", " ", " ", ", ", " - ", "־", "&nbsp;", " : ", "  ", ". "]));
        }
        let w = r.pick(VOCAB);
        match r.below(12) {
            0 => out.push_str(&format!("<b>{w}</b>")),
            1 => out.push_str(&format!("({w}) [{}]", r.pick(VOCAB))),
            2 if w.starts_with('א') => out.push_str(&w.replacen('א', "אָ", 1)),
            3 => out.push_str(&format!("{w}{}", r.pick(VOCAB))),
            _ => out.push_str(w),
        }
    }
    if r.chance(15) {
        out.push_str(r.pick(&[" (מט)", " {ד}", ".", ":"]));
    }
    out
}

/// A random line pattern from word atoms, letter classes, gaps of every
/// kind, alternation, optional parts and anchors.
fn random_pattern(r: &mut Rng) -> String {
    let atom = |r: &mut Rng| -> String {
        let w = r.pick(VOCAB).to_string();
        match r.below(8) {
            0 => w.chars().skip(1).collect(),
            1 => w.chars().take(2).collect(),
            2 => format!("[אבר]{}", w.chars().skip(1).collect::<String>()),
            3 => format!("{w}\\w*"),
            4 => format!("({w}|{})", r.pick(VOCAB)),
            _ => w,
        }
    };
    let gaps = [" ", " ", "\\s+", ".*", ".{0,6}", "\\s+\\S+\\s+", "(\\S+\\s){1,2}", "[ ,]+", " (רבי )?", "\\W+", ", ", ".", " .* ", " [א-ת.]+ ", "[א-ת]*\\s", " [^\\s,]+ "];
    let mut out = String::new();
    if r.chance(35) {
        out.push('^');
    }
    let parts = 1 + r.below(3);
    for i in 0..parts {
        if i > 0 {
            out.push_str(r.pick(&gaps));
        }
        out.push_str(&atom(r));
    }
    if parts == 1 {
        out.push_str(r.pick(&[" ", "\\s", " \\S+"]));
    }
    if r.chance(35) {
        out.push('$');
    }
    format!("/{out}/")
}

/// The word-position candidates of a line regex never miss a match: over a
/// random library, random patterns' candidates hold every line a
/// brute-force run of the pattern over every line matches.
#[test]
fn line_regex_candidates_hold_every_match() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let lines: Vec<String> = (0..400).map(|_| random_line(&mut r)).collect();
    let texts: Vec<(u64, &str)> = lines.iter().enumerate().map(|(i, t)| (1 + (i / 100) as u64, t.as_str())).collect();
    for options in [IndexOptions { positions: true, keep_marks: false }, IndexOptions { positions: true, keep_marks: true }] {
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), options, &texts);
        let (mut patterns, mut candidates, mut matches, mut all) = (0usize, 0usize, 0usize, 0usize);
        let mut view = seforim_engine::search::_regex::line::LineView::default();
        for _ in 0..300 {
            let pattern = random_pattern(&mut r);
            let Ok(plan) = seforim_engine::search::_regex::parse_line(&pattern) else { continue };
            let mut result = match index.search_options_streaming(&regex(&pattern), None) {
                Ok(result) => result,
                Err(_) => continue,
            };
            result.pull(usize::MAX, None).unwrap();
            let found: std::collections::BTreeSet<u64> = result.hits.iter().map(|h| h.line_id).collect();
            for (i, text) in lines.iter().enumerate() {
                view.fill(text, false);
                if plan.is_match(&view.text) {
                    matches += 1;
                    assert!(found.contains(&(100 + i as u64)), "{options:?} {pattern}: line {text:?} matches but is no candidate");
                }
            }
            patterns += 1;
            candidates += found.len();
            all += lines.len();
        }
        assert!(patterns > 150, "{patterns} patterns parsed");
        eprintln!("{options:?}: {patterns} patterns, {matches} matches, {candidates} candidates of {all} lines");
    }
}

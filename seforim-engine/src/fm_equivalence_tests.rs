//! FM sidecar == walk (issue #28): every query shape the sidecar serves
//! gives the walk's hits, matched terms and truncated flag, on indexes with
//! and without marks, for all 8 match_nikud / match_teamim / ignore_quotes
//! combinations, astral chars included; a corrupt or stale sidecar falls
//! back to the walk with a notice; cancel stops an FM expansion.
//! Test data is built from `\u` escapes only.

use std::sync::atomic::Ordering;

use crate::index::{IndexOptions, LineDoc, LineIndex};
use crate::options::SearchOptions;
use crate::{CancelToken, Error, NOTICE_FM_SIDECAR_UNUSABLE};

fn line(id: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position: id,
        book_id: 1,
        text: text.into(),
        section_of: None,
        no_cross: false,
    }
}

const LETTERS: [char; 22] = [
    '\u{05D0}', '\u{05D1}', '\u{05D2}', '\u{05D3}', '\u{05D4}', '\u{05D5}', '\u{05D6}', '\u{05D7}',
    '\u{05D8}', '\u{05D9}', '\u{05DB}', '\u{05DC}', '\u{05DE}', '\u{05E0}', '\u{05E1}', '\u{05E2}',
    '\u{05E4}', '\u{05E6}', '\u{05E7}', '\u{05E8}', '\u{05E9}', '\u{05EA}',
];
const NIK: char = '\u{05B8}';
const NIK2: char = '\u{05B4}';
const TAAM: char = '\u{0591}';
const TAAM2: char = '\u{05A5}';
const ALEF: char = '\u{05D0}';
const BET: char = '\u{05D1}';
const SHIN: char = '\u{05E9}';
const LAMED: char = '\u{05DC}';
/// MATHEMATICAL BOLD CAPITAL A: a letter outside the BMP.
const ASTRAL: char = '\u{1D400}';

/// A word with nikud, cantillation, an ASCII or a U+05F4 quote, by variant.
fn variant(w: &[char], v: usize) -> String {
    let mut s = String::new();
    for (i, &c) in w.iter().enumerate() {
        if (v == 3 || v == 6) && i == w.len() - 1 {
            s.push(if v == 6 { '\u{05F4}' } else { '"' });
        }
        s.push(c);
        match (v, i) {
            (1, 0) | (3, 0) | (5, 2) => s.push(NIK),
            (2, 1) | (5, 3) => s.push(TAAM),
            (4, 0) => {
                s.push(NIK2);
                s.push(TAAM2);
            }
            _ => {}
        }
    }
    s
}

fn index_over(lines: &[LineDoc], keep_marks: bool) -> (tempfile::TempDir, LineIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create(
        dir.path(),
        IndexOptions {
            keep_marks,
            ..Default::default()
        },
    )
    .unwrap();
    let mut w = index.writer(60_000_000, 4).unwrap();
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    (dir, index)
}

/// About 1000 five-letter words around one core, in every variant.
fn corpus() -> Vec<LineDoc> {
    let mut lines = Vec::new();
    let mut n = 0u64;
    for i in 0..22 {
        for j in 0..22 {
            for k in (0..22).step_by(5) {
                let w = [LETTERS[i], LETTERS[j], SHIN, LAMED, LETTERS[k]];
                let v = (i + 2 * j + k) % 7;
                for vv in [0, v] {
                    lines.push(line(n, &variant(&w, vv)));
                    n += 1;
                }
                if (i + j) % 5 == 0 {
                    lines.push(line(n, &variant(&w, (v + 3) % 7)));
                    n += 1;
                }
            }
        }
    }
    lines
}

/// Hits, matched terms (from the located marks) and the truncated flag.
type Outcome = (Vec<u64>, Vec<String>, bool);

fn run(index: &LineIndex, lines: &[LineDoc], o: &SearchOptions, disable_fm: bool) -> Outcome {
    index
        .test_only_disable_fm
        .store(disable_fm, Ordering::Relaxed);
    let r = index.search_options(o);
    index.test_only_disable_fm.store(false, Ordering::Relaxed);
    let mut r = match r {
        Ok(r) => r,
        Err(e) => return (vec![], vec![format!("ERR {e}")], false),
    };
    let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
    let mut terms = Vec::new();
    for h in &r.hits {
        let text = &lines.iter().find(|l| l.line_id == h.line_id).unwrap().text;
        if let Some(s) = r.session.locate(text) {
            for m in s.marks.chunks_exact(3) {
                terms.push(r.session.all_terms()[m[2] as usize].clone());
            }
        }
    }
    terms.sort();
    terms.dedup();
    (ids, terms, r.truncated())
}

fn s(v: &[char]) -> String {
    v.iter().collect()
}

#[test]
fn fm_equals_walk_on_marks_and_quotes() {
    let g = ALEF;
    let queries: Vec<String> = vec![
        format!("*{}", s(&[SHIN, LAMED])),
        format!("*{}*", s(&[SHIN, LAMED])),
        format!("*{}", s(&[SHIN, LAMED, g])),
        format!("*{}*", s(&[SHIN, NIK, LAMED])),
        format!("*{}", s(&[SHIN, TAAM, LAMED, g])),
        format!("*{}", s(&[SHIN, LAMED, '"', g])),
        format!("*{}", s(&[BET, SHIN, LAMED, '"', g])),
        format!("{}~1", s(&[ALEF, BET, SHIN, LAMED, g])),
        format!("{}~2", s(&[ALEF, BET, SHIN, LAMED, g])),
        format!("{}~1", s(&[ALEF, NIK, BET, SHIN, LAMED, g])),
        format!("{}~2", s(&[ALEF, NIK, BET, TAAM, SHIN, LAMED, g])),
        format!("{}~1", s(&[ALEF, BET, SHIN, LAMED, '"', g])),
        format!("{}~2", s(&[ALEF, BET, SHIN, LAMED, '"', g])),
        format!("{}~1", s(&[BET, ALEF, SHIN, LAMED, g])),
    ];
    let lines = corpus();
    let (mut cases, mut capped) = (0, 0);
    for keep_marks in [true, false] {
        let (_dir, index) = index_over(&lines, keep_marks);
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());
        for (qi, q) in queries.iter().enumerate() {
            for mask in 0..8u8 {
                let mut o = SearchOptions {
                    query: q.clone(),
                    match_nikud: mask & 1 != 0,
                    match_teamim: mask & 2 != 0,
                    ignore_quotes: mask & 4 != 0,
                    ..Default::default()
                };
                let fm = run(&index, &lines, &o, false);
                let walk = run(&index, &lines, &o, true);
                assert_eq!(fm, walk, "keep_marks={keep_marks} query #{qi} mask={mask}");
                cases += 1;
                // the cap hit: a tiny cap keeps the same closest terms on both paths
                o.max_expanded_terms = 3;
                let fm = run(&index, &lines, &o, false);
                let walk = run(&index, &lines, &o, true);
                assert_eq!(
                    fm, walk,
                    "capped: keep_marks={keep_marks} query #{qi} mask={mask}"
                );
                capped += usize::from(fm.2);
            }
        }
    }
    assert_eq!(cases, 224);
    assert!(capped > 0, "the cap was never hit");
}

/// Vocalized wildcard and fuzzy words (match_nikud / match_teamim on a
/// keep_marks index): a wildcard requires the typed marks on its typed
/// letters, every other mark free; a fuzzy word requires them on its exact
/// form and matches its typo variants mark-free. The FM path gives the walk's
/// result for every case; with the options off the marks are dropped.
/// A vocalized search keeps its lines to marked lines (lines 2, 6, 9 have
/// no mark).
#[test]
fn vocalized_wildcard_and_fuzzy_fm_equals_walk() {
    const GIMEL: char = '\u{05D2}';
    const DALET: char = '\u{05D3}';
    const HE: char = '\u{05D4}';
    let (a, b, sh, l) = (ALEF, BET, SHIN, LAMED);
    let lines: Vec<LineDoc> = [
        s(&[a, NIK, b, sh, l, GIMEL]),
        s(&[a, b, sh, l, GIMEL]),
        s(&[a, NIK2, b, sh, l, GIMEL]),
        s(&[a, NIK, TAAM, b, sh, l, GIMEL]),
        s(&[a, NIK, b, sh, l, GIMEL, NIK, DALET]),
        s(&[a, b, sh, l, DALET]),
        s(&[a, NIK2, b, sh, l, DALET]),
        s(&[HE, a, NIK, b, sh, l, GIMEL]),
        s(&[HE, a, b, sh, l, GIMEL]),
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| line(i as u64 + 1, t))
    .collect();
    let (_dir, index) = index_over(&lines, true);
    assert!(index.build_fm_sidecar().unwrap());
    let all: Vec<u64> = (1..=9).collect();
    let cases: Vec<(String, bool, bool, Vec<u64>)> = vec![
        // trailing star: typed letters keep the typed nikud, star chars free
        (
            format!("{}*", s(&[a, NIK, b, sh, l])),
            true,
            false,
            vec![1, 4, 5],
        ),
        (
            format!("{}*", s(&[a, NIK, b, sh, l])),
            false,
            false,
            (1..=7).collect(),
        ),
        // leading star (the FM shape): the core's marks are required
        (
            format!("*{}", s(&[a, NIK, b, sh, l, GIMEL])),
            true,
            false,
            vec![1, 4, 8],
        ),
        (
            format!("*{}", s(&[a, NIK, b, sh, l, GIMEL])),
            false,
            false,
            vec![1, 2, 3, 4, 8, 9],
        ),
        // te'amim: only the te'amim option requires a typed taam
        (
            format!("*{}", s(&[a, TAAM, b, sh, l, GIMEL])),
            false,
            true,
            vec![4],
        ),
        (
            format!("*{}", s(&[a, TAAM, b, sh, l, GIMEL])),
            true,
            false,
            vec![1, 3, 4, 8],
        ),
        // `?`: the optional letter goes with its typed mark
        (
            format!("{}?{}", s(&[HE]), s(&[a, NIK, b, sh, l, GIMEL])),
            true,
            false,
            vec![1, 4, 8],
        ),
        // fuzzy: the exact form needs its nikud, a typo variant is mark-free
        (
            format!("{}~1", s(&[a, NIK, b, sh, l, GIMEL])),
            true,
            false,
            vec![1, 4, 5, 7, 8],
        ),
        (
            format!("{}~1", s(&[a, NIK, b, sh, l, GIMEL])),
            false,
            false,
            all.clone(),
        ),
        (
            format!("{}~1", s(&[a, TAAM, b, sh, l, GIMEL])),
            false,
            true,
            vec![4, 5, 7, 8],
        ),
    ];
    for (qi, (query, nikud, teamim, want)) in cases.into_iter().enumerate() {
        for ignore_quotes in [false, true] {
            let o = SearchOptions {
                query: query.clone(),
                match_nikud: nikud,
                match_teamim: teamim,
                ignore_quotes,
                ..Default::default()
            };
            let walk = run(&index, &lines, &o, true);
            let fm = run(&index, &lines, &o, false);
            assert_eq!(
                walk.0, want,
                "case #{qi} ignore_quotes={ignore_quotes}: {:?}",
                walk.1
            );
            assert_eq!(
                fm, walk,
                "FM != walk: case #{qi} ignore_quotes={ignore_quotes}"
            );
        }
    }
}

#[test]
fn astral_chars_are_fm_indexed() {
    let mut lines = Vec::new();
    for i in 0..50u64 {
        lines.push(line(
            i,
            &s(&[ALEF, SHIN, LAMED, LETTERS[(i % 22) as usize]]),
        ));
    }
    lines.push(line(50, &s(&[ALEF, ASTRAL, SHIN, LAMED])));
    lines.push(line(51, &s(&[BET, SHIN, LAMED, ASTRAL])));
    lines.push(line(52, &s(&[ASTRAL, ALEF, BET, SHIN])));
    for keep_marks in [false, true] {
        let (_dir, index) = index_over(&lines, keep_marks);
        // one astral term no longer drops the sidecar
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());
        let queries = [
            format!("*{}", s(&[SHIN, LAMED])),
            format!("*{}*", s(&[ASTRAL, SHIN])),
            format!("*{}", s(&[LAMED, ASTRAL])),
            format!("*{}*", s(&[ALEF, BET])),
            format!("{}~1", s(&[ALEF, SHIN, LAMED, BET])),
            format!("{}~1", s(&[ALEF, ASTRAL, SHIN, LAMED])),
            format!("{}~1", s(&[ASTRAL, BET, SHIN, LAMED])),
            format!("{}~2", s(&[ASTRAL, ALEF, SHIN])),
        ];
        for q in &queries {
            for mask in 0..8u8 {
                let o = SearchOptions {
                    query: q.clone(),
                    match_nikud: mask & 1 != 0,
                    match_teamim: mask & 2 != 0,
                    ignore_quotes: mask & 4 != 0,
                    ..Default::default()
                };
                assert_eq!(
                    run(&index, &lines, &o, false),
                    run(&index, &lines, &o, true),
                    "mask={mask}"
                );
            }
        }
        // the astral terms are found through the sidecar
        let o = SearchOptions {
            query: format!("*{}*", s(&[ASTRAL, SHIN])),
            ..Default::default()
        };
        assert_eq!(run(&index, &lines, &o, false).0, vec![50]);
        let o = SearchOptions {
            query: format!("*{}", s(&[LAMED, ASTRAL])),
            ..Default::default()
        };
        assert_eq!(run(&index, &lines, &o, false).0, vec![51]);
    }
}

fn fmi_path(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "fmi"))
        .expect("a sidecar")
}

#[test]
fn unusable_sidecar_falls_back_to_the_walk_with_a_notice() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    let queries = [
        format!("*{}*", s(&[SHIN, LAMED])),
        format!("{}~1", s(&[ALEF, BET, SHIN, LAMED, ALEF])),
    ];
    let expected: Vec<Outcome> = queries
        .iter()
        .map(|q| {
            run(
                &index,
                &lines,
                &SearchOptions {
                    query: q.clone(),
                    ..Default::default()
                },
                true,
            )
        })
        .collect();
    let notices = |index: &LineIndex| {
        index
            .search_options(&SearchOptions {
                query: queries[0].clone(),
                ..Default::default()
            })
            .unwrap()
            .notices()
            .to_vec()
    };
    assert!(notices(&index).is_empty());
    let path = fmi_path(dir.path());
    // the open index maps the sidecar (Windows cannot replace a mapped file)
    drop(index);

    // corrupt (garbage), truncated, and stale (built over another dictionary)
    let good = std::fs::read(&path).unwrap();
    let stale = crate::fm_index::build([s(&[ALEF, BET]).as_str()]).unwrap();
    for bad in [vec![7u8; 100], good[..good.len() / 2].to_vec(), stale] {
        // a fresh index object: no cached sidecar
        let index = LineIndex::open(dir.path()).unwrap();
        std::fs::write(&path, &bad).unwrap();
        assert!(!index.has_fm_sidecar());
        for (q, want) in queries.iter().zip(&expected) {
            let o = SearchOptions {
                query: q.clone(),
                ..Default::default()
            };
            assert_eq!(&run(&index, &lines, &o, false), want);
        }
        assert_eq!(notices(&index), [NOTICE_FM_SIDECAR_UNUSABLE.to_string()]);
        let reason = index.fm_sidecar_problem().expect("a reason");
        assert!(reason.contains(".fmi"), "{reason}");
        // remembered: the same broken file gives the cached reason
        assert_eq!(index.fm_sidecar_problem().as_deref(), Some(reason.as_str()));
        // rebuilding repairs it, and the notice goes
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());
        assert!(notices(&index).is_empty());
        assert_eq!(index.fm_sidecar_problem(), None);
    }
}

#[test]
fn a_broken_sidecar_is_remembered_until_the_file_changes() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    let path = fmi_path(dir.path());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    std::fs::write(&path, vec![7u8; 100]).unwrap();
    let opens = || index.fm.test_only_opens.load(Ordering::Relaxed);
    let first = index.fm_sidecar_problem().expect("unusable");
    assert!(first.contains("bad magic"), "{first}");
    let after_first = opens();
    // unchanged broken file: searches and status calls never re-open it
    for _ in 0..3 {
        let r = index.search_options(&SearchOptions {
            query: format!("*{}*", s(&[SHIN, LAMED])),
            ..Default::default()
        });
        assert_eq!(
            r.unwrap().notices(),
            [NOTICE_FM_SIDECAR_UNUSABLE.to_string()]
        );
        assert_eq!(index.fm_sidecar_problem().as_deref(), Some(first.as_str()));
    }
    assert_eq!(
        opens(),
        after_first,
        "an unchanged broken sidecar was re-opened"
    );
    // the cache answers while the file keeps its identity
    let searcher = index.reader.searcher();
    assert!(matches!(
        index.fm.lookup(&index.dir, &searcher, index.fields.text),
        crate::fm_sidecar::FmLookup::Unusable(r) if r == first
    ));
    // another broken content (other size): re-checked, a new reason
    let mut bytes = vec![0u8; 50];
    bytes[..4].copy_from_slice(&crate::fm_index::MAGIC.to_le_bytes());
    std::fs::write(&path, &bytes).unwrap();
    let second = index.fm_sidecar_problem().expect("unusable");
    assert_ne!(second, first);
    assert_eq!(
        opens(),
        after_first + 1,
        "a changed file must be re-checked once"
    );
    assert_eq!(index.fm_sidecar_problem().as_deref(), Some(second.as_str()));
    assert_eq!(opens(), after_first + 1);
    // the file removed: missing, no problem
    std::fs::remove_file(&path).unwrap();
    assert_eq!(index.fm_sidecar_problem(), None);
    assert!(!index.has_fm_sidecar());
}

#[test]
fn cancel_stops_an_fm_expansion() {
    let lines = corpus();
    let (_dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    let searcher = index.reader.searcher();
    let fm = index
        .fm
        .get(&index.dir, &searcher, index.fields.text)
        .unwrap();
    let inverted = searcher.segment_readers()[0]
        .inverted_index(index.fields.text)
        .unwrap();
    let token = CancelToken::new();
    token.cancel();
    let core = s(&[SHIN, LAMED]);
    let q = hebrew_fts::wildcard::HebrewWildcardQuery::new(index.fields.text, &format!("*{core}*"))
        .unwrap();
    let r = crate::fm_expand::expand_wildcard(
        &[(&fm, &*inverted)],
        &q.automaton(),
        &core,
        false,
        2000,
        false,
        Some(&token),
    );
    assert!(matches!(r, Err(Error::Cancelled)));
    let word = s(&[ALEF, BET, SHIN, LAMED, ALEF]);
    let r = crate::fm_expand::expand_fuzzy_quote_free(
        &[(&fm, &*inverted)],
        &word,
        1,
        2000,
        false,
        Some(&token),
    );
    assert!(matches!(r, Err(Error::Cancelled)));
    // uncancelled, the same expansion runs
    let r = crate::fm_expand::expand_wildcard(
        &[(&fm, &*inverted)],
        &q.automaton(),
        &core,
        false,
        2000,
        false,
        None,
    );
    assert!(!r.unwrap().0.is_empty());
    // and a search cancelled up front stops on the FM path too
    let o = SearchOptions {
        query: format!("*{core}*"),
        ..Default::default()
    };
    assert!(matches!(
        index.search_options_cancellable(&o, Some(token)),
        Err(Error::Cancelled)
    ));
}

/// Waits for the index's background sidecar rebuild to finish.
fn wait_repair(index: &LineIndex) {
    let start = std::time::Instant::now();
    while index.fm_sidecar_rebuilding() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "the rebuild did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn starts(index: &LineIndex) -> usize {
    index.fm_repair.test_only_starts.load(Ordering::Relaxed)
}

/// A sidecar file for `dir`'s index broken on disk, the index re-opened
/// with the automatic rebuild on.
fn broken_index(lines: &[LineDoc]) -> (tempfile::TempDir, LineIndex, std::path::PathBuf) {
    let (dir, index) = index_over(lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    let path = fmi_path(dir.path());
    drop(index);
    std::fs::write(&path, vec![7u8; 100]).unwrap();
    let index = LineIndex::open(dir.path()).unwrap();
    index.set_fm_auto_repair(true);
    (dir, index, path)
}

#[test]
fn the_engine_mends_a_broken_sidecar_in_the_background() {
    let lines = corpus();
    let (_dir, index, _path) = broken_index(&lines);
    let o = SearchOptions {
        query: format!("*{}*", s(&[SHIN, LAMED])),
        ..Default::default()
    };
    let expected = run(&index, &lines, &o, true);
    index
        .fm_repair
        .test_only_delay_ms
        .store(3000, Ordering::Relaxed);
    // the search that meets the broken file walks (same results, notice)
    // and starts the rebuild without waiting for it
    let begun = std::time::Instant::now();
    assert_eq!(run(&index, &lines, &o, false), expected);
    assert!(
        begun.elapsed() < std::time::Duration::from_millis(3000),
        "the search waited for the rebuild"
    );
    assert!(index.fm_sidecar_rebuilding());
    let problem = index.fm_sidecar_problem().expect("rebuilding");
    assert!(
        problem.starts_with("rebuilding: ") && problem.contains("bad magic"),
        "{problem}"
    );
    // searches during the rebuild: still the walk, no second build
    let r = index.search_options(&o).unwrap();
    assert_eq!(r.notices(), [NOTICE_FM_SIDECAR_UNUSABLE.to_string()]);
    wait_repair(&index);
    assert_eq!(starts(&index), 1);
    // the next search uses the new file
    assert!(index.has_fm_sidecar());
    assert_eq!(index.fm_sidecar_problem(), None);
    assert!(index.search_options(&o).unwrap().notices().is_empty());
    assert_eq!(run(&index, &lines, &o, false), expected);
    assert_eq!(starts(&index), 1);
}

#[test]
fn a_missing_sidecar_is_built_in_the_background() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    index.set_fm_auto_repair(true);
    let o = SearchOptions {
        query: format!("*{}*", s(&[SHIN, LAMED])),
        ..Default::default()
    };
    let expected = run(&index, &lines, &o, true);
    assert_eq!(run(&index, &lines, &o, false), expected);
    wait_repair(&index);
    assert_eq!(starts(&index), 1);
    assert!(index.has_fm_sidecar());
    assert!(fmi_path(dir.path()).exists());
    assert_eq!(run(&index, &lines, &o, false), expected);
}

#[test]
fn a_failed_rebuild_is_recorded_and_not_retried() {
    let lines = corpus();
    let (dir, index, path) = broken_index(&lines);
    std::fs::remove_file(&path).unwrap();
    // the sidecar's name taken by a directory: the build cannot publish
    // (as a read-only index directory)
    let blocker = path.clone();
    std::fs::create_dir(&blocker).unwrap();
    let o = SearchOptions {
        query: format!("*{}*", s(&[SHIN, LAMED])),
        ..Default::default()
    };
    let expected = run(&index, &lines, &o, true);
    assert_eq!(run(&index, &lines, &o, false), expected);
    wait_repair(&index);
    let problem = index.fm_sidecar_problem().expect("the failure");
    assert!(problem.contains("FM sidecar rebuild failed: "), "{problem}");
    assert!(
        temps(dir.path()).is_empty(),
        "a failed build left its temp file"
    );
    // more searches: same results, no new attempt
    for _ in 0..5 {
        assert_eq!(run(&index, &lines, &o, false), expected);
        assert!(!index.fm_sidecar_rebuilding());
    }
    assert_eq!(starts(&index), 1);
    assert_eq!(
        index.fm_sidecar_problem().as_deref(),
        Some(problem.as_str())
    );
    // an explicit build is the retry: it reports the same failure...
    assert!(index.build_fm_sidecar().is_err());
    // ...and once the cause is gone it builds
    std::fs::remove_dir(&blocker).unwrap();
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar());
    assert_eq!(index.fm_sidecar_problem(), None);
    assert_eq!(run(&index, &lines, &o, false), expected);
    assert_eq!(starts(&index), 1);
    drop(dir);
}

#[test]
fn no_rebuild_on_several_segments_or_while_a_writer_is_open() {
    let lines = corpus();
    let (_dir, index, _path) = broken_index(&lines);
    let o = SearchOptions {
        query: format!("*{}*", s(&[SHIN, LAMED])),
        ..Default::default()
    };
    // an open writer holds it off
    let mut w = index.writer(60_000_000, 1).unwrap();
    index.search_options(&o).unwrap();
    assert!(!index.fm_sidecar_rebuilding());
    assert_eq!(starts(&index), 0);
    // a second segment: the index does not qualify
    w.add(&line(1_000_000, &s(&[ALEF, BET, SHIN, LAMED])))
        .unwrap();
    w.commit(None).unwrap();
    drop(w);
    assert_eq!(index.reader.searcher().segment_readers().len(), 2);
    index.search_options(&o).unwrap();
    assert!(!index.fm_sidecar_rebuilding());
    assert_eq!(starts(&index), 0);
    // merged to one segment: the next search starts it
    index.writer(60_000_000, 1).unwrap().merge_all().unwrap();
    index.search_options(&o).unwrap();
    wait_repair(&index);
    assert_eq!(starts(&index), 1);
    assert!(index.has_fm_sidecar());
}

#[test]
fn concurrent_searches_during_a_rebuild_stay_correct() {
    let lines = corpus();
    let (_dir, index, _path) = broken_index(&lines);
    let queries = [
        format!("*{}*", s(&[SHIN, LAMED])),
        format!("{}~1", s(&[ALEF, BET, SHIN, LAMED, ALEF])),
    ];
    let opts: Vec<SearchOptions> = queries
        .iter()
        .map(|q| SearchOptions {
            query: q.clone(),
            ..Default::default()
        })
        .collect();
    let expected: Vec<Outcome> = opts.iter().map(|o| run(&index, &lines, o, true)).collect();
    index
        .fm_repair
        .test_only_delay_ms
        .store(200, Ordering::Relaxed);
    std::thread::scope(|scope| {
        for t in 0..4 {
            let (index, lines, opts, expected) = (&index, &lines, &opts, &expected);
            scope.spawn(move || {
                for i in 0..20 {
                    let k = (t + i) % opts.len();
                    assert_eq!(&run(index, lines, &opts[k], false), &expected[k]);
                }
            });
        }
    });
    wait_repair(&index);
    assert_eq!(starts(&index), 1);
    assert!(index.has_fm_sidecar());
    for (o, want) in opts.iter().zip(&expected) {
        assert_eq!(&run(&index, &lines, o, false), want);
    }
}

#[test]
fn a_leftover_temp_file_is_removed_on_open_and_before_a_build() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    let seg = index.reader.searcher().segment_readers()[0].segment_id();
    let tmp = crate::fm_sidecar::sidecar_path(dir.path(), seg).with_extension("fmi.tmp");
    let other = dir.path().join("0123.fmi.99999-3.tmp");
    // an interrupted build left these behind
    std::fs::write(&tmp, b"half").unwrap();
    std::fs::write(&other, b"half").unwrap();
    let young = dir.path().join("0123.fmi.99999-4.tmp");
    std::fs::write(&young, b"just created").unwrap();
    age(&tmp);
    age(&other);
    assert!(index.build_fm_sidecar().unwrap());
    assert!(!tmp.exists() && !other.exists());
    // a temp just created (maybe not locked yet) is never a leftover
    assert!(young.exists());
    drop(index);
    std::fs::write(&other, b"half").unwrap();
    age(&other);
    let _index = LineIndex::open(dir.path()).unwrap();
    assert!(!other.exists(), "open must remove a leftover temp file");
}

/// Issue #29: a writer open and a commit clean leftover temps too (same
/// rule: an old, unlocked temp goes; a young one stays).
#[test]
fn a_leftover_temp_file_is_removed_by_a_writer() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    let old = dir.path().join("0123.fmi.99999-5.tmp");
    let young = dir.path().join("0123.fmi.99999-6.tmp");
    std::fs::write(&old, b"half").unwrap();
    std::fs::write(&young, b"just created").unwrap();
    age(&old);
    let mut w = index.writer(50_000_000, 1).unwrap();
    assert!(
        !old.exists(),
        "a writer open must remove a leftover temp file"
    );
    assert!(young.exists());
    std::fs::write(&old, b"half").unwrap();
    age(&old);
    w.commit(None).unwrap();
    assert!(!old.exists(), "a commit must remove a leftover temp file");
    assert!(young.exists());
}

#[test]
fn dropping_the_index_stops_a_background_rebuild_promptly() {
    let lines = corpus();
    let (_dir, index, path) = broken_index(&lines);
    index
        .fm_repair
        .test_only_delay_ms
        .store(60_000, Ordering::Relaxed);
    index
        .search_options(&SearchOptions {
            query: format!("*{}*", s(&[SHIN, LAMED])),
            ..Default::default()
        })
        .unwrap();
    assert!(index.fm_sidecar_rebuilding());
    let repair = index.fm_repair.clone();
    let begun = std::time::Instant::now();
    drop(index); // never waits for the thread
    assert!(begun.elapsed() < std::time::Duration::from_millis(500));
    // the thread ends (drops its handle) long before its 60 s delay
    while std::sync::Arc::strong_count(&repair) > 1 {
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(5),
            "the rebuild did not stop"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!repair.running());
    // nothing written: the broken file is untouched, no temp left
    assert_eq!(std::fs::read(&path).unwrap(), vec![7u8; 100]);
    assert!(temps(path.parent().unwrap()).is_empty());
}

/// Makes `path` a minute old (older than any live build's fresh temp).
fn age(path: &std::path::Path) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
}

/// The sidecar temp files in `dir`.
fn temps(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_str().unwrap().ends_with(".tmp"))
        .collect()
}

#[test]
fn a_temp_file_of_a_live_build_is_never_removed() {
    use fs4::fs_std::FileExt;
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    // another process's build in progress: its temp file is locked
    let live = dir.path().join("0123.fmi.424242-0.tmp");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&live)
        .unwrap();
    FileExt::lock_exclusive(&file).unwrap();
    age(&live);
    assert!(index.build_fm_sidecar().unwrap());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    assert!(live.exists(), "a locked temp file was removed");
    // the build ended without finishing (lock released): it goes
    FileExt::unlock(&file).unwrap();
    drop(file);
    drop(index);
    let _index = LineIndex::open(dir.path()).unwrap();
    assert!(!live.exists());
}

#[test]
fn a_cancelled_fm_build_stops() {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let r = crate::fm_index::build_cancellable(["ab", "cd"], Some(&flag));
    assert!(r.is_err_and(|e| e.0 == crate::fm_index::BUILD_CANCELLED));
}

#[test]
fn concurrent_lookups_open_the_sidecar_once() {
    // issue #30: single flight, several threads arriving together
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let searcher = index.reader.searcher();
                barrier.wait();
                assert!(matches!(
                    index.fm.lookup(&index.dir, &searcher, index.fields.text),
                    crate::fm_sidecar::FmLookup::Ready(_)
                ));
            });
        }
    });
    assert_eq!(index.fm.test_only_opens.load(Ordering::Relaxed), 1);
    // a broken file is shared too: one open, every caller gets its reason
    let path = fmi_path(dir.path());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    std::fs::write(&path, vec![7u8; 100]).unwrap();
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let searcher = index.reader.searcher();
                barrier.wait();
                assert!(matches!(
                    index.fm.lookup(&index.dir, &searcher, index.fields.text),
                    crate::fm_sidecar::FmLookup::Unusable(_)
                ));
            });
        }
    });
    assert_eq!(index.fm.test_only_opens.load(Ordering::Relaxed), 1);
}

#[test]
fn a_wait_for_another_open_is_cancellable_and_plain_searches_never_wait() {
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    let id = index.reader.searcher().segment_readers()[0].segment_id();
    // another caller is "opening" the sidecar and never finishes
    index.fm.test_only_set_loading(id, true);
    // a search with no leading-* or fuzzy word does not touch the sidecar
    let plain = SearchOptions {
        query: s(&[SHIN, LAMED]),
        ..Default::default()
    };
    index.search_options(&plain).unwrap();
    // an FM search waits; cancelling it stops the wait
    let token = CancelToken::new();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            let o = SearchOptions {
                query: format!("*{}*", s(&[SHIN, LAMED])),
                ..Default::default()
            };
            index.search_options_cancellable(&o, Some(token.clone()))
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!waiter.is_finished(), "the FM search did not wait");
        token.cancel();
        assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
    });
    assert_eq!(index.fm.test_only_opens.load(Ordering::Relaxed), 0);
    // the flight ends: the next caller opens it once
    index.fm.test_only_set_loading(id, false);
    assert!(index.has_fm_sidecar());
    assert_eq!(index.fm.test_only_opens.load(Ordering::Relaxed), 1);
}

#[test]
fn an_unusable_sidecar_met_by_an_exclude_word_still_gives_the_notice() {
    // issue #30: the sidecar is looked up on first use, here by the
    // negative query only (built after the positive groups)
    let lines = corpus();
    let (dir, index) = index_over(&lines, false);
    assert!(index.build_fm_sidecar().unwrap());
    let path = fmi_path(dir.path());
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    std::fs::write(&path, vec![7u8; 100]).unwrap();
    let o = SearchOptions {
        query: s(&[SHIN, LAMED]),
        exclude: Some(crate::options::ExcludeOptions {
            query: format!("*{}", s(&[ALEF, BET])),
            ..Default::default()
        }),
        ..Default::default()
    };
    let r = index.search_options(&o).unwrap();
    assert_eq!(r.notices(), [NOTICE_FM_SIDECAR_UNUSABLE.to_string()]);
}

/// Otzaria's open-letter word options (advanced prefixes / suffixes, part
/// of word, with their letter limits, grammatical affixes, ktiv, the
/// Aramaic swap, nikud / te'amim on a keep_marks index) go through the
/// sidecar: the same hits, terms and truncated flag as the walk, capped and
/// uncapped.
#[test]
fn open_letter_options_fm_equals_walk() {
    const HE: char = '\u{05D4}';
    const VAV: char = '\u{05D5}';
    const MEM: char = '\u{05DE}';
    const FINAL_MEM: char = '\u{05DD}';
    const TAV: char = '\u{05EA}';
    const YOD: char = '\u{05D9}';
    let mut lines = corpus();
    let mut n = lines.len() as u64;
    for w in [
        s(&[SHIN, LAMED, FINAL_MEM]),
        s(&[SHIN, LAMED, MEM, VAV, TAV]),
        s(&[BET, SHIN, LAMED, MEM, YOD, FINAL_MEM]),
        s(&[BET, SHIN, LAMED, HE]),
        s(&[BET, SHIN, LAMED, TAV, VAV]),
        s(&[HE, BET, SHIN, LAMED, VAV, TAV]),
        s(&[SHIN, VAV, LAMED, ALEF]),
        s(&[SHIN, NIK, LAMED, ALEF, NIK2]),
        s(&[SHIN, LAMED, '"', ALEF]),
    ] {
        lines.push(line(n, &w));
        n += 1;
    }
    let words: Vec<String> = vec![
        s(&[SHIN, LAMED]),
        s(&[SHIN, LAMED, ALEF]),
        s(&[SHIN, NIK, LAMED, ALEF]),
        s(&[SHIN, TAAM, LAMED]),
        s(&[BET, SHIN, LAMED, HE]),
        s(&[SHIN, LAMED, FINAL_MEM]),
    ];
    type Set = fn(&mut SearchOptions);
    let option_sets: Vec<(&str, Set)> = vec![
        ("advanced_suffixes", |o| o.advanced_suffixes = true),
        ("suffixes max 1", |o| {
            o.advanced_suffixes = true;
            o.suffix_max_letters = Some(1);
        }),
        ("part_of_word", |o| o.part_of_word = true),
        ("part_of_word max 1", |o| {
            o.part_of_word = true;
            o.part_of_word_max_letters = Some(1);
        }),
        ("advanced_prefixes", |o| o.advanced_prefixes = true),
        ("prefixes + grammar suffixes", |o| {
            o.advanced_prefixes = true;
            o.grammar_suffixes = true;
        }),
        ("suffixes + grammar prefixes", |o| {
            o.advanced_suffixes = true;
            o.grammar_prefixes = true;
        }),
        ("part_of_word + ktiv", |o| {
            o.part_of_word = true;
            o.ktiv_male_haser = true;
        }),
        ("suffixes + aramaic", |o| {
            o.advanced_suffixes = true;
            o.aramaic_suffixes = true;
            o.aramaic_prefixes = true;
        }),
    ];
    let (mut cases, mut with_hits, mut capped) = (0, 0, 0);
    for keep_marks in [true, false] {
        let (_dir, index) = index_over(&lines, keep_marks);
        assert!(index.build_fm_sidecar().unwrap());
        for (wi, word) in words.iter().enumerate() {
            for (name, set) in &option_sets {
                for mask in 0..8u8 {
                    let mut o = SearchOptions {
                        query: word.clone(),
                        match_nikud: mask & 1 != 0,
                        match_teamim: mask & 2 != 0,
                        ignore_quotes: mask & 4 != 0,
                        ..Default::default()
                    };
                    set(&mut o);
                    let fm = run(&index, &lines, &o, false);
                    let walk = run(&index, &lines, &o, true);
                    assert_eq!(
                        fm, walk,
                        "keep_marks={keep_marks} word #{wi} {name} mask={mask}"
                    );
                    cases += 1;
                    with_hits += usize::from(!fm.0.is_empty());
                    o.max_expanded_terms = 3;
                    let fm = run(&index, &lines, &o, false);
                    let walk = run(&index, &lines, &o, true);
                    assert_eq!(
                        fm, walk,
                        "capped: keep_marks={keep_marks} word #{wi} {name} mask={mask}"
                    );
                    capped += usize::from(fm.2);
                }
            }
        }
    }
    assert_eq!(cases, 2 * 6 * 9 * 8);
    assert!(
        with_hits > cases / 4,
        "too few cases found anything: {with_hits}"
    );
    assert!(capped > 0, "the cap was never hit");
}

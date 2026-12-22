//! A line regex's word-position candidates (`seforim_engine::search::_line_shape`)
//! never miss a match: random patterns over random libraries, each pattern's
//! candidates compared with a brute-force run of the pattern over every line.
//! `SEFORIM_LINE_FUZZ=<patterns>,<lines>` sets the size (CI runs it large).

use seforim_engine::search::_line_shape::{positions_fit, without};
use seforim_engine::search::_regex::line::LineView;
use seforim_engine::search::_regex::parse_line;
use seforim_engine::*;

fn build(dir: &std::path::Path, options: IndexOptions, texts: &[String], segments: usize) -> LineIndex {
    let index = LineIndex::create_sample(dir, options).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    let per = texts.len().div_ceil(segments.max(1));
    for (i, text) in texts.iter().enumerate() {
        w.add(&LineDoc {
            line_id: 100 + i as u64,
            position: i as u64,
            book_id: 1 + (i / 100) as u64,
            text: text.clone(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
        if (i + 1) % per == 0 {
            w.commit(None).unwrap();
        }
    }
    w.commit(None).unwrap();
    index
}

fn regex(q: &str) -> SearchOptions {
    SearchOptions { line_regex: Some(q.into()), ..Default::default() }
}

/// Every line `pattern` matches is a candidate; returns (matches, candidates),
/// None when the pattern is not a line pattern. A search error fails.
fn check(index: &LineIndex, lines: &[String], pattern: &str, view: &mut LineView) -> Option<(usize, usize)> {
    let plan = parse_line(pattern).ok()?;
    let mut result = index
        .search_options_streaming(&regex(pattern), None)
        .unwrap_or_else(|e| panic!("{pattern}: the search failed: {e}"));
    result.pull(usize::MAX, None).unwrap_or_else(|e| panic!("{pattern}: {e}"));
    let found: std::collections::BTreeSet<u64> = result.hits.iter().map(|h| h.line_id).collect();
    let mut matches = 0;
    for (i, text) in lines.iter().enumerate() {
        view.fill(text, false);
        if plan.is_match(&view.text) {
            matches += 1;
            assert!(found.contains(&(100 + i as u64)), "{pattern}: line {text:?} matches but is no candidate");
        }
    }
    Some((matches, found.len()))
}

/// A small deterministic generator (xorshift64*).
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

const VOCAB: &[&str] = &[
    "אמר", "רבי", "יוחנן", "שמע", "ישראל", "אמרו", "ורבי", "אבא", "בר", "ר'", "ש\"ס", "מר", "רבא", "אמר", "רבי", "12", "Abc",
    "תורה", "ספר", "ץ",
];

/// A word of more than 128 UTF-8 bytes: no term, it only takes a position.
fn long_word() -> String {
    "אב".repeat(40)
}

/// A random line: words with punctuation, markup, entities, nikud,
/// presentation forms, invisible chars, a maqaf, a sof pasuq, `|`, paired
/// readings, edge enumerators (spaced or glued) and over-long words.
fn random_line(r: &mut Rng) -> String {
    let mut out = String::new();
    if r.chance(20) {
        out.push_str(r.pick(&["(א) ", "[ב] ", "(12) ", "{ג} ", "(א'''ב) ", "(*) ", "(א)", "[ב]"]));
    }
    let n = 1 + r.below(10);
    for i in 0..n {
        if i > 0 {
            out.push_str(r.pick(&[
                " ", " ", " ", ", ", " - ", "־", "&nbsp;", " : ", "  ", ". ", "|", "׃ ", "&amp;", "<br>", ",,", "\u{200D}", "'''",
            ]));
        }
        let w = r.pick(VOCAB);
        match r.below(16) {
            0 => out.push_str(&format!("<b>{w}</b>")),
            1 => out.push_str(&format!("({w}) [{}]", r.pick(VOCAB))),
            2 if w.starts_with('א') => out.push_str(&w.replacen('א', "אָ", 1)),
            3 => out.push_str(&format!("{w}{}", r.pick(VOCAB))),
            4 => out.push_str(&long_word()),
            5 if w.starts_with('ש') => out.push_str(&w.replacen('ש', "\u{FB2A}", 1)),
            6 => out.push_str(&format!("{w}\u{200B}")),
            _ => out.push_str(w),
        }
    }
    if r.chance(15) {
        out.push_str(r.pick(&[" (מט)", " {ד}", ".", ":", "{ה}"]));
    }
    out
}

/// A random line pattern: word atoms (whole, cut, letter classes, optional
/// letters, alternation, an empty alternative), gaps of every kind,
/// optional groups, more alternatives than the compiler expands, and anchors.
fn random_pattern(r: &mut Rng) -> String {
    let atom = |r: &mut Rng| -> String {
        let w = r.pick(VOCAB).to_string();
        match r.below(14) {
            0 => w.chars().skip(1).collect(),
            1 => w.chars().take(2).collect(),
            2 => format!("[אבר]{}", w.chars().skip(1).collect::<String>()),
            3 => format!("{w}\\w*"),
            4 => format!("({w}|{})", r.pick(VOCAB)),
            5 => format!("({w}|)"),
            6 => r.pick(&["[א-ת]?", "[א-ת]*", "ץ*", "[א-ת]{0,2}"]).to_string(),
            7 => format!("{w}[א-ת]{{0,2}}"),
            8 => long_word(),
            9 => {
                // more alternatives than the compiler expands
                let alts: Vec<String> = (0..40).map(|i| format!("{}{i}", VOCAB[i % VOCAB.len()])).collect();
                format!("({}|{w})", alts.join("|"))
            }
            _ => w,
        }
    };
    let gaps = [
        " ", " ", "\\s+", ".*", ".{0,6}", "\\s+\\S+\\s+", "(\\S+\\s){1,2}", "[ ,]+", " (רבי )?", "\\W+", ", ", ".", " .* ",
        " [א-ת.]+ ", "[א-ת]*\\s", " [^\\s,]+ ", ",[א-ת]?,", ",[א-ת]*,", ",ץ*,", "(\\s|,)+", ",,",
    ];
    if r.chance(8) {
        // no word at all, the whole line: only its length bounds it
        return r
            .pick(&["/^.{3} .{3}$/", "/^.{1,4}( .{1,4})?$/", "/^\\S+$/", "/^[^ ]{2,5}\\s\\S{1,3}$/", "/^(.{2}|.{9}) .$/", "/^.{0,12}$/", "/^\\W*\\w{2}\\W*$/"])
            .to_string();
    }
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
        out.push_str(r.pick(&[" ", "\\s", " \\S+", ",[א-ת]?,רבי"]));
    }
    if r.chance(35) {
        out.push('$');
    }
    format!("/{out}/")
}

fn sizes() -> (usize, usize) {
    std::env::var("SEFORIM_LINE_FUZZ")
        .ok()
        .and_then(|v| {
            let (p, l) = v.split_once(',')?;
            Some((p.trim().parse().ok()?, l.trim().parse().ok()?))
        })
        .unwrap_or((300, 400))
}

/// One flavour: a random library, `patterns` random patterns.
fn fuzz(seed: u64, options: IndexOptions, segments: usize, fm: bool, patterns: usize, lines: usize) {
    let mut r = Rng(seed);
    let texts: Vec<String> = (0..lines).map(|_| random_line(&mut r)).collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), options, &texts, segments);
    if fm {
        assert!(index.build_fm_sidecar().unwrap());
    }
    let mut view = LineView::default();
    let (mut ran, mut matches, mut candidates) = (0usize, 0usize, 0usize);
    for _ in 0..patterns {
        let pattern = random_pattern(&mut r);
        if let Some((m, c)) = check(&index, &texts, &pattern, &mut view) {
            ran += 1;
            matches += m;
            candidates += c;
        }
    }
    assert!(ran * 2 > patterns, "{ran} of {patterns} patterns were line patterns");
    eprintln!("{options:?} segments {segments} fm {fm}: {ran} patterns, {matches} matches, {candidates} candidates of {} lines", ran * lines);
}

#[test]
fn line_regex_candidates_hold_every_match() {
    let (patterns, lines) = sizes();
    fuzz(0x9E37_79B9_7F4A_7C15, IndexOptions { positions: true, keep_marks: false }, 1, true, patterns, lines);
    fuzz(0x1234_5678_9ABC_DEF1, IndexOptions { positions: true, keep_marks: true }, 3, false, patterns, lines);
    fuzz(0x0F0F_F0F0_1357_9BDF, IndexOptions { positions: true, keep_marks: false }, 2, false, patterns, lines);
}

/// The dropped-word paths: with caps this low most words name "too much",
/// so chains lose atoms and their gaps add up. Process-wide caps: alone in
/// a process of its own.
#[test]
fn line_regex_candidates_hold_every_match_with_words_dropped() {
    const CHILD: &str = "SEFORIM_TEST_ALONE";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["search::_regex::line_fuzz::line_regex_candidates_hold_every_match_with_words_dropped", "--exact", "--test-threads=1"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the check in its own process failed");
        return;
    }
    let (patterns, lines) = sizes();
    seforim_engine::search::_regex::line::set_clause_caps_for_tests(3, 40);
    fuzz(0x5555_AAAA_3333_CCCC, IndexOptions { positions: true, keep_marks: false }, 1, true, patterns, lines);
    fuzz(0x7777_1111_9999_EEEE, IndexOptions { positions: true, keep_marks: false }, 2, false, patterns, lines);
}

/// The misses QA found (a letter class that may be absent read as a word
/// the line must hold): fixed cases.
#[test]
fn line_regex_optional_letters_are_no_word() {
    let lines: Vec<String> = [
        "אמר,,רבי",
        "רבי שמע",
        "ץ ספר",
        "(*) מר|אמר,,ש\"סיוחנן'''Abc",
        "(*) אבא|שמע&nbsp;ABC<br>ספר",
        "אבא",
        "שמע",
        "x מרים",
        "(א) אבא בר",
        "אבא בר (ב)",
        "אב,גד הו",
        "<b>אבג</b> דהו",
        "ab&amp;cd ef",
        "ABC אבא בר",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), IndexOptions { positions: true, keep_marks: false }, &lines, 1);
    let mut view = LineView::default();
    for pattern in [
        "/^אמר,[א-ת]?,רבי/",
        "/^אמר,[א-ת]*,רבי/",
        "/^אמר,ץ*,רבי/",
        "/[א-ת]* אבא[א-ת]{0,2}/",
        "/[א-ת]? (רבי )?(שמע|מר)/",
        "/[א-ת]*[ ,]+מר\\w*/",
        "/^(רבי|) שמע/",
        "/^.{3} .{3}$/",
        "/^.{1,5} .{1,3}$/",
        "/^.{2},.{2} .{2}$/",
        "/^\\w+ \\w+$/",
        // case-insensitive (the plan's classes come folded from the parse)
        "/^abc אבא/",
        "/^a[b]C.{1,5}בר/",
    ] {
        let (matches, _) = check(&index, &lines, pattern, &mut view).unwrap_or_else(|| panic!("{pattern}: not a line pattern"));
        assert!(matches > 0, "{pattern}: the case matches a line");
    }
}

/// [`without`] and [`positions_fit`] on a known chain:
/// `^אמר רבי .{0,4} משום$` = three atoms, `^` within 2 of the start, one
/// word apart, then 1..=4 apart, `$` within 2 of the last content word.
#[test]
fn a_chain_without_a_word_and_its_positions() {
    let plan = parse_line("/^אמר רבי [א-ת ]{0,4} משום$/").unwrap();
    let [shape] = plan.shapes.as_slice() else { panic!("one chain: {:?}", plan.shapes) };
    assert_eq!(shape.atoms.len(), 3);
    assert_eq!(shape.gaps, vec![(1, Some(1)), (1, Some(4))]);
    assert_eq!((shape.start_max, shape.end_slack), (Some(2), Some(2)));
    // the middle word dropped: the gaps add up
    let kept = without(shape, &[true, false, true]).unwrap();
    assert_eq!(kept.gaps, vec![(2, Some(5))]);
    assert_eq!((kept.start_max, kept.end_slack), (Some(2), Some(2)));
    assert!(positions_fit(&kept, &[vec![0], vec![3]], 4));
    assert!(!positions_fit(&kept, &[vec![0], vec![8]], 9), "too far apart");
    assert!(!positions_fit(&kept, &[vec![3], vec![5]], 6), "not at the start");
    assert!(!positions_fit(&kept, &[vec![0], vec![3]], 10), "not at the end");
    // the first word dropped: the start bound moves past its gap
    let kept = without(shape, &[false, true, true]).unwrap();
    assert_eq!((kept.start_max, kept.gaps.clone()), (Some(3), vec![(1, Some(4))]));
    // the last word dropped: the end bound moves past its gap
    let kept = without(shape, &[true, true, false]).unwrap();
    assert_eq!(kept.end_slack, Some(6));
    assert!(without(shape, &[false, false, false]).is_none());
}

//! The tests of `seforim_engine::inline_suggest`, over the public API.

use seforim_engine::inline_suggest::*;
use seforim_engine::*;
use std::collections::HashMap;

/// How many of the last typed words may start a phrase (the engine's limit,
/// which the reference scan below follows).
const MAX_ANCHORS: usize = 8;
use seforim_engine::index::lines::{IndexOptions, LineDoc};

struct Lib {
    _dir: tempfile::TempDir,
    index: LineIndex,
    texts: HashMap<u64, String>,
}

/// (book, text) lines in catalog order, the line id = position + 1.
fn lib(lines: &[(u64, &str)], segments: usize) -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
    let mut w = index.writer(60_000_000, 1).unwrap();
    let mut texts = HashMap::new();
    let per = lines.len().div_ceil(segments);
    for (i, (book, text)) in lines.iter().enumerate() {
        let id = i as u64 + 1;
        w.add(&LineDoc { line_id: id, position: i as u64, book_id: *book, text: (*text).into(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
        texts.insert(id, text.to_string());
        if (i + 1) % per == 0 {
            w.commit(None).unwrap();
        }
    }
    w.commit(None).unwrap();
    drop(w);
    Lib { _dir: dir, index, texts }
}

fn ranks(books: &[&[u64]]) -> Vec<CompletionRank> {
    let mut r: Vec<_> = books.iter().map(|b| CompletionRank { books: Some(b.to_vec()), position_ranges: None }).collect();
    r.push(CompletionRank::default());
    r
}

fn run(lib: &Lib, s: &mut CompletionSession, text: &str) -> CompletionStep {
    s.set_text(text);
    loop {
        match s.next(&lib.index, None).unwrap() {
            CompletionStep::NeedTexts { line_ids } => {
                s.add_texts(line_ids.iter().map(|id| (*id, lib.texts.get(id).cloned())).collect::<Vec<_>>());
            }
            CompletionStep::Paused => {}
            done => return done,
        }
    }
}

fn super_words(step: &CompletionStep) -> Option<String> {
    words(step)
}

fn words(step: &CompletionStep) -> Option<String> {
    match step {
        CompletionStep::Found { completion } => Some(completion.words.join(" ")),
        _ => None,
    }
}

const LINES: &[(u64, &str)] = &[
    (1, "red fox jumps over the lazy dog"),
    (1, "blue fox sleeps all day"),
    (2, "he said red fox jumps high and away"),
    (2, "we saw red fox jumping far"),
    (3, "red and a fox apart"),
    (3, "green tree <b>grows</b> r\"k tall, very tall"),
];

#[test]
fn the_first_rank_holding_the_phrase_decides() {
    for segments in [1, 3] {
        let lib = lib(LINES, segments);
        let o = CompletionOptions { ranks: ranks(&[&[1]]), ..Default::default() };
        let mut s = lib.index.completion(o);
        let step = run(&lib, &mut s, "red fox ju");
        assert_eq!(words(&step).as_deref(), Some("jumps over the lazy dog"));
        let CompletionStep::Found { completion } = step else { unreachable!() };
        assert_eq!((completion.line_id, completion.rank, completion.places), (1, 0, 1));
        assert_eq!(&LINES[0].1[completion.utf16_start..completion.utf16_end], "jumps over the lazy dog");
        // the base book stops fitting: the next rank answers
        assert_eq!(words(&run(&lib, &mut s, "red fox jumps hi")).as_deref(), Some("high and away"));
    }
}

#[test]
fn two_continuations_show_nothing_until_one_is_left() {
    let lib = lib(LINES, 1);
    let mut s = lib.index.completion(CompletionOptions::default());
    assert_eq!(run(&lib, &mut s, "red fox ju"), CompletionStep::Open);
    assert_eq!(words(&run(&lib, &mut s, "red fox jumpi")).as_deref(), Some("jumping far"));
    assert_eq!(run(&lib, &mut s, "red fox ju"), CompletionStep::Open);
    assert_eq!(run(&lib, &mut s, "red fox zz"), CompletionStep::None);
}

#[test]
fn leading_words_outside_the_quote_and_left_out_quotes() {
    let lib = lib(LINES, 1);
    let mut s = lib.index.completion(CompletionOptions::default());
    assert_eq!(words(&run(&lib, &mut s, "as it is written blue fox ")).as_deref(), Some("sleeps all day"));
    let step = run(&lib, &mut s, "tree grows rk ta");
    assert_eq!(words(&step).as_deref(), Some("tall very tall"));
}

#[test]
fn a_killed_match_goes_on_with_the_next_letters() {
    let mut lines: Vec<(u64, String)> = (0..500).map(|i| (1, format!("common words apart number{i}"))).collect();
    lines.push((2, "common words together at last".into()));
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    for segments in [1, 4] {
        let lib = lib(&lines, segments);
        let o = CompletionOptions { line_limit: 20, ..Default::default() };
        let mut s = lib.index.completion(o);
        assert_eq!(run(&lib, &mut s, "common words "), CompletionStep::TooMany);
        assert_eq!(words(&run(&lib, &mut s, "common words t")).as_deref(), Some("together at last"));
        assert_eq!(run(&lib, &mut s, "common words "), CompletionStep::TooMany);
        assert_eq!(words(&run(&lib, &mut s, "common words apart number49")), None);
        assert_eq!(words(&run(&lib, &mut s, "common words apart number49")), None);
    }
}

#[test]
fn typing_on_before_the_texts_come_loses_nothing() {
    let lib = lib(LINES, 1);
    let mut s = lib.index.completion(CompletionOptions::default());
    s.set_text("blue fox s");
    assert!(matches!(s.next(&lib.index, None).unwrap(), CompletionStep::NeedTexts { .. }));
    assert_eq!(words(&run(&lib, &mut s, "blue fox sl")).as_deref(), Some("sleeps all day"));
    // a line the host no longer has is skipped
    let mut s = lib.index.completion(CompletionOptions::default());
    s.set_text("blue fox s");
    let CompletionStep::NeedTexts { line_ids } = s.next(&lib.index, None).unwrap() else { panic!() };
    s.add_texts([]);
    assert!(matches!(s.next(&lib.index, None).unwrap(), CompletionStep::NeedTexts { .. }));
    s.add_texts(line_ids.iter().map(|id| (*id, None)));
    assert_eq!(s.next(&lib.index, None).unwrap(), CompletionStep::None);
    // an answer to an earlier question does not settle the later one
    let mut s = lib.index.completion(CompletionOptions::default());
    s.set_text("blue fox s");
    s.next(&lib.index, None).unwrap();
    s.set_text("red fox jumpi");
    s.next(&lib.index, None).unwrap();
    s.add_texts([(2, Some(LINES[1].1.to_string()))]);
    assert_eq!(words(&run(&lib, &mut s, "red fox jumpi")).as_deref(), Some("jumping far"));
}

#[test]
fn a_long_text_keeps_a_bounded_state_and_answers_as_a_fresh_one() {
    let long: Vec<String> = (0..120).map(|i| format!("w{i}")).collect();
    let a = format!("{} endone", long.join(" "));
    let b = format!("other {} endtwo", long[60..].join(" "));
    let lib = lib(&[(1, &a), (1, &b)], 1);
    let mut s = lib.index.completion(CompletionOptions::default());
    let mut text = String::new();
    for w in &long {
        text.push_str(w);
        run(&lib, &mut s, &text);
        text.push(' ');
        run(&lib, &mut s, &text);
    }
    assert_eq!(run(&lib, &mut s, &text), CompletionStep::Open);
    assert_eq!(run(&lib, &mut lib.index.completion(CompletionOptions::default()), &text), CompletionStep::Open);
}

#[test]
fn a_phrase_too_common_lets_a_shorter_one_decide() {
    // book 1: the quote; book 2: many lines with the leading words scattered
    let mut lines: Vec<(u64, String)> = vec![(1, "aa bb cc dd".to_string())];
    lines.extend((0..30).map(|i| (2, format!("bb qq x{i} aa"))));
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let lib = lib(&lines, 1);
    let mut s = lib.index.completion(CompletionOptions { line_limit: 20, ranks: ranks(&[&[1], &[2]]), ..Default::default() });
    assert_eq!(words(&run(&lib, &mut s, "qq aa bb ")).as_deref(), Some("cc dd"));
}

#[test]
fn a_kill_still_over_the_limit_reads_nothing_new() {
    let lines: Vec<(u64, String)> = (0..500).map(|i| (1, format!("common words apart number{i}"))).collect();
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let lib = lib(&lines, 1);
    let mut s = lib.index.completion(CompletionOptions { line_limit: 20, ..Default::default() });
    for text in ["common words a", "common words ap", "common words apa", "common words apart "] {
        assert_eq!(run(&lib, &mut s, text), CompletionStep::TooMany, "{text}");
    }
}

#[test]
fn a_paused_match_ends_with_the_same_answer() {
    // two common words that meet once
    let mut lines: Vec<(u64, String)> =
        (0..3000).map(|i| (1, if i % 2 == 0 { format!("left x{i}") } else { format!("right y{i}") })).collect();
    lines.push((1, "left right meeting here".into()));
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    for segments in [1, 3] {
        let lib = lib(&lines, segments);
        let mut s = lib.index.completion(CompletionOptions { work_limit: 300, ..Default::default() });
        s.set_text("left right ");
        let mut pauses = 0;
        while s.next(&lib.index, None).unwrap() == CompletionStep::Paused {
            pauses += 1;
        }
        assert!(pauses > 3, "{pauses}");
        assert_eq!(words(&run(&lib, &mut s, "left right me")).as_deref(), Some("meeting here"));
    }
}

#[test]
fn an_opening_quote_after_a_space_leaves_the_word_finished() {
    let lib = lib(&[(1, "aa red fox jumps over"), (1, "aa red foxes run")], 1);
    for text in ["aa red fox ", "aa red fox \"", "aa red fox (", "aa red fox '"] {
        let mut s = lib.index.completion(CompletionOptions::default());
        assert_eq!(words(&run(&lib, &mut s, text)).as_deref(), Some("jumps over"), "{text}");
    }
}

#[test]
fn paired_readings_and_words_too_long_for_the_index() {
    let long = format!("red fox {} end", "a".repeat(140));
    let lib = lib(&[(1, "aa bb (xa) [xb] cc dd"), (2, &long), (2, "red fox aab")], 1);
    let o = || CompletionOptions { line_limit: usize::MAX, ..Default::default() };
    for text in ["aa bb ", "aa bb x", "aa bb xb"] {
        assert_eq!(words(&run(&lib, &mut lib.index.completion(o()), text)).as_deref(), Some("xb cc dd"), "{text}");
    }
    assert_eq!(words(&run(&lib, &mut lib.index.completion(o()), "aa bb (xa) [xb] c")).as_deref(), Some("cc dd"));
    let mut s = lib.index.completion(o());
    for text in ["red fox ", "red fox a"] {
        let fresh = run(&lib, &mut lib.index.completion(o()), text);
        assert_eq!(run(&lib, &mut s, text), fresh, "{text}");
    }
    // the other place goes on with a word that is not offered: no single continuation
    assert_eq!(run(&lib, &mut lib.index.completion(o()), "red fox "), CompletionStep::Open);
}

#[test]
fn the_second_reading_is_the_one_compared() {
    for texts in [["aa bb (xa) [xb] cc dd", "aa bb xa cc dd ee"], ["aa bb (xa) [xb] cc dd ee ff", "aa bb xa cc dd"]] {
        let lib = lib(&[(1, texts[0]), (1, texts[1])], 1);
        assert_eq!(run(&lib, &mut lib.index.completion(CompletionOptions::default()), "aa bb "), CompletionStep::Open);
    }
}

#[test]
fn a_divine_name_matches_in_any_spelling() {
    // the names as code points (never written out): the full forms in the text,
    // the placeholder forms typed
    let full = "\u{05D9}\u{05D4}\u{05D5}\u{05D4}";
    let he_geresh = "\u{05D4}'";
    let elohim = "\u{05D0}\u{05DC}\u{05D4}\u{05D9}\u{05DD}";
    let elokim_vav = "\u{05D0}\u{05DC}\u{05D5}\u{05E7}\u{05D9}\u{05DD}";
    let lib = lib(&[(1, &format!("aa {full} bb cc dd")), (2, &format!("ee {elohim} ff gg hh"))], 1);
    let words = |text: &str| words(&run(&lib, &mut lib.index.completion(CompletionOptions::default()), text));
    assert_eq!(words(&format!("aa {he_geresh} ")).as_deref(), Some("bb cc dd"));
    assert_eq!(words(&format!("ee {elokim_vav} ")).as_deref(), Some("ff gg hh"));
    // a prefix letter stays: vav + he-geresh finds vav + the full form
    let vav = "\u{05D5}";
    let prefixed = self::lib(&[(1, &format!("ii {vav}{full} jj kk ll"))], 1);
    let typed = format!("ii {vav}{he_geresh} ");
    assert_eq!(super_words(&run(&prefixed, &mut prefixed.index.completion(CompletionOptions::default()), &typed)).as_deref(), Some("jj kk ll"));
    // the names as a writer's filter shows them: hyphens inside the name joined
    let elohim_nb = "\u{05D0}\u{2011}\u{05DC}\u{05D4}\u{05D9}\u{05DD}";
    assert_eq!(words(&format!("ee {elohim_nb} ")).as_deref(), Some("ff gg hh"));
    let full_nb = "\u{05D9}\u{2011}\u{05D4}\u{2011}\u{05D5}\u{2011}\u{05D4}";
    assert_eq!(words(&format!("aa {full_nb} ")).as_deref(), Some("bb cc dd"));
    // a plain hyphen inside the name joined too
    assert_eq!(words("ee \u{05D0}-\u{05DC}\u{05D4}\u{05D9}\u{05DD} ").as_deref(), Some("ff gg hh"));
    // shin + the dalet form is another word: never read as the name, never offered
    let shin = "\u{05E9}";
    let dalet_form = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
    let other = self::lib(&[(1, &format!("mm {shin}{full} nn oo pp")), (2, &format!("qq {shin}{dalet_form} rr ss tt"))], 1);
    let other_words = |text: &str| super_words(&run(&other, &mut other.index.completion(CompletionOptions::default()), text));
    assert_ne!(other_words(&format!("mm {shin}{dalet_form} ")).as_deref(), Some("nn oo pp"));
    assert_ne!(other_words(&format!("qq {shin}{he_geresh} ")).as_deref(), Some("rr ss tt"));
}

/// A plain hyphen in another word stays (the words on both sides stay apart).
#[test]
fn a_hyphen_outside_a_divine_name_stays() {
    let lib = lib(&[(1, "kk \u{05D1}-\u{05D2} mm nn")], 1);
    let typed = "kk \u{05D1}-\u{05D2} ";
    assert_eq!(super_words(&run(&lib, &mut lib.index.completion(CompletionOptions::default()), typed)).as_deref(), Some("mm nn"));
}

#[test]
fn deleted_lines_marks_and_position_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: true }).unwrap();
    let texts = ["בָּרָא אֶחָד שָׁלוֹם", "ברא אחד שלום", "ברא אחד דבר", "ברא אחד סוף"];
    let mut w = index.writer(60_000_000, 1).unwrap();
    let line = |i: usize| LineDoc { line_id: i as u64 + 1, position: i as u64, book_id: 1, text: texts[i].into(), scope_key: None, no_cross: false, extra: Vec::new() };
    for i in 0..4 {
        w.add(&line(i)).unwrap();
    }
    w.commit(None).unwrap();
    w.delete(3);
    w.commit(None).unwrap();
    drop(w);
    let lib = Lib { _dir: dir, index, texts: texts.iter().enumerate().map(|(i, t)| (i as u64 + 1, t.to_string())).collect() };
    let rank = |a, b| vec![CompletionRank { books: None, position_ranges: Some(vec![(a, b)]) }];
    let ask = |ranks| run(&lib, &mut lib.index.completion(CompletionOptions { ranks, ..Default::default() }), "ברא אחד ");
    assert_eq!(words(&ask(rank(0, 2))).as_deref(), Some("שלום"));
    assert_eq!(words(&ask(rank(3, 3))).as_deref(), Some("סוף"));
    assert_eq!(ask(rank(2, 2)), CompletionStep::None);
    assert_eq!(ask(vec![CompletionRank::default()]), CompletionStep::Open);
}

/// Typing letter by letter, with deletes, answers as a new session does.
#[test]
fn typing_on_equals_matching_afresh() {
    let vocab = ["aa", "ab", "ba", "abc", "b\"c", "bc"];
    let mut seed = 7u64;
    let mut draw = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let lines: Vec<(u64, String)> =
        (0..300).map(|i| (i / 60, (0..9).map(|_| vocab[draw(vocab.len())]).collect::<Vec<_>>().join(" "))).collect();
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    for segments in [1, 3] {
        let lib = lib(&lines, segments);
        for limit in [3, 25, 1000] {
            let o = CompletionOptions { ranks: ranks(&[&[3], &[0, 1]]), line_limit: limit, ..Default::default() };
            let mut typed = lib.index.completion(o.clone());
            let mut text = String::new();
            for _ in 0..400 {
                if draw(4) == 0 || text.len() > 40 {
                    for _ in 0..=draw(5) {
                        text.pop();
                    }
                } else {
                    text.push(['a', 'b', 'c', ' ', ' '][draw(5)]);
                }
                let fresh = run(&lib, &mut lib.index.completion(o.clone()), &text);
                assert_eq!(run(&lib, &mut typed, &text), fresh, "{text:?} limit {limit}");
            }
        }
    }
}

/// The answer read straight off every line, with no index and no state:
/// the longest start first, then the ranks in order.
fn scan(lines: &[(u64, &str)], ranks: &[CompletionRank], text: &str, max_words: usize) -> CompletionStep {
    let clean = |w: &str| w.replace('"', "");
    let half = !text.is_empty() && !text.ends_with(' ');
    let mut typed: Vec<&str> = text.split_whitespace().collect();
    let prefix = if half { typed.pop().unwrap_or("") } else { "" };
    for start in typed.len().saturating_sub(MAX_ANCHORS + 1)..typed.len().saturating_sub(1) {
        let phrase = &typed[start..];
        for (rank, r) in ranks.iter().enumerate() {
            let mut tails: Vec<(u64, Vec<&str>)> = Vec::new();
            for (i, (book, line)) in lines.iter().enumerate() {
                if r.books.as_ref().is_some_and(|b| !b.contains(book)) {
                    continue;
                }
                let w: Vec<&str> = line.split_whitespace().collect();
                for p in 0..w.len() {
                    let fits = phrase.iter().enumerate().all(|(k, t)| w.get(p + k).is_some_and(|f| f == t || clean(f) == *t))
                        && (prefix.is_empty() || w.get(p + phrase.len()).is_some_and(|f| clean(f).starts_with(&clean(prefix))));
                    if fits {
                        tails.push((i as u64 + 1, w[p + phrase.len()..].iter().take(max_words).copied().collect()));
                    }
                }
            }
            if tails.is_empty() {
                continue;
            }
            let most = tails.iter().map(|t| t.1.len()).max().unwrap();
            let (_, best) = tails.iter().find(|t| t.1.len() == most).unwrap();
            let count = (0..most).take_while(|&k| tails.iter().all(|t| t.1.get(k).is_none_or(|w| clean(w) == clean(best[k])))).count();
            if count == 0 || (count == 1 && !prefix.is_empty() && clean(best[0]) == clean(prefix)) {
                return CompletionStep::Open;
            }
            let line_id = tails.iter().find(|t| t.1.len() == most).unwrap().0;
            return CompletionStep::Found {
                completion: Completion {
                    line_id,
                    rank,
                    utf16_start: 0,
                    utf16_end: 0,
                    words: best[..count].iter().map(|w| w.to_string()).collect(),
                    places: tails.len(),
                },
            };
        }
    }
    CompletionStep::None
}

#[test]
fn equals_a_plain_scan_of_the_lines() {
    let vocab = ["aa", "ab", "ba", "abc", "b\"c", "bc", "cab", "cb"];
    let mut seed = 99u64;
    let mut draw = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let lines: Vec<(u64, String)> =
        (0..300).map(|i| (i / 60, (0..9).map(|_| vocab[draw(vocab.len())]).collect::<Vec<_>>().join(" "))).collect();
    let lines: Vec<(u64, &str)> = lines.iter().map(|(b, t)| (*b, t.as_str())).collect();
    let ranks = ranks(&[&[3], &[0, 1]]);
    for segments in [1, 3] {
        let lib = lib(&lines, segments);
        let (mut found, mut open) = (0, 0);
        for _ in 0..1500 {
            // a piece of a line, its last word cut somewhere, at times after other words
            let line: Vec<&str> = lines[draw(lines.len())].1.split(' ').collect();
            let from = draw(6);
            let mut text = if draw(4) == 0 { "zz aa ".to_string() } else { String::new() };
            text.push_str(&line[from..from + 2 + draw(2)].join(" "));
            for _ in 0..draw(3) {
                text.pop();
            }
            if draw(3) == 0 {
                text.push(' ');
            }
            let o = CompletionOptions { ranks: ranks.clone(), line_limit: 10_000, ..Default::default() };
            let mut got = run(&lib, &mut lib.index.completion(o), &text);
            if let CompletionStep::Found { completion } = &mut got {
                (completion.utf16_start, completion.utf16_end) = (0, 0);
                found += 1;
            }
            open += (got == CompletionStep::Open) as u32;
            assert_eq!(got, scan(&lines, &ranks, &text, 8), "{text:?}");
        }
        assert!(found > 100 && open > 100, "{found} {open}");
    }
}

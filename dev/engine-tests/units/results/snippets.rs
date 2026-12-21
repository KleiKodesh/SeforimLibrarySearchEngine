//! The tests of `seforim_engine::results::snippets`, over the public API.

mod from_positions;
mod query_groups;

use seforim_engine::results::snippets::*;
use seforim_engine::*;

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn slice16(s: &str, start: usize, end: usize) -> String {
    String::from_utf16(&utf16(s)[start..end]).unwrap()
}

#[test]
fn no_match_when_a_group_is_absent() {
    let mut loc = SnippetWindowLocator::default();
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["זז"]]);
    let d = loc.locate("אב גד הו", &p, false, 0);
    assert!(!d.is_match);
    assert_eq!(d.score, usize::MAX);
    assert!(d.mark_ranges.is_empty());
}

#[test]
fn tightest_window_and_tie_keeps_earliest() {
    let mut loc = SnippetWindowLocator::new(0);
    // "אב" appears twice; the window אב..גד at the end is tighter than אב(0)..גד
    let text = "אב קק קק קק אב גד";
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["גד"]]);
    let d = loc.locate(text, &p, false, 0);
    assert!(d.is_match);
    assert_eq!(slice16(text, d.snap_start, d.snap_end), "אב גד");
    assert_eq!(d.word_distance, 0);
    // tie: two equal windows → the earlier one wins (strict <)
    let text2 = "אב גד קק אב גד";
    let d2 = loc.locate(text2, &p, false, 0);
    assert_eq!(d2.snap_start, 0);
    assert_eq!(slice16(text2, d2.snap_start, d2.snap_end), "אב גד");
}

#[test]
fn context_snap_and_ellipsis() {
    let mut loc = SnippetWindowLocator::new(1);
    let text = "אא בב גג דד הה";
    let p = PreparedQueryGroups::from_groups(&[vec!["גג"]]);
    let d = loc.locate(text, &p, false, 0);
    // 1 word of context each side: "בב גג דד"
    assert_eq!(slice16(text, d.snap_start, d.snap_end), "בב גג דד");
    assert!(d.leading_ellipsis);
    assert!(d.trailing_ellipsis);
    assert_eq!(d.window_word_count, 3);
    // at the line start: snap_start = 0 and no leading ellipsis
    let p0 = PreparedQueryGroups::from_groups(&[vec!["אא"]]);
    let d0 = loc.locate(text, &p0, false, 0);
    assert_eq!(d0.snap_start, 0);
    assert!(!d0.leading_ellipsis);
    // at the line end: snap_end = raw length, no trailing ellipsis
    let p4 = PreparedQueryGroups::from_groups(&[vec!["הה"]]);
    let d4 = loc.locate(text, &p4, false, 0);
    assert_eq!(d4.snap_end, utf16(text).len());
    assert!(!d4.trailing_ellipsis);
}

#[test]
fn marks_every_query_token_in_window_with_ordinal() {
    let mut loc = SnippetWindowLocator::new(8);
    let text = "גג אב קק גג אב";
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["גג"]]);
    let d = loc.locate(text, &p, false, 0);
    let marks: Vec<_> = d.marks().collect();
    // all 4 query tokens are in the (whole-line) window; ordinals: אב=0, גג=1
    assert_eq!(marks.len(), 4);
    assert_eq!(marks[0], (0, 2, 1));
    assert_eq!(marks[1], (3, 2, 0));
    assert_eq!(marks[2], (9, 2, 1));
    assert_eq!(marks[3], (12, 2, 0));
    for (start, len, _) in &marks {
        let w = slice16(text, *start, start + len);
        assert!(w == "אב" || w == "גג", "{w}");
    }
}

#[test]
fn word_distance_and_original_group_count() {
    let mut loc = SnippetWindowLocator::new(0);
    let text = "אב קק קק גד";
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["גד"]]);
    assert_eq!(loc.locate(text, &p, false, 0).word_distance, 2);
    // a third (skipped-wildcard) slot counted in the denominator
    assert_eq!(loc.locate(text, &p, false, 3).word_distance, 1);
}

#[test]
fn any_occurrence_set_within_the_distance_passes() {
    // A x x B ... A long B: the char-tightest pair is 2 words apart, the
    // later (wider in chars) pair 1: distance 1 passes on the later pair.
    let text = "aaa bb cc ddd yy zz aaa qqqqqqqqqqqqqqqqqqqqqqqq ddd";
    let p = PreparedQueryGroups::from_groups(&[vec!["aaa"], vec!["ddd"]]);
    let mut loc = SnippetWindowLocator::new(0);
    assert_eq!(loc.locate(text, &p, false, 0).word_distance, 2);
    loc.tokenize(text);
    for ordered in [false, true] {
        let d = loc.locate_tokenized_within(&p, &[], ordered, 0, 1);
        assert!(d.is_match, "ordered={ordered}");
        assert_eq!(d.word_distance, 1, "ordered={ordered}");
        assert_eq!(&text[d.snap_start..d.snap_end], "aaa qqqqqqqqqqqqqqqqqqqqqqqq ddd");
        // none within distance 0: the tightest overall, which the caller drops
        let d = loc.locate_tokenized_within(&p, &[], ordered, 0, 0);
        assert_eq!(d.word_distance, 2, "ordered={ordered}");
    }
}

#[test]
fn paired_reading_counts_one_position() {
    // (X) [Y] Z: Y shares X's position, so Y..Z and X..Z are adjacent.
    let text = "\u{05D0}\u{05D1} (\u{05D2}\u{05D3}) [\u{05D4}\u{05D5}] \u{05D6}\u{05D7}";
    let mut loc = SnippetWindowLocator::new(0);
    let p = PreparedQueryGroups::from_groups(&[vec!["\u{05D0}\u{05D1}"], vec!["\u{05D6}\u{05D7}"]]);
    assert_eq!(loc.locate(text, &p, false, 0).word_distance, 1);
    let ordered = Proximity::Ordered { gaps: vec![0] };
    assert!(prox_lines(text, &[&["\u{05D4}\u{05D5}"], &["\u{05D6}\u{05D7}"]], &ordered).is_some());
    assert!(prox_lines(text, &[&["\u{05D2}\u{05D3}"], &["\u{05D6}\u{05D7}"]], &ordered).is_some());
    assert!(prox_lines(text, &[&["\u{05D0}\u{05D1}"], &["\u{05D4}\u{05D5}"]], &ordered).is_some());
    assert!(prox_lines(text, &[&["\u{05D0}\u{05D1}"], &["\u{05D6}\u{05D7}"]], &ordered).is_none());
    let window = Proximity::AnyOrder { max_span: 1 };
    assert!(prox_lines(text, &[&["\u{05D6}\u{05D7}"], &["\u{05D4}\u{05D5}"]], &window).is_some());
}

#[test]
fn paired_readings_never_chain_in_order() {
    // (X) [Y]: one word slot, so X then Y is no ordered pair, on the
    // text (char span) and under the word rule alike; a real next word is.
    let (x, y, z) = ("\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}", "\u{05D6}\u{05D7}");
    let text = format!("\u{05D0}\u{05D1} ({x}) [{y}] {z}");
    for word in [false, true] {
        let mut loc = SnippetWindowLocator::new(0);
        loc.set_word_span(word);
        let p = PreparedQueryGroups::from_groups(&[vec![x], vec![y]]);
        assert!(!loc.locate(&text, &p, true, 0).is_match, "word {word}");
        assert!(loc.locate(&text, &p, false, 0).is_match, "word {word}");
        let p = PreparedQueryGroups::from_groups(&[vec![x], vec![y], vec![z]]);
        assert!(!loc.locate(&text, &p, true, 0).is_match, "word {word}");
        let p = PreparedQueryGroups::from_groups(&[vec![y], vec![z]]);
        let d = loc.locate(&text, &p, true, 0);
        assert!(d.is_match && d.word_distance == 0, "word {word}");
    }
}

#[test]
fn token_in_two_groups_covers_both() {
    let mut loc = SnippetWindowLocator::new(0);
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["אב", "גד"]]);
    let d = loc.locate("קק אב קק", &p, false, 0);
    assert!(d.is_match);
    assert_eq!(d.window_word_count, 1);
}

#[test]
fn ordered_match() {
    let mut loc = SnippetWindowLocator::new(0);
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["גד"]]);
    assert!(loc.locate("גד אב", &p, false, 0).is_match);
    assert!(!loc.locate("גד אב", &p, true, 0).is_match);
    assert!(loc.locate("אב גד", &p, true, 0).is_match);
}

#[test]
fn safety_ceiling_never_trims_into_the_match() {
    let mut loc = SnippetWindowLocator::new(8);
    // two groups 300 long words apart: the match itself exceeds 4000
    // visible chars → context is trimmed away, match kept whole
    let long = "א".repeat(29);
    let mut words = vec!["אב".to_string()];
    words.extend(std::iter::repeat(long.clone()).take(300));
    words.push("גד".to_string());
    let text = format!("{} {} {}", long, words.join(" "), long);
    let p = PreparedQueryGroups::from_groups(&[vec!["אב"], vec!["גד"]]);
    let d = loc.locate(&text, &p, false, 0);
    assert!(d.is_match);
    let shown = slice16(&text, d.snap_start, d.snap_end);
    assert!(shown.starts_with("אב"));
    assert!(shown.ends_with("גד"));
    assert_eq!(d.window_word_count, 302);
}

#[test]
fn partial_matching_min_groups() {
    let mut loc = SnippetWindowLocator::new(0);
    // one token in two groups: covered jumps 0 -> 2 with min_groups 1
    let p = PreparedQueryGroups::from_groups(&[vec!["תורה"], vec!["תורה", "משה"], vec!["סיני"]]);
    loc.set_min_groups(1);
    let d = loc.locate("אב תורה גד", &p, true, 0);
    assert!(d.is_match);
    assert_eq!(d.word_distance, 0);
    // min 2 of 3: the tightest window holding two groups; order ignored
    loc.set_min_groups(2);
    let d = loc.locate("סיני אב משה גד תורה", &p, true, 0);
    assert!(d.is_match);
    assert_eq!(d.word_distance, 0); // תורה alone is groups 0+1: a one-token window
    let d = loc.locate("סיני אב משה גד", &p, true, 0);
    assert!(d.is_match);
    assert_eq!(d.word_distance, 1); // "סיני אב משה": groups 2 and 1
    // all groups (0): FtsLib's rule, order enforced
    loc.set_min_groups(0);
    let d = loc.locate("סיני אב משה גד תורה", &p, true, 0);
    assert!(!d.is_match);
}

fn prox_lines(text: &str, groups: &[&[&str]], proximity: &Proximity) -> Option<(String, usize)> {
    let mut loc = SnippetWindowLocator::new(0);
    let p = PreparedQueryGroups::from_groups(groups);
    loc.tokenize(text);
    let d = loc.locate_proximity_tokenized(&p, proximity);
    d.is_match.then(|| (slice16(text, d.snap_start, d.snap_end).trim_end().to_string(), d.word_distance))
}

#[test]
fn proximity_ordered_per_pair_gaps() {
    let ordered = |gaps: &[u32]| Proximity::Ordered { gaps: gaps.to_vec() };
    let g: &[&[&str]] = &[&["ויאמר"], &["אל"], &["משה"]];
    // Otzaria's advanced_custom_spacing_is_enforced_per_pair
    let spacing = ordered(&[2, 0]);
    assert!(prox_lines("ויאמר ה' צבאות אל משה", g, &spacing).is_some());
    assert!(prox_lines("ויאמר אל העם ואל משה", g, &spacing).is_none());
    // exactly at the limit / one past it
    assert!(prox_lines("ויאמר אא בב אל משה", g, &spacing).is_some());
    assert!(prox_lines("ויאמר אא בב גג אל משה", g, &spacing).is_none());
    // order matters
    assert!(prox_lines("משה אל ויאמר", g, &ordered(&[5, 5])).is_none());
    // a later start is the only one that reaches the next word
    let (w, d) = prox_lines("ויאמר אא בב גג ויאמר אל משה", g, &spacing).unwrap();
    assert_eq!((w.as_str(), d), ("ויאמר אל משה", 0));
    // the tightest satisfying window, not the tightest cover
    let two: &[&[&str]] = &[&["אב"], &["גד"]];
    let (w, _) = prox_lines("גד אב קק גד", two, &ordered(&[3])).unwrap();
    assert_eq!(w, "אב קק גד");
}

#[test]
fn proximity_any_order_window() {
    let any = |max_span| Proximity::AnyOrder { max_span };
    let g: &[&[&str]] = &[&["חייב"], &["להחזיר"]];
    // Otzaria's any_order_finds_reversed_words_within_the_window_only:
    // two words, distance d → max_span d + 1
    let lines = ["חייב להחזיר", "להחזיר חייב", "להחזיר את החפץ חייב", "להחזיר את החפץ הזה חייב", "חייב לשלם ולא להחזיר"];
    let hits = |span| (0..lines.len()).filter(|&i| prox_lines(lines[i], g, &any(span)).is_some()).collect::<Vec<_>>();
    assert_eq!(hits(1), [0, 1]);
    assert_eq!(hits(3), [0, 1, 2, 4]);
    assert_eq!(hits(4), [0, 1, 2, 3, 4]);
    // repeated words each need their own token
    let twice: &[&[&str]] = &[&["אמר"], &["אמר"]];
    assert!(prox_lines("אמר רבי יוחנן", twice, &any(5)).is_none());
    assert!(prox_lines("אמר רבי אמר", twice, &any(1)).is_none());
    assert!(prox_lines("אמר רבי אמר", twice, &any(2)).is_some());
    let three: &[&[&str]] = &[&["רבי"], &["אמר"], &["רבי"]];
    assert!(prox_lines("אמר רבי אמר", three, &any(10)).is_none());
    // a token in two groups: the matching gives each group its own
    let shared: &[&[&str]] = &[&["אב", "גד"], &["אב"]];
    assert!(prox_lines("אב קק", shared, &any(5)).is_none());
    let (w, _) = prox_lines("אב קק גד", shared, &any(5)).unwrap();
    assert_eq!(w, "אב קק גד");
    // the tightest window wins
    let (w, d) = prox_lines("להחזיר את חייב להחזיר", g, &any(5)).unwrap();
    assert_eq!((w.as_str(), d), ("חייב להחזיר", 0));
}

/// Brute force: the tightest window (token span, then earliest) where
/// every group takes its own token, last minus first <= max_span.
fn any_order_reference(groups_per_token: &[Vec<usize>], k: usize, max_span: usize) -> Option<(usize, usize)> {
    fn place(g: usize, k: usize, l: usize, r: usize, gpt: &[Vec<usize>], used: &mut Vec<usize>) -> bool {
        if g == k {
            return true;
        }
        for t in l..=r {
            if !used.contains(&t) && gpt[t].contains(&g) {
                used.push(t);
                if place(g + 1, k, l, r, gpt, used) {
                    return true;
                }
                used.pop();
            }
        }
        false
    }
    let n = groups_per_token.len();
    let mut best: Option<(usize, usize)> = None;
    for r in 0..n {
        for l in (r.saturating_sub(max_span)..=r).rev() {
            if place(0, k, l, r, groups_per_token, &mut Vec::new()) {
                if best.is_none_or(|b| r - l < b.1 - b.0) {
                    best = Some((l, r));
                }
                break;
            }
        }
    }
    best
}

#[test]
fn proximity_any_order_equals_brute_force() {
    // words of equal width, so the char span orders like the token span
    let vocab = ["אב", "גד", "הו", "זח", "קק"];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut loc = SnippetWindowLocator::new(0);
    for _ in 0..3000 {
        let k = 1 + next(4) as usize;
        // each group: one or two of the first four words (shared tokens)
        let groups: Vec<Vec<&str>> = (0..k)
            .map(|_| {
                let a = vocab[next(4) as usize];
                let b = vocab[next(4) as usize];
                if next(2) == 0 { vec![a] } else { vec![a, b] }
            })
            .collect();
        let n = 1 + next(12) as usize;
        let words: Vec<&str> = (0..n).map(|_| vocab[next(5) as usize]).collect();
        let text = words.join(" ");
        let max_span = next(6) as usize;
        let gpt: Vec<Vec<usize>> = words
            .iter()
            .map(|w| (0..k).filter(|&g| groups[g].contains(w)).collect())
            .collect();
        let want = any_order_reference(&gpt, k, max_span);
        let p = PreparedQueryGroups::from_groups(&groups);
        loc.tokenize(&text);
        let d = loc.locate_proximity_tokenized(&p, &Proximity::AnyOrder { max_span: max_span as u32 });
        let got = d.is_match.then(|| {
            let start = (0..n).position(|i| words[..i].iter().map(|w| w.chars().count() + 1).sum::<usize>() == d.snap_start).unwrap();
            (start, start + d.word_distance + k - 1)
        });
        // the located window's token span must equal the reference's
        assert_eq!(got.map(|(l, r)| r - l), want.map(|(l, r)| r - l), "{text} {groups:?} span {max_span}");
        assert_eq!(got.is_some(), want.is_some());
    }
}

#[test]
fn proximity_any_order_dense_broad_group_is_fast() {
    // 2,000 tokens; three groups take every token (a broad walk), two
    // take a word found every sixth token: no window of span 4 holds two
    // of those, so every window is matched and fails.
    let mut words = Vec::new();
    for i in 0..2000 {
        words.push(if i % 6 == 0 { "בב" } else { "אא" });
    }
    let text = words.join(" ");
    let broad = vec!["אא", "בב"];
    let groups = vec![broad.clone(), broad.clone(), broad, vec!["בב"], vec!["בב"]];
    let p = PreparedQueryGroups::from_groups(&groups);
    let mut loc = SnippetWindowLocator::new(0);
    let t = std::time::Instant::now();
    loc.tokenize(&text);
    assert!(!loc.locate_proximity_tokenized(&p, &Proximity::AnyOrder { max_span: 4 }).is_match);
    assert!(loc.locate_proximity_tokenized(&p, &Proximity::AnyOrder { max_span: 6 }).is_match);
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
}

#[test]
fn inline_tags_inside_window_offsets() {
    let mut loc = SnippetWindowLocator::new(0);
    let text = "קק ורא<b>ה</b> טוב";
    let p = PreparedQueryGroups::from_groups(&[vec!["וראה"]]);
    let d = loc.locate(text, &p, false, 0);
    let (start, len, _) = d.marks().next().unwrap();
    assert_eq!(slice16(text, start, start + len), "ורא<b>ה</b>");
}

/// The index's view of a text: each word's (position, term id) for the
/// words that are `terms`, as the postings give them (one per position
/// and term).
fn postings_of(text: &str, terms: &[String]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    seforim_engine::tokenizer::html_tokenizer::scan_with(text, false, |w, s| {
        if let Some(i) = terms.iter().position(|t| t == w) {
            out.push((s.position as u32, i as u32));
        }
    });
    out.sort_unstable();
    out.dedup();
    out
}

#[test]
fn positioned_locate_equals_hashed_locate() {
    let a = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let b = "\u{05D1}\u{05D9}\u{05EA}";
    let c = "\u{05DE}\u{05E9}\u{05D4}";
    let texts = [
        format!("{a} x {b} {c} {a} y y {b}"),
        format!("({a}) [{a}] {b} <b>{c}</b> &nbsp; {a}\u{05B8} {b}"),
        format!("{c} {}", "z ".repeat(40) + b),
        format!("{a}\"{b} {a}' {b},{c}. {a}"),
        format!("{}{a} {b}", "w ".repeat(30)),
        format!("{a} {b} {}", "q ".repeat(50)),
        String::new(),
        "x y z".to_string(),
    ];
    let groups = [vec![a.to_string()], vec![b.to_string()]];
    let p = PreparedQueryGroups::from_groups(&groups);
    let terms: Vec<String> = vec![a.into(), b.into(), c.into()];
    let map: Vec<u32> = terms.iter().map(|t| p.get(t).map_or(u32::MAX, |x| x.ordinal as u32)).collect();
    for ctx in [0, 1, 3, 10] {
        for t in &texts {
            let occ = postings_of(t, &terms);
            let mut x = SnippetWindowLocator::new(ctx);
            let mut y = SnippetWindowLocator::new(ctx);
            x.tokenize(t);
            assert!(y.tokenize_positioned(t, &[0], &[&occ], &terms), "{}", t.escape_unicode());
            for ordered in [false, true] {
                let dx = x.locate_tokenized(&p, ordered, 0);
                let ex = (dx.is_match, dx.score, dx.word_distance, dx.window_word_count, dx.snap_start, dx.snap_end, dx.mark_ranges.to_vec());
                let dy = y.locate_tokenized_mapped(&p, &map, ordered, 0);
                let ey = (dy.is_match, dy.score, dy.word_distance, dy.window_word_count, dy.snap_start, dy.snap_end, dy.mark_ranges.to_vec());
                assert_eq!(ex, ey, "ctx {ctx} {}", t.escape_unicode());
            }
            for prox in [Proximity::Ordered { gaps: vec![1] }, Proximity::AnyOrder { max_span: 3 }] {
                let dx = x.locate_proximity_tokenized(&p, &prox);
                let ex = (dx.is_match, dx.score, dx.snap_start, dx.snap_end, dx.mark_ranges.to_vec());
                let dy = y.locate_proximity_tokenized_mapped(&p, &map, &prox);
                let ey = (dy.is_match, dy.score, dy.snap_start, dy.snap_end, dy.mark_ranges.to_vec());
                assert_eq!(ex, ey, "ctx {ctx} {}", t.escape_unicode());
            }
        }
    }
    // two lines joined by a space: positions local to each line
    let (l1, l2) = (&texts[0], &texts[2]);
    let joined = format!("{l1} {l2}");
    let (o1, o2) = (postings_of(l1, &terms), postings_of(l2, &terms));
    let mut x = SnippetWindowLocator::new(3);
    let mut y = SnippetWindowLocator::new(3);
    x.tokenize(&joined);
    assert!(y.tokenize_positioned(&joined, &[0, l1.len() + 1], &[&o1, &o2], &terms));
    let dx = x.locate_tokenized(&p, false, 0);
    let ex = (dx.score, dx.snap_start, dx.snap_end, dx.mark_ranges.to_vec());
    let dy = y.locate_tokenized_mapped(&p, &map, false, 0);
    assert_eq!(ex, (dy.score, dy.snap_start, dy.snap_end, dy.mark_ranges.to_vec()));
    // positions that do not match the text: refused (the caller falls back)
    let wrong = postings_of(&texts[1], &terms);
    assert!(!y.tokenize_positioned(&texts[0], &[0], &[&wrong], &terms));
}

#[test]
fn light_tokens_equal_full_tokens_and_the_scan_stops() {
    let text = "\u{05D0}\u{05D1} (\u{05D2}) [\u{05D3}] <b>\u{05D4}</b>\u{05B8} &amp; 12 \u{05D5}\"\u{05D6} end";
    let mut full = TextTokens::default();
    let a: Vec<_> = full.tokenize(text).iter().map(|t| (t.utf16_start, t.utf16_end, t.visible_start, t.letters, t.position)).collect();
    let len = full.raw_utf16_len();
    let mut light = TextTokens::default();
    let b: Vec<_> =
        light.tokenize_light(text, |_| true).iter().map(|t| (t.utf16_start, t.utf16_end, t.visible_start, t.letters, t.position)).collect();
    assert_eq!(a, b);
    assert_eq!(len, light.raw_utf16_len());
    let mut seen = 0;
    let c = light.tokenize_light(text, |_| {
        seen += 1;
        seen < 3
    });
    assert_eq!(c.len(), 3);
    assert_eq!(light.raw_utf16_len(), len, "the whole text's length even after a stop");
}
// ── Issue #4: marks only the tokens of full occurrences ──────────────

/// The marked words of a descriptor, in order.
fn marked(text: &str, d: &SnippetDescriptor<'_>) -> Vec<String> {
    d.marks().map(|(s, l, _)| slice16(text, s, s + l)).collect()
}

/// The issue's line (Moshe and Aharon said shalom, and after that Moshe
/// the priest went) and its query words, as escapes.
const MOSHE: &str = "\u{05DE}\u{05E9}\u{05D4}";
const AHARON: &str = "\u{05D5}\u{05D0}\u{05D4}\u{05E8}\u{05DF}";
fn issue4_line() -> String {
    format!(
        "{MOSHE} {AHARON} \u{05D0}\u{05DE}\u{05E8}\u{05D5} \u{05E9}\u{05DC}\u{05D5}\u{05DD} \
         \u{05D5}\u{05D0}\u{05D7}\u{05E8} \u{05DB}\u{05DA} {MOSHE} \u{05DB}\u{05D4}\u{05DF} \u{05D4}\u{05DC}\u{05DA}"
    )
}

#[test]
fn issue4_marks_only_the_full_occurrence() {
    let text = issue4_line();
    let p = PreparedQueryGroups::from_groups(&[vec![MOSHE], vec![AHARON]]);
    let terms: Vec<String> = vec![MOSHE.into(), AHARON.into()];
    let map: Vec<u32> = terms.iter().map(|t| p.get(t).map_or(u32::MAX, |x| x.ordinal as u32)).collect();
    let occ = postings_of(&text, &terms);
    let want = vec![MOSHE.to_string(), AHARON.to_string()];
    for ctx in [0, 8] {
        for positioned in [false, true] {
            let mut loc = SnippetWindowLocator::new(ctx);
            if positioned {
                assert!(loc.tokenize_positioned(&text, &[0], &[&occ], &terms));
            } else {
                loc.tokenize(&text);
            }
            let m: &[u32] = if positioned { &map } else { &[] };
            // Otzaria ordered gap 0
            let d = loc.locate_proximity_tokenized_mapped(&p, m, &Proximity::Ordered { gaps: vec![0] });
            assert!(d.is_match);
            assert_eq!(marked(&text, &d), want, "ordered ctx {ctx} positioned {positioned}");
            // any order, span 1
            let d = loc.locate_proximity_tokenized_mapped(&p, m, &Proximity::AnyOrder { max_span: 1 });
            assert_eq!(marked(&text, &d), want, "any order ctx {ctx} positioned {positioned}");
            // FtsLib distance 0
            let d = loc.locate_tokenized_within(&p, m, true, 0, 0);
            assert_eq!(marked(&text, &d), want, "ftslib ctx {ctx} positioned {positioned}");
            // FtsLib without a distance: every query word in the snippet (unchanged)
            let d = loc.locate_tokenized_within(&p, m, false, 0, usize::MAX);
            assert_eq!(d.marks().count(), if ctx == 0 { 2 } else { 3 });
            // in order: only the ordered occurrence (the last word has no
            // second word after it)
            let d = loc.locate_tokenized_within(&p, m, true, 0, usize::MAX);
            assert_eq!(marked(&text, &d), want, "in order ctx {ctx} positioned {positioned}");
        }
    }
}

#[test]
fn issue4_repeated_phrase_marks_both_and_alternatives_do_not_mix() {
    let (a, b, c) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}");
    let mut loc = SnippetWindowLocator::new(8);
    // two full occurrences: both marked
    let text = format!("{a} {b} x {a} {b} y {a}");
    let p = PreparedQueryGroups::from_groups(&[vec![a], vec![b]]);
    loc.tokenize(&text);
    for prox in [Proximity::Ordered { gaps: vec![0] }, Proximity::AnyOrder { max_span: 1 }] {
        let d = loc.locate_proximity_tokenized(&p, &prox);
        assert_eq!(marked(&text, &d), [a, b, a, b], "{prox:?}");
    }
    let d = loc.locate_tokenized_within(&p, &[], false, 0, 0);
    assert_eq!(marked(&text, &d), [a, b, a, b]);
    // a group's alternative (a or c) that completes no occurrence stays unmarked
    let text = format!("{a} {b} {c} x {c} {b}");
    let p = PreparedQueryGroups::from_groups(&[vec![a, c], vec![b]]);
    loc.tokenize(&text);
    let d = loc.locate_proximity_tokenized(&p, &Proximity::Ordered { gaps: vec![0] });
    assert_eq!(marked(&text, &d), [a, b, c, b]);
    let text = format!("{a} {b} {c} x y {b}");
    loc.tokenize(&text);
    let d = loc.locate_proximity_tokenized(&p, &Proximity::Ordered { gaps: vec![0] });
    assert_eq!(marked(&text, &d), [a, b]);
}

#[test]
fn issue4_partial_keeps_every_query_word() {
    let (a, b) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}");
    let mut loc = SnippetWindowLocator::new(8);
    loc.set_min_groups(1);
    let text = format!("{a} x y z {b}");
    let p = PreparedQueryGroups::from_groups(&[vec![a], vec![b]]);
    loc.tokenize(&text);
    let d = loc.locate_tokenized_within(&p, &[], false, 0, usize::MAX);
    assert_eq!(marked(&text, &d), [a, b]);
}

#[test]
fn issue4_cross_line_marks_only_the_crossing_occurrence() {
    let (a, b) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}");
    let p = PreparedQueryGroups::from_groups(&[vec![a], vec![b]]);
    let mut loc = SnippetWindowLocator::new(8);
    // ordered: a on the first line, b on the next
    let (l1, l2) = (format!("{b} q {a}"), format!("{b} z {a}"));
    let joined = format!("{l1}\n{l2}");
    loc.tokenize_pair(&l1, &l2);
    let d = loc.locate_proximity_tokenized(&p, &Proximity::Ordered { gaps: vec![5] });
    assert!(d.is_match);
    assert_eq!(d.marks().map(|m| m.0).collect::<Vec<_>>(), [5, 8]);
    assert_eq!(marked(&joined, &d), [a, b]);
    // distance / any order: only the pair at the break
    let (l1, l2) = (format!("{a} q q q {a}"), format!("{b} q q q {b}"));
    let joined = format!("{l1}\n{l2}");
    let at = l1.chars().count();
    loc.tokenize_pair(&l1, &l2);
    let d = loc.locate_proximity_tokenized(&p, &Proximity::AnyOrder { max_span: 1 });
    assert_eq!(d.marks().map(|m| m.0).collect::<Vec<_>>(), [at - 2, at + 1]);
    let d = loc.locate_tokenized_within(&p, &[], false, 0, 0);
    assert_eq!(d.marks().map(|m| m.0).collect::<Vec<_>>(), [at - 2, at + 1]);
    assert_eq!(marked(&joined, &d), [a, b]);
}

#[test]
fn in_order_window_and_marks_follow_the_query_order() {
    // "B A B", query A B in order: the window and the marks are the
    // ordered "A B", not the equally tight (and earlier) "B A".
    let (a, b) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}");
    let text = format!("{b} {a} {b}");
    let p = PreparedQueryGroups::from_groups(&[vec![a], vec![b]]);
    let terms: Vec<String> = vec![a.into(), b.into()];
    let map: Vec<u32> = terms.iter().map(|t| p.get(t).map_or(u32::MAX, |x| x.ordinal as u32)).collect();
    let occ = postings_of(&text, &terms);
    for ctx in [0, 8] {
        for positioned in [false, true] {
            let mut loc = SnippetWindowLocator::new(ctx);
            if positioned {
                assert!(loc.tokenize_positioned(&text, &[0], &[&occ], &terms));
            } else {
                loc.tokenize(&text);
            }
            let m: &[u32] = if positioned { &map } else { &[] };
            for dist in [usize::MAX, 0, 5] {
                let d = loc.locate_tokenized_within(&p, m, true, 0, dist);
                assert!(d.is_match);
                assert_eq!(d.word_distance, 0);
                assert_eq!(marked(&text, &d), [a, b], "ctx {ctx} positioned {positioned} dist {dist}");
                assert_eq!(d.marks().next().unwrap().0, 3, "the window starts at the ordered a");
            }
            // order off: unchanged (the earlier "B A" window)
            let d = loc.locate_tokenized_within(&p, m, false, 0, usize::MAX);
            assert_eq!(d.marks().next().unwrap().0, 0);
            assert_eq!(d.marks().count(), if ctx == 0 { 2 } else { 3 });
        }
    }
    // reversed only: no ordered match
    let text = format!("{b} {a}");
    let mut loc = SnippetWindowLocator::new(8);
    assert!(!loc.locate(&text, &p, true, 0).is_match);
    assert!(loc.locate(&text, &p, false, 0).is_match);
}

#[test]
fn in_order_equals_brute_force() {
    let words = ["\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}", "\u{05D6}\u{05D7}"];
    let groups: Vec<Vec<&str>> = vec![vec![words[0]], vec![words[1], words[2]], vec![words[2]]];
    let k = groups.len();
    let p = PreparedQueryGroups::from_groups(&groups);
    let mut seed = 11u64;
    let mut loc = SnippetWindowLocator::new(2);
    let mut checked = 0;
    fn rec(g: usize, k: usize, from: usize, n: usize, a: &mut Vec<usize>, gs: &dyn Fn(usize) -> Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if g == k {
            out.push(a.clone());
            return;
        }
        for t in from..n {
            if gs(t).contains(&g) {
                a.push(t);
                rec(g + 1, k, t + 1, n, a, gs, out);
                a.pop();
            }
        }
    }
    for case in 0..4000usize {
        let n = 3 + (case % 10);
        let picks: Vec<usize> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((seed >> 33) % 4) as usize
            })
            .collect();
        let text = picks.iter().map(|&i| words[i]).collect::<Vec<_>>().join(" ");
        let starts: Vec<usize> = (0..n).map(|t| t * 3).collect();
        let gs = |t: usize| -> Vec<usize> { (0..k).filter(|&g| groups[g].contains(&words[picks[t]])).collect() };
        // every ordered chain (strictly increasing tokens)
        let mut chains: Vec<Vec<usize>> = Vec::new();
        rec(0, k, 0, n, &mut Vec::new(), &gs, &mut chains);
        let dist = [usize::MAX, 0, 1, 3][case % 4];
        loc.tokenize(&text);
        let ords: Vec<u32> = (0..n).map(|t| p.get(words[picks[t]]).map_or(NO_TERM, |x| x.ordinal as u32)).collect();
        assert_eq!(has_ordered_match(&ords, &p), !chains.is_empty());
        let d = loc.locate_tokenized_within(&p, &[], true, 0, dist);
        assert_eq!(d.is_match, !chains.is_empty(), "case {case}");
        if chains.is_empty() {
            continue;
        }
        checked += 1;
        // tightest chain (equal-width words: tokens), earliest end on a tie
        let best = chains.iter().map(|c| (c[k - 1] - c[0], c[k - 1], c[0])).min().unwrap();
        assert_eq!(d.word_distance, best.0 - (k - 1), "case {case} picks {picks:?}");
        let s_idx = starts.iter().rposition(|&x| x <= d.snap_start).unwrap();
        let e_idx = starts.iter().rposition(|&x| x < d.snap_end).unwrap();
        assert_eq!((s_idx, e_idx), (best.2.saturating_sub(2), (best.1 + 2).min(n - 1)), "case {case} picks {picks:?}");
        if d.word_distance > dist {
            continue; // the caller drops the hit
        }
        let mut want = vec![false; n];
        for c in &chains {
            if c[0] >= s_idx && c[k - 1] <= e_idx && c[k - 1] - c[0] <= dist.saturating_add(k - 1) {
                for &t in c {
                    want[t] = true;
                }
            }
        }
        let got: Vec<usize> = d.marks().map(|(s, _, _)| starts.iter().position(|&x| x == s).unwrap()).collect();
        let want: Vec<usize> = (0..n).filter(|&t| want[t]).collect();
        assert_eq!(got, want, "case {case} dist {dist} picks {picks:?}");
    }
    assert!(checked > 1000);
}

/// Brute force: a token is marked iff some assignment of the groups to
/// distinct window tokens holding it satisfies the rule.
#[test]
fn issue4_marks_equal_brute_force() {
    let words = ["\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}", "\u{05D6}\u{05D7}"];
    let groups: Vec<Vec<&str>> = vec![vec![words[0]], vec![words[1], words[2]], vec![words[2]]];
    let k = groups.len();
    let p = PreparedQueryGroups::from_groups(&groups);
    let mut seed = 7u64;
    let mut loc = SnippetWindowLocator::new(3);
    let mut checked = 0;
    for case in 0..3000usize {
        let n = 4 + (case % 9);
        let picks: Vec<usize> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((seed >> 33) % 4) as usize
            })
            .collect();
        let text = picks.iter().map(|&i| words[i]).collect::<Vec<_>>().join(" ");
        let starts: Vec<usize> = (0..n).map(|t| t * 3).collect(); // two letters + a space
        let gs = |t: usize| -> Vec<usize> { (0..k).filter(|&g| groups[g].contains(&words[picks[t]])).collect() };
        let rules = [
            Proximity::Ordered { gaps: vec![(case % 3) as u32, 1] },
            Proximity::AnyOrder { max_span: 2 + (case % 4) as u32 },
        ];
        loc.tokenize(&text);
        for prox in &rules {
            let d = loc.locate_proximity_tokenized(&p, prox);
            if !d.is_match {
                continue;
            }
            checked += 1;
            let s_idx = starts.iter().rposition(|&x| x <= d.snap_start).unwrap();
            let e_idx = starts.iter().rposition(|&x| x < d.snap_end).unwrap();
            let mut want = vec![false; n];
            let mut assign = vec![0usize; k];
            #[allow(clippy::type_complexity)]
            fn rec(
                g: usize,
                k: usize,
                a: &mut Vec<usize>,
                cand: &dyn Fn(usize) -> Vec<usize>,
                ok: &dyn Fn(&[usize]) -> bool,
                want: &mut Vec<bool>,
            ) {
                if g == k {
                    if ok(a) {
                        for &t in a.iter() {
                            want[t] = true;
                        }
                    }
                    return;
                }
                for t in cand(g) {
                    if a[..g].contains(&t) {
                        continue;
                    }
                    a[g] = t;
                    rec(g + 1, k, a, cand, ok, want);
                }
            }
            let cand = |g: usize| (s_idx..=e_idx).filter(|&t| gs(t).contains(&g)).collect::<Vec<_>>();
            let ok = |a: &[usize]| match prox {
                Proximity::Ordered { gaps } => {
                    (1..k).all(|g| a[g] > a[g - 1] && a[g] - a[g - 1] - 1 <= gaps[g - 1] as usize)
                }
                Proximity::AnyOrder { max_span } => {
                    a.iter().max().unwrap() - a.iter().min().unwrap() <= *max_span as usize
                }
            };
            rec(0, k, &mut assign, &cand, &ok, &mut want);
            let got: Vec<usize> = d.marks().map(|(s, _, _)| starts.iter().position(|&x| x == s).unwrap()).collect();
            let want: Vec<usize> = (0..n).filter(|&t| want[t]).collect();
            assert_eq!(got, want, "case {case} {prox:?} picks {picks:?}");
        }
    }
    assert!(checked > 1000);
}

/// No query term at this token (the locator's own marker value).
const NO_TERM: u32 = u32::MAX;

/// True when there exists a position where each query group is satisfied by
/// a token appearing strictly after the token satisfying the previous group.
/// Greedy forward scan.
fn has_ordered_match(ordinals: &[u32], prepared: &PreparedQueryGroups) -> bool {
    let num_groups = prepared.group_count();
    if num_groups <= 1 {
        return true;
    }
    let in_group = |ord: &u32, g: usize| *ord != NO_TERM && prepared.groups_at(*ord as usize).contains(&g);
    let tokens = ordinals;

    // Try every starting token that belongs to group 0.
    for start in 0..tokens.len() {
        if !in_group(&tokens[start], 0) {
            continue;
        }
        // Greedily advance through groups 1..num_groups.
        let mut pos = start + 1;
        let mut next_group = 1;
        while next_group < num_groups && pos < tokens.len() {
            if in_group(&tokens[pos], next_group) {
                next_group += 1;
            }
            pos += 1;
        }
        if next_group == num_groups {
            return true;
        }
    }
    false
}

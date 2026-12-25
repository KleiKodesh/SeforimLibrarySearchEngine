//! The tests of `seforim_engine::search::_saved_matcher`, over the public API.

use std::collections::HashMap;

use seforim_engine::index::schema::{sample_line_spec, Role};
use seforim_engine::{
    join_parts, Error, ErrorKind, Highlighter, HitLines, LineDoc, LineIndex, MatchMode,
    SearchOptions, SearchRequest, SearchResult, Snippet, HEBREW_PARTS_TOKENIZER_NAME,
};

const W: [&str; 5] = [
    "\u{05E9}\u{05DC}\u{05D5}\u{05DD}",
    "\u{05D1}\u{05D9}\u{05EA}",
    "\u{05DE}\u{05E9}\u{05D4}",
    "\u{05EA}\u{05D5}\u{05E8}\u{05D4}",
    "\u{05D9}\u{05E6}\u{05D7}\u{05E7}",
];

/// `n` lines of random words (plain, with a prefix, marked, tagged, paired
/// readings); with `parts`, half of them with a note as Otzaria lays it out.
fn corpus(n: usize, parts: bool) -> Vec<LineDoc> {
    let mut seed = 17u64;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) % n as u64) as usize
    };
    let mut words = |max: usize| -> String {
        let count = 1 + next(max);
        let list: Vec<String> = (0..count)
            .map(|_| {
                let w = W[next(W.len())];
                match next(12) {
                    0 => format!("\u{05D5}{w}"),
                    1 => format!("<b>{w}</b>"),
                    2 => format!("({w}) [{}]", W[next(W.len())]),
                    3 => format!("{}\u{05B8}{}", &w[..2], &w[2..]),
                    4 => format!("{w},"),
                    _ => w.to_string(),
                }
            })
            .collect();
        list.join(" ")
    };
    (0..n)
        .map(|i| {
            let line = words(14);
            let note = words(6);
            LineDoc {
                line_id: 1000 + i as u64,
                position: i as u64,
                book_id: 1 + (i / 50) as u64,
                text: if parts && i % 2 == 0 {
                    join_parts(&line, &[note])
                } else {
                    line
                },
                scope_key: None,
                no_cross: false,
                extra: Vec::new(),
            }
        })
        .collect()
}

fn build(
    dir: &std::path::Path,
    positions: bool,
    keep_marks: bool,
    parts: bool,
    lines: &[LineDoc],
) -> LineIndex {
    let mut spec = sample_line_spec(positions, keep_marks);
    if parts {
        let text = spec.roles[&Role::Text].clone();
        spec.fields
            .iter_mut()
            .find(|f| f.name == text)
            .unwrap()
            .tokenizer = Some(HEBREW_PARTS_TOKENIZER_NAME.into());
    }
    let index = LineIndex::create(dir, &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    index
}

/// Every kind of matcher a search leaves for the text: its name, the request
/// and whether it is the simple form (`SearchOptions`).
fn kinds() -> Vec<(&'static str, String, bool)> {
    let w = |i: usize| format!("{{\"kind\":\"word\",\"word\":\"{}\"}}", W[i]);
    let prefixed = format!(
        "{{\"kind\":\"word\",\"word\":\"{}\",\"options\":{{\"grammar_prefixes\":true}}}}",
        W[0]
    );
    vec![
        ("one word", format!("{{\"groups\":[{prefixed}]"), false),
        (
            "words anywhere",
            format!("{{\"groups\":[{prefixed},{}]", w(1)),
            false,
        ),
        (
            "distance",
            format!("{{\"groups\":[{},{}],\"max_word_distance\":1", w(0), w(1)),
            false,
        ),
        (
            "in order",
            format!("{{\"groups\":[{},{}],\"require_ordered\":true", w(2), w(3)),
            false,
        ),
        (
            "ordered proximity",
            format!(
                "{{\"groups\":[{},{}],\"proximity\":{{\"mode\":\"ordered\",\"gaps\":[1]}}",
                w(0),
                w(1)
            ),
            false,
        ),
        (
            "any-order proximity",
            format!(
                "{{\"groups\":[{},{}],\"proximity\":{{\"mode\":\"any_order\",\"distance\":2}}",
                w(1),
                w(3)
            ),
            false,
        ),
        (
            "minimum words",
            format!("{{\"groups\":[{},{},{}],\"min_groups\":2", w(0), w(1), w(4)),
            false,
        ),
        (
            "excluded words",
            format!(
                "{{\"groups\":[{}],\"exclude\":{{\"groups\":[{},{}],\"max_word_distance\":1}}",
                w(0),
                w(2),
                w(3)
            ),
            false,
        ),
        (
            "a repeated word",
            format!(
                "{{\"groups\":[{},{},{}],\"max_word_distance\":2",
                w(0),
                w(0),
                w(1)
            ),
            false,
        ),
        (
            "a phrase instead",
            format!(
                "{{\"groups\":[{}],\"phrase_alternatives\":[[{},{}]]",
                w(4),
                w(2),
                w(3)
            ),
            false,
        ),
        (
            "wildcard",
            "{\"groups\":[{\"kind\":\"wildcard\",\"pattern\":\"*\u{05D5}\u{05DD}\"}]".to_string(),
            false,
        ),
        (
            "across lines",
            format!(
                "{{\"groups\":[{},{}],\"max_word_distance\":1,\"cross_line\":true",
                w(0),
                w(1)
            ),
            false,
        ),
        (
            "Otzaria's literal phrase",
            format!(
                "{{\"terms\":[{{\"text\":\"{}\",\"phrase\":1}},{{\"text\":\"{}\",\"phrase\":1}}]",
                W[0], W[1]
            ),
            true,
        ),
        (
            "line regex",
            format!("{{\"line_regex\":\"/{}[ ,]+{}/\"", W[0], W[1]),
            true,
        ),
    ]
}

fn search(
    index: &LineIndex,
    json: &str,
    simple: bool,
    context: usize,
) -> seforim_engine::Result<SearchResult> {
    let json = format!("{json},\"context_words\":{context}}}");
    if simple {
        index.search_options(&serde_json::from_str::<SearchOptions>(&json).unwrap())
    } else {
        index.search(&serde_json::from_str::<SearchRequest>(&json).unwrap())
    }
}

/// Snippets with their term ids spelled out (ids are each table's own).
type Named = Vec<Option<(Snippet, Vec<String>, Vec<String>)>>;

fn named(snippets: Vec<Option<Snippet>>, terms: &[seforim_engine::MatchedTerm]) -> Named {
    snippets
        .into_iter()
        .map(|s| {
            let mut s = s?;
            let marks = s
                .marks
                .chunks_exact_mut(3)
                .map(|m| terms[std::mem::take(&mut m[2]) as usize].to_string())
                .collect();
            let window = std::mem::take(&mut s.window_terms)
                .into_iter()
                .map(|t| terms[t as usize].to_string())
                .collect();
            Some((s, marks, window))
        })
        .collect()
}

/// One search as its host keeps it: the bytes, the rows' texts, and what the
/// session itself answered (best window, every match).
struct Kept {
    name: String,
    context: usize,
    bytes: Vec<u8>,
    rows: Vec<(String, Option<String>)>,
    best: Named,
    all: Named,
}

fn refs(rows: &[(String, Option<String>)]) -> Vec<(&str, Option<&str>)> {
    rows.iter()
        .map(|(t, n)| (t.as_str(), n.as_deref()))
        .collect()
}

/// The session's text path, its positions path (where the index has them) and
/// a highlighter opened from bytes saved before the index changed, opened
/// after it was closed and deleted, agree on every row: marks, window, terms,
/// distances and the window's own words. Catches a part of the matcher left out
/// of the bytes (a rule, a negative, the parts of a line, the span in words, the
/// typed words) and a highlighter that reads anything else.
#[test]
fn a_highlighter_gives_what_the_session_gave() {
    for (positions, keep_marks, parts) in [
        (true, false, false),
        (true, true, false),
        (true, false, true),
        (false, false, false),
        (false, false, true),
    ] {
        let lines = corpus(300, parts);
        let texts: HashMap<u64, &str> =
            lines.iter().map(|l| (l.line_id, l.text.as_str())).collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), positions, keep_marks, parts, &lines);
        let mut kept = Vec::new();
        let mut pairs = 0;
        for (name, json, simple) in kinds() {
            for context in [0, 8, 30] {
                let label = format!("{name}, positions {positions}, marks kept {keep_marks}, parts {parts}, context {context}");
                let Ok(mut r) = search(&index, &json, simple, context) else {
                    assert!(!positions, "{label}: refused");
                    continue;
                };
                let bytes = r.session.save_matcher().unwrap();
                let rows: Vec<(String, Option<String>)> = r
                    .hits
                    .iter()
                    .map(|h| {
                        (
                            texts[&h.line_id].to_string(),
                            h.next_line_id.map(|n| texts[&n].to_string()),
                        )
                    })
                    .collect();
                let best = r.session.try_locate_pairs(&refs(&rows)).unwrap();
                let best = named(best, r.session.all_terms());
                assert!(
                    best.iter().flatten().count() > 0,
                    "{label}: nothing located"
                );
                pairs += best
                    .iter()
                    .flatten()
                    .filter(|s| s.0.break_at.is_some())
                    .count();
                if positions && !name.starts_with("line regex") {
                    let mut p = search(&index, &json, simple, context).unwrap();
                    p.session.force_positions(true);
                    let own: Vec<usize> =
                        (0..rows.len()).filter(|&i| rows[i].1.is_none()).collect();
                    let one: Vec<[(u64, &str); 1]> = own
                        .iter()
                        .map(|&i| [(p.hits[i].line_id, rows[i].0.as_str())])
                        .collect();
                    let items: Vec<HitLines<'_>> = own
                        .iter()
                        .zip(&one)
                        .map(|(&i, l)| HitLines {
                            hit: Some(i),
                            lines: &l[..],
                        })
                        .collect();
                    let got = p.session.locate_lines(&items);
                    assert_eq!(p.session.positioned_fallbacks(), 0, "{label}");
                    let want: Named = own.iter().map(|&i| best[i].clone()).collect();
                    assert_eq!(
                        named(got, p.session.all_terms()),
                        want,
                        "{label}: from the positions"
                    );
                }
                r.session.set_match_mode(MatchMode::AllMatches);
                let all = r.session.try_locate_pairs(&refs(&rows)).unwrap();
                let all = named(all, r.session.all_terms());
                kept.push(Kept {
                    name: label,
                    context,
                    bytes,
                    rows,
                    best,
                    all,
                });
            }
        }
        assert!(pairs > 0, "no pair of lines located");
        // the index changes, closes and goes away
        let mut w = index.writer(50_000_000, 1).unwrap();
        for book in 1..=6 {
            w.delete_book(book).unwrap();
        }
        w.add(&LineDoc {
            line_id: 1,
            position: 1,
            book_id: 1,
            ..lines[0].clone()
        })
        .unwrap();
        w.commit(None).unwrap();
        drop(w);
        drop(index);
        drop(dir);
        for k in &kept {
            for (mode, want) in [
                (MatchMode::BestWindow, &k.best),
                (MatchMode::AllMatches, &k.all),
            ] {
                let mut h = Highlighter::open(&k.bytes, k.context, mode).unwrap();
                // many rows in one call, then the same rows one by one
                let got = h.highlight(&refs(&k.rows)).unwrap();
                let mut terms = h.take_new_terms();
                assert_eq!(&named(got, &terms), want, "{}, {mode:?}", k.name);
                let single: Vec<Option<Snippet>> = refs(&k.rows)
                    .iter()
                    .flat_map(|row| h.highlight(std::slice::from_ref(row)).unwrap())
                    .collect();
                terms.extend(h.take_new_terms());
                assert_eq!(
                    &named(single, &terms),
                    want,
                    "{}, {mode:?}, row by row",
                    k.name
                );
            }
        }
    }
}

/// Bytes cut short, with any one byte changed, of another version or not a
/// matcher at all open as `ErrorKind::SavedMatcher`, never a panic; so do bytes
/// whose checksum fits but whose lengths lie (a huge array is not allocated).
#[test]
fn damaged_bytes_are_refused() {
    let lines = corpus(60, false);
    let dir = tempfile::tempdir().unwrap();
    let index = build(dir.path(), true, false, false, &lines);
    let refused =
        |bytes: &[u8], what: &str| match Highlighter::open(bytes, 8, MatchMode::BestWindow) {
            Err(e @ Error::SavedMatcher(_)) => {
                assert_eq!(e.kind(), ErrorKind::SavedMatcher);
                e.to_string()
            }
            Err(e) => panic!("{what}: another error: {e}"),
            Ok(_) => panic!("{what}: opened"),
        };
    for (name, json, simple) in kinds() {
        let good = search(&index, &json, simple, 8)
            .unwrap()
            .session
            .save_matcher()
            .unwrap();
        assert!(
            Highlighter::open(&good, 8, MatchMode::BestWindow).is_ok(),
            "{name}"
        );
        for n in 0..good.len() {
            refused(&good[..n], name);
            let mut bad = good.clone();
            bad[n] ^= 0x41;
            refused(&bad, name);
        }
        let mut other = good.clone();
        other[4] += 1;
        assert!(
            refused(&other, name).contains("format"),
            "{name}: names the version"
        );
        // a payload that lies, its checksum made to fit
        let forge = |payload: &[u8]| {
            let sum = payload.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            let mut bytes = good[..8].to_vec();
            bytes.extend_from_slice(&sum.to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes
        };
        assert_eq!(
            forge(&good[16..]),
            good,
            "{name}: the header is as this test writes it"
        );
        // msgpack: an array of eight parts whose first says 4,294,967,295 matchers
        refused(&forge(&[0x98, 0xdd, 0xff, 0xff, 0xff, 0xff]), name);
        refused(&forge(&[]), name);
        for n in 16..good.len() {
            let mut payload = good[16..].to_vec();
            payload[n - 16] ^= 0x41;
            // a changed letter still opens; what matters: no panic
            let _ = Highlighter::open(&forge(&payload), 8, MatchMode::BestWindow);
        }
    }
    refused(b"", "nothing");
    refused(b"{\"matchers\":[]}, not a saved matcher", "another file");
}

//! The tests of `seforim_engine::search::snippets::from_positions`, over the public API.

use seforim_engine::{Highlighter, HitLines, IndexOptions, LineDoc, LineIndex, MatchMode, SearchPaths, SearchRequest, WordWindow};

const W: [&str; 6] = [
    "\u{05E9}\u{05DC}\u{05D5}\u{05DD}",
    "\u{05D1}\u{05D9}\u{05EA}",
    "\u{05DE}\u{05E9}\u{05D4}",
    "\u{05EA}\u{05D5}\u{05E8}\u{05D4}",
    "\u{05D9}\u{05E6}\u{05D7}\u{05E7}",
    "\u{05D0}\u{05D1}",
];

/// A deterministic generator (no external crate).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

/// One word in one of the shapes the scanner treats specially.
fn token(r: &mut Lcg) -> String {
    let w = W[r.next(W.len())];
    let first: String = w.chars().take(1).collect();
    let rest: String = w.chars().skip(1).collect();
    match r.next(16) {
        0 => format!("\u{05D5}{w}"),
        1 => format!("\u{05D4}{w}"),
        2 => format!("{first}\u{05B8}{rest}"),
        3 => format!("{first}\"{rest}"),
        4 => format!("<b>{w}</b>"),
        5 => format!("{first}<i>{rest}</i>"),
        6 => format!("({w}) [{}]", W[r.next(W.len())]),
        7 => "&nbsp;".into(),
        8 => format!("{w},"),
        9 => "12".into(),
        10 => "\u{05D0}".repeat(70), // a word over 128 bytes: not indexed, keeps its position
        11 => format!("{w}\u{05BE}{}", W[r.next(W.len())]),
        12 => format!("{w}'"),
        13 => "<br>".into(),
        _ => w.into(),
    }
}

fn corpus(seed: u64, n: usize) -> Vec<LineDoc> {
    let mut r = Lcg(seed);
    (0..n)
        .map(|i| {
            let words = r.next(40);
            let text: Vec<String> = (0..words).map(|_| token(&mut r)).collect();
            LineDoc {
                line_id: 1000 + i as u64,
                position: i as u64,
                book_id: 1 + (i / 50) as u64,
                text: text.join(if r.next(5) == 0 { "  " } else { " " }),
                scope_key: None,
                no_cross: false,
                extra: Vec::new(),
            }
        })
        .collect()
}

fn requests() -> Vec<String> {
    let w = |i: usize| format!("{{\"kind\":\"word\",\"word\":\"{}\"}}", W[i]);
    let wp = |i: usize| format!("{{\"kind\":\"word\",\"word\":\"{}\",\"options\":{{\"grammar_prefixes\":true}}}}", W[i]);
    let mut out = vec![
        format!("{{\"groups\":[{}]}}", wp(0)),
        format!("{{\"groups\":[{},{}]}}", w(0), w(1)),
        format!("{{\"groups\":[{},{}],\"max_word_distance\":2}}", wp(0), w(1)),
        format!("{{\"groups\":[{},{}],\"require_ordered\":true}}", w(2), w(3)),
        "{\"groups\":[{\"kind\":\"wildcard\",\"pattern\":\"\u{05D9}\u{05E6}*\"}]}".to_string(),
        "{\"groups\":[{\"kind\":\"wildcard\",\"pattern\":\"*\u{05D5}\u{05DD}\"}]}".to_string(),
        format!("{{\"groups\":[{{\"kind\":\"fuzzy\",\"word\":\"{}\",\"distance\":1}}]}}", W[3]),
        format!("{{\"groups\":[{{\"kind\":\"any\",\"alternatives\":[{},{}]}},{}]}}", w(2), w(5), w(1)),
        format!("{{\"groups\":[{},{},{}],\"min_groups\":2}}", w(0), w(1), w(4)),
        format!("{{\"groups\":[{},{}],\"proximity\":{{\"mode\":\"ordered\",\"gaps\":[1]}}}}", w(0), w(1)),
        format!("{{\"groups\":[{},{}],\"proximity\":{{\"mode\":\"any_order\",\"distance\":2}}}}", w(1), w(3)),
        format!("{{\"groups\":[{}],\"exclude\":{{\"groups\":[{}]}}}}", w(0), w(2)),
        format!("{{\"groups\":[{}],\"exclude\":{{\"groups\":[{},{}],\"max_word_distance\":1}}}}", wp(1), w(2), w(3)),
        format!("{{\"groups\":[{}],\"phrase_alternatives\":[[{},{}]]}}", w(5), w(2), w(3)),
        format!("{{\"groups\":[{},{}],\"gaps\":[2],\"require_ordered\":true}}", w(0), w(4)),
        // in order with a paired reading's two readings (shape `(w) [w]`)
        format!("{{\"groups\":[{},{}],\"require_ordered\":true,\"max_word_distance\":0}}", w(1), w(3)),
        format!("{{\"groups\":[{},{},{}],\"require_ordered\":true}}", w(3), w(1), w(5)),
        format!("{{\"groups\":[{},{},{}],\"max_word_distance\":0}}", w(2), w(0), w(1)),
    ];
    // a short context (the scan stops sooner) and a long one
    let more: Vec<String> = out
        .iter()
        .flat_map(|r| {
            let body = &r[..r.len() - 1];
            [format!("{body},\"context_words\":1}}"), format!("{body},\"context_words\":25}}")]
        })
        .collect();
    out.extend(more);
    out
}

fn check(options: IndexOptions, seed: u64) {
    let dir = tempfile::tempdir().unwrap();
    let lines = corpus(seed, 400);
    let index = LineIndex::create_sample(dir.path(), options).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    let text_of = |id: u64| lines[(id - 1000) as usize].text.as_str();
    let mut used = 0;
    for json in requests() {
        let request: SearchRequest = serde_json::from_str(&json).unwrap();
        let mut a = index.search(&request).unwrap();
        let mut b = index.search(&request).unwrap();
        b.session.force_positions(true);
        assert!(b.session.locates_from_positions(), "{}", json.escape_unicode());
        let texts: Vec<&str> = a.hits.iter().map(|h| text_of(h.line_id)).collect();
        // the text path again, from the matcher's saved bytes (same calls, same term ids)
        let bytes = b.session.save_matcher().unwrap();
        let mut saved = Highlighter::open(&bytes, request.context_words, MatchMode::BestWindow).unwrap();
        let mut highlight = |texts: &[&str]| saved.highlight(&texts.iter().map(|&t| (t, None)).collect::<Vec<_>>()).unwrap();
        let old = a.session.locate_many(&texts);
        assert_eq!(old, highlight(&texts), "saved {}", json.escape_unicode());
        let one: Vec<[(u64, &str); 1]> = b.hits.iter().map(|h| [(h.line_id, text_of(h.line_id))]).collect();
        let items: Vec<HitLines<'_>> =
            one.iter().enumerate().map(|(i, l)| HitLines { hit: Some(i), lines: &l[..] }).collect();
        let new = b.session.locate_lines(&items);
        assert_eq!(old, new, "{}", json.escape_unicode());
        assert_eq!(a.session.all_terms(), b.session.all_terms());
        assert_eq!(b.session.positioned_fallbacks(), 0, "{}", json.escape_unicode());
        used += new.iter().flatten().count();

        // widening: the hit with up to two lines each side (non-hits looked up by id)
        let around: Vec<Vec<(u64, &str)>> = b
            .hits
            .iter()
            .map(|h| {
                let at = (h.line_id - 1000) as usize;
                (at.saturating_sub(2)..(at + 3).min(lines.len()))
                    .map(|k| (lines[k].line_id, lines[k].text.as_str()))
                    .collect()
            })
            .collect();
        let joined: Vec<String> = around
            .iter()
            .map(|l| l.iter().map(|x| x.1).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
            .collect();
        let refs: Vec<&str> = joined.iter().map(|s| s.as_str()).collect();
        let old = a.session.locate_many(&refs);
        assert_eq!(old, highlight(&refs), "saved, widened {}", json.escape_unicode());
        let items: Vec<HitLines<'_>> =
            around.iter().enumerate().map(|(i, l)| HitLines { hit: Some(i), lines: l }).collect();
        let new = b.session.locate_lines(&items);
        assert_eq!(old, new, "widened {}", json.escape_unicode());
        // hit indexes not given: every line looked up by id
        let items: Vec<HitLines<'_>> = around.iter().map(|l| HitLines { hit: None, lines: l }).collect();
        assert_eq!(old, b.session.locate_lines(&items), "by id {}", json.escape_unicode());
        assert_eq!(a.session.all_terms(), b.session.all_terms());
        assert_eq!(a.session.all_terms(), saved.take_new_terms());
    }
    assert!(used > 500, "too few snippets to compare: {used}");
}

#[test]
fn positioned_snippets_equal_text_snippets() {
    check(IndexOptions { positions: true, keep_marks: false }, 7);
    check(IndexOptions { positions: true, keep_marks: false }, 99);
}

#[test]
fn positioned_snippets_equal_text_snippets_keep_marks() {
    check(IndexOptions { positions: true, keep_marks: true }, 11);
}

/// Issue #21: on an index with positions every hit is decided from its
/// positions during the search. The hits are exactly the candidates
/// (the hits the text decided before, every text-level check still
/// open) whose text the session's locator passes, for every request
/// shape; and the streamed search gives the blocking one's hits.
#[test]
fn hits_decided_from_positions_equal_the_text_decision() {
    for (seed, keep_marks) in [(5u64, false), (13, true)] {
        let lines = corpus(seed, 400);
        let text_of = |id: u64| lines[(id - 1000) as usize].text.as_str();
        let build = |positions: bool| {
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks }).unwrap();
            let mut w = index.writer(50_000_000, 1).unwrap();
            for l in &lines {
                w.add(l).unwrap();
            }
            w.commit(None).unwrap();
            (dir, index)
        };
        let (_d1, index) = build(true);
        // The text reference's words come from searches of their own, over the
        // lines and one more holding every word: each slot is walked there,
        // whatever the search under test skipped.
        let (_d2, reference) = {
            let dir = tempfile::tempdir().unwrap();
            let reference = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks }).unwrap();
            let mut w = reference.writer(50_000_000, 1).unwrap();
            for l in &lines {
                w.add(l).unwrap();
            }
            let every: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
            w.add(&LineDoc { line_id: 9000, position: 9000, book_id: 9000, text: every.join(" "), ..lines[0].clone() }).unwrap();
            w.commit(None).unwrap();
            (dir, reference)
        };
        let mut decided = 0;
        let mut crossed = 0;
        // every request, and each also matching across lines
        let crossing: Vec<String> =
            requests().iter().map(|r| format!("{},\"cross_line\":true}}", &r[..r.len() - 1])).collect();
        for json in requests().into_iter().chain(crossing) {
            let request: SearchRequest = serde_json::from_str(&json).unwrap();
            let mut r = match index.search(&request) {
                Ok(r) => r,
                // a shape cross-line refuses (gaps without order)
                Err(_) if request.cross_line => continue,
                Err(e) => panic!("{e}"),
            };
            assert!(r.is_complete() && !r.count_needs_text(), "{}", json.escape_unicode());
            // (`gaps` are decided in the query only: the text locator does not
            // apply them, so it is no reference for them)
            if request.cross_line && request.gaps.is_none() {
                // the pairs a brute-force text reference finds (every line
                // located alone, else joined with the next one)
                let live: Vec<&LineDoc> = lines.iter().collect();
                let mut by_text = reference.search(&request).unwrap().session;
                // the negative query, located on the line's text by a search of its own
                let mut negative = request.exclude.as_ref().map(|x| {
                    let neg = SearchRequest {
                        groups: x.groups.clone(),
                        max_word_distance: x.max_word_distance,
                        require_ordered: x.require_ordered,
                        gaps: x.gaps.clone(),
                        proximity: x.proximity.clone(),
                        ..Default::default()
                    };
                    reference.search(&neg).unwrap().session
                });
                let want = crate::search::_cross_line::oracle::text_hits(&mut by_text, &live, |l| {
                    negative.as_mut().is_none_or(|s| s.locate(&l.text).is_none())
                });
                let hits = r.hits.clone();
                let got: Vec<(u64, bool)> = hits
                    .iter()
                    .filter_map(|h| r.session.locate_pair(text_of(h.line_id), h.next_line_id.map(text_of)).map(|s| (h.line_id, s.break_at.is_some())))
                    .collect();
                assert_eq!(got, want, "{}", json.escape_unicode());
                assert_eq!(got.len(), hits.len(), "{}", json.escape_unicode());
            }
            crossed += r.hits.iter().filter(|h| h.next_line_id.is_some()).count();
            // the candidates: the same index, the text deciding
            index.set_search_paths(SearchPaths { decide_by_positions: false, ..Default::default() });
            let candidates = index.search(&request).unwrap();
            index.set_search_paths(SearchPaths::default());
            let want: Vec<u64> = candidates
                .hits
                .iter()
                .filter(|h| r.session.locate_pair(text_of(h.line_id), h.next_line_id.map(text_of)).is_some())
                .map(|h| h.line_id)
                .collect();
            let got: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            if got != want {
                let extra: Vec<String> = got.iter().filter(|i| !want.contains(i)).map(|&i| format!("{i}:{}", text_of(i).escape_unicode())).collect();
                let missing: Vec<String> = want.iter().filter(|i| !got.contains(i)).map(|&i| format!("{i}:{}", text_of(i).escape_unicode())).collect();
                panic!("{} extra {extra:?} missing {missing:?}", json.escape_unicode());
            }
            let c = r.counts();
            assert!(c.exact);
            assert_eq!(c.total, want.len() as u64);
            decided += candidates.hits.len() - want.len();
            // streamed: the same hits, batch by batch
            let mut s = index.search_streaming(&request, None).unwrap();
            while !s.pull(s.hits.len() + 1, Some(std::time::Duration::from_secs(10))).unwrap() {}
            assert_eq!(s.hits, r.hits);
        }
        assert!(decided > 20, "too few hits dropped by their positions: {decided}");
        assert!(crossed > 20, "too few cross-line hits: {crossed}");
    }
}

/// A word distance (with or without order) passes a line when ANY
/// occurrence set is within it, in both flavours: the hits decided from
/// the positions equal the no-positions (FtsLib) text decision.
#[test]
fn distance_hits_equal_in_both_flavours() {
    let lines = corpus(7, 400);
    let text_of = |id: u64| lines[(id - 1000) as usize].text.as_str();
    let build = |positions: bool| {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for l in &lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        (dir, index)
    };
    let ((_d1, pos), (_d2, flat)) = (build(true), build(false));
    let mut checked = 0;
    // distance, in order and gaps requests; a paired reading's two
    // readings share one word slot and chain in order in neither flavour
    let distance: Vec<String> = requests()
        .into_iter()
        .filter(|r| r.contains("max_word_distance") || r.contains("require_ordered") || r.contains("\"gaps\""))
        .collect();
    for json in distance {
        let request: SearchRequest = serde_json::from_str(&json).unwrap();
        let got: Vec<u64> = pos.search(&request).unwrap().hits.iter().map(|h| h.line_id).collect();
        // per-pair spacing (`gaps`) needs positions: no flat flavour
        let Ok(mut c) = flat.search(&request) else {
            assert!(json.contains("\"gaps\":["), "{}", json.escape_unicode());
            continue;
        };
        let candidates: Vec<u64> = c.hits.iter().map(|h| h.line_id).collect();
        let want: Vec<u64> =
            candidates.into_iter().filter(|&id| c.session.locate_pair(text_of(id), None).is_some()).collect();
        if got != want {
            let diff = |a: &[u64], b: &[u64]| -> Vec<String> {
                a.iter().filter(|i| !b.contains(i)).map(|&i| format!("{i}:{}", text_of(i).escape_unicode())).collect()
            };
            panic!("{} extra {:?} missing {:?}", json.escape_unicode(), diff(&got, &want), diff(&want, &got));
        }
        checked += want.len();
    }
    assert!(checked > 20, "too few distance hits: {checked}");
}

/// Word-level descriptors (`word_windows`): the window decided from
/// the positions during the search, turned into a snippet with the line
/// text by `finish_windows` (no window search), equals the snippet the
/// session locates on the same text, for every request shape, with and
/// without matching across lines (a cross-line pair has no word-level
/// descriptor and is located from its two lines). Not asked: none kept.
#[test]
fn word_windows_finished_equal_located_snippets() {
    for (seed, keep_marks) in [(5u64, false), (13, true)] {
        let lines = corpus(seed, 400);
        let text_of = |id: u64| lines[(id - 1000) as usize].text.as_str();
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for l in &lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        let (mut finished, mut with_window) = (0, 0);
        let crossing: Vec<String> =
            requests().iter().map(|r| format!("{},\"cross_line\":true}}", &r[..r.len() - 1])).collect();
        for json in requests().into_iter().chain(crossing) {
            let plain: SearchRequest = serde_json::from_str(&json).unwrap();
            let Ok(mut r0) = index.search(&plain) else { continue };
            assert!(r0.word_windows(0, usize::MAX).unwrap().is_empty(), "kept without being asked");
            let asked = format!("{},\"word_windows\":true}}", &json[..json.len() - 1]);
            let request: SearchRequest = serde_json::from_str(&asked).unwrap();
            let mut r = index.search(&request).unwrap();
            assert_eq!(r.hits, r0.hits, "{}", json.escape_unicode());
            let windows = r.word_windows(0, r.hits.len()).unwrap();
            assert_eq!(windows.len(), r.hits.len());
            let hits = r.hits.clone();
            let items: Vec<(WordWindow, &str, Option<&str>)> =
                hits.iter().zip(&windows).map(|(h, &w)| (w, text_of(h.line_id), h.next_line_id.map(text_of))).collect();
            let got = r.finish_windows(&items).unwrap();
            for ((h, w), g) in hits.iter().zip(&windows).zip(got) {
                let want = r.session.locate_pair(text_of(h.line_id), h.next_line_id.map(text_of));
                assert!(want.is_some());
                assert_eq!(g, want, "{} line {} window {w:?}", json.escape_unicode(), h.line_id);
                with_window += w.is_some() as usize;
                finished += 1;
            }
        }
        assert!(with_window > 200, "too few word-level descriptors: {with_window} of {finished}");
    }
}

/// `try_hit_positions`: per asked line, the matched token positions of
/// its best window, read from the positions with no text: they span
/// exactly the word-level descriptor the search decided, for every
/// request shape; an adjacent ordered pair gives its two positions.
#[test]
fn hit_positions_span_the_word_window() {
    let lines = corpus(7, 400);
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    let extra = format!("{} {} {} {} {}", W[0], W[1], W[2], W[1], W[2]);
    w.add(&LineDoc { line_id: 9000, position: 9000, book_id: 99, text: extra, scope_key: None, no_cross: false, extra: Vec::new() })
        .unwrap();
    w.commit(None).unwrap();
    let mut checked = 0;
    for json in requests() {
        let asked = format!("{},\"word_windows\":true}}", &json[..json.len() - 1]);
        let request: SearchRequest = serde_json::from_str(&asked).unwrap();
        let Ok(mut r) = index.search(&request) else { continue };
        let windows = r.word_windows(0, r.hits.len()).unwrap();
        let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        let got = r.session.try_hit_positions(&ids).unwrap();
        for ((id, w), p) in ids.iter().zip(&windows).zip(got) {
            if !w.is_some() {
                continue;
            }
            let p = p.unwrap_or_else(|| panic!("{} line {id}: none", json.escape_unicode()));
            assert_eq!((p[0], *p.last().unwrap()), (w.left, w.right), "{} line {id}", json.escape_unicode());
            assert!(p.windows(2).all(|x| x[0] < x[1]));
            checked += 1;
        }
    }
    assert!(checked > 200, "too few hits checked: {checked}");
    // an adjacent ordered pair: the first occurrence's two words only
    let pair = format!(
        "{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"require_ordered\":true,\"max_word_distance\":0}}",
        W[1], W[2]
    );
    let mut r = index.search(&serde_json::from_str::<SearchRequest>(&pair).unwrap()).unwrap();
    assert_eq!(r.session.try_hit_positions(&[9000, 123_456_789]).unwrap(), vec![Some(vec![1, 2]), None]);
}

/// The planner: a search no rule of which needs the positions to decide
/// its hits (plain words anywhere in the line, one word, alternatives,
/// partial matching, a span query's own check, a query-level negative)
/// streams its hits as the doc-only postings yield them, and word windows
/// read the positions of the asked hits only; a distance, order or
/// text-level negative decides every candidate from its positions during
/// the search. Either way the hits, their order, the counts and the windows
/// equal the path that decides every hit's window during the search
/// (`SearchPaths::windows_on_demand` off), in catalog and relevance order,
/// with and without matching across lines; and a doc-only plan's hits and
/// counts equal the index without positions.
#[test]
fn positions_read_only_where_a_rule_or_the_host_needs_them() {
    let lines = corpus(11, 400);
    let build = |positions: bool| {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for l in &lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        (dir, index)
    };
    let ((_d1, pos), (_d2, flat)) = (build(true), build(false));
    let with = |json: &str, extra: &str| format!("{},{extra}}}", &json[..json.len() - 1]);
    let mut shapes: Vec<String> = Vec::new();
    for r in requests() {
        shapes.push(with(&r, "\"cross_line\":true"));
        shapes.push(with(&r, "\"order\":\"relevance\""));
        shapes.push(r);
    }
    let (mut doc_only, mut decided, mut asked) = (0, 0, 0);
    for json in shapes {
        let request: SearchRequest = serde_json::from_str(&with(&json, "\"word_windows\":true")).unwrap();
        pos.set_search_paths(SearchPaths { windows_on_demand: false, ..Default::default() });
        let Ok(mut eager) = pos.search(&request) else { continue };
        pos.set_search_paths(SearchPaths::default());
        let mut lazy = pos.search(&request).unwrap();
        assert_eq!(lazy.hits, eager.hits, "{}", json.escape_unicode());
        assert_eq!(lazy.scores(), eager.scores(), "{}", json.escape_unicode());
        assert_eq!(lazy.counts(), eager.counts(), "{}", json.escape_unicode());
        let n = lazy.hits.len();
        // what the search itself read: none, unless a rule needs the positions
        // (a distance or order the query leaves to them, a bounded negative,
        // the pairs across a line break)
        let main_rule = request.groups.len() > 1
            && request.min_groups.is_none()
            && request.proximity.is_none()
            && (request.max_word_distance.is_some() || (request.require_ordered && request.gaps.is_none()));
        let negative_rule = request.exclude.as_ref().is_some_and(|e| {
            e.groups.len() > 1 && e.gaps.is_none() && e.proximity.is_none() && (e.max_word_distance.is_some() || e.require_ordered)
        });
        let read = lazy.session.positions_read();
        if request.cross_line {
            // (decided pairs read their positions in the cross-line pass)
        } else if main_rule || negative_rule {
            assert_eq!(read, eager.session.positions_read(), "{}", json.escape_unicode());
            assert!(read > 0, "{}", json.escape_unicode());
            decided += 1;
        } else {
            assert_eq!(read, 0, "a doc-only plan read positions: {}", json.escape_unicode());
            assert!(eager.session.positions_read() >= n, "{}", json.escape_unicode());
            doc_only += 1;
            // the same hits and counts as the index without positions
            if !request.cross_line && request.order != seforim_engine::ResultsOrder::Relevance && request.proximity.is_none() && request.gaps.is_none() && request.phrase_alternatives.is_empty() {
                let f = flat.search(&request).unwrap();
                assert_eq!(f.hits, lazy.hits, "{}", json.escape_unicode());
                assert_eq!(f.counts(), lazy.counts(), "{}", json.escape_unicode());
            }
            // a page of windows reads that page's positions only
            let page = n.min(7);
            let first = lazy.word_windows(0, page).unwrap();
            assert_eq!(first, eager.word_windows(0, page).unwrap(), "{}", json.escape_unicode());
            assert_eq!(lazy.session.positions_read(), page, "{}", json.escape_unicode());
            asked += page;
        }
        // every window equals the one decided during the search
        assert_eq!(lazy.word_windows(0, n).unwrap(), eager.word_windows(0, n).unwrap(), "{}", json.escape_unicode());
        assert_eq!(lazy.word_windows(n / 2, n).unwrap(), eager.word_windows(n / 2, n).unwrap(), "{}", json.escape_unicode());
        assert!(lazy.word_windows(n, 5).unwrap().is_empty());
        // the totals without hits, as the search's
        let counted = pos.count(&request, None).unwrap();
        if counted.exact {
            assert_eq!(counted.total, lazy.counts().total, "{}", json.escape_unicode());
        }
    }
    assert!(doc_only > 30 && decided > 10 && asked > 100, "too few shapes: {doc_only} doc-only, {decided} decided, {asked} asked");
}

/// Issue #21: a paired reading's two readings share one position, so on
/// an index with positions they never fill two groups of an any-order
/// proximity: the span query and the locator (word rule) agree. An
/// index without positions keeps its text rule.
#[test]
fn paired_reading_fills_one_proximity_group() {
    let text = format!("{} ({}) [{}] {}", W[5], W[0], W[1], W[5]);
    let lines = vec![LineDoc {
        line_id: 1,
        position: 0,
        book_id: 1,
        text: text.clone(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    }];
    let json = format!(
        "{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"proximity\":{{\"mode\":\"any_order\",\"distance\":2}}}}",
        W[0], W[1]
    );
    let request: SearchRequest = serde_json::from_str(&json).unwrap();
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&lines[0]).unwrap();
        w.commit(None).unwrap();
        let mut r = index.search(&request).unwrap();
        if positions {
            assert!(r.hits.is_empty());
            assert!(r.session.locate(&text).is_none());
        } else {
            // the text rule without positions: unchanged
            assert_eq!(r.hits.len(), 1);
            assert!(r.session.locate(&text).is_some());
        }
    }
}

/// Issue #21: the hits stream in batches in catalog order, the counts
/// grow with them and are exact once complete; cancelling stops it.
#[test]
fn streamed_hits_arrive_in_batches_and_cancel() {
    let lines = corpus(21, 6000);
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    w.merge_all().unwrap();
    let request: SearchRequest = serde_json::from_str(&format!(
        "{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"max_word_distance\":3}}",
        W[0], W[1]
    ))
    .unwrap();
    let all = index.search(&request).unwrap();
    assert!(all.hits.len() > 1100, "{}", all.hits.len());
    let mut s = index.search_streaming(&request, None).unwrap();
    let mut sizes = vec![s.hits.len()];
    while !s.pull(s.hits.len() + 1, None).unwrap() {
        assert!(!s.counts().exact);
        sizes.push(s.hits.len());
    }
    sizes.push(s.hits.len());
    assert!(sizes[0] < all.hits.len(), "the first batch is not all: {sizes:?}");
    assert_eq!(s.hits, all.hits);
    assert!(s.hits.windows(2).all(|w| w[0].position < w[1].position));
    assert_eq!(s.counts(), all.counts());
    // cross-line (issue #21): each chunk's pairs decided with it, in
    // catalog order, the same hits as one pass over every line
    for json in [
        format!("{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"max_word_distance\":3,\"cross_line\":true}}", W[0], W[1]),
        format!("{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"require_ordered\":true,\"cross_line\":true}}", W[2], W[3]),
        format!("{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"cross_line\":true,\"after_position\":1234}}", W[0], W[4]),
    ] {
        let request: SearchRequest = serde_json::from_str(&json).unwrap();
        index.set_search_paths(SearchPaths { stream: false, ..Default::default() });
        let whole = index.search(&request).unwrap();
        index.set_search_paths(SearchPaths::default());
        let mut s = index.search_streaming(&request, None).unwrap();
        let first = s.hits.len();
        while !s.pull(s.hits.len() + 1, None).unwrap() {}
        assert!(first < s.hits.len() || s.hits.len() < 1024, "streamed in one batch: {first}");
        assert!(s.hits.iter().any(|h| h.next_line_id.is_some()));
        assert_eq!(s.hits, whole.hits, "{}", json.escape_unicode());
        assert_eq!(s.counts(), whole.counts());
    }
    // cancelled mid-stream: the next pull says so
    let token = seforim_engine::CancelToken::new();
    let mut s = index.search_streaming(&request, Some(token.clone())).unwrap();
    token.cancel();
    match s.pull(usize::MAX, None) {
        Err(seforim_engine::Error::Cancelled) => {}
        Ok(true) => assert_eq!(s.hits, all.hits), // finished before the cancel
        other => panic!("{:?}", other.map_err(|e| e.to_string())),
    }
}

#[test]
fn a_text_that_is_not_the_indexed_one_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let lines = corpus(3, 100);
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    let request: SearchRequest =
        serde_json::from_str(&format!("{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}}]}}", W[0])).unwrap();
    let mut a = index.search(&request).unwrap();
    let mut b = index.search(&request).unwrap();
        b.session.force_positions(true);
    let n = b.hits.len();
    assert!(n > 3);
    // a line id the index does not hold: located from the text, same snippet
    let texts: Vec<&str> = b.hits.iter().map(|h| lines[(h.line_id - 1000) as usize].text.as_str()).collect();
    let one: Vec<[(u64, &str); 1]> = (0..n).map(|i| [(if i == 0 { 1 } else { b.hits[i].line_id }, texts[i])]).collect();
    let items: Vec<HitLines<'_>> = one.iter().map(|l| HitLines { hit: None, lines: &l[..] }).collect();
    assert_eq!(a.session.locate_many(&texts), b.session.locate_lines(&items));
    assert_eq!(b.session.positioned_fallbacks(), 1);
    // every hit given the NEXT hit's text: the texts disagree with the
    // positions, caught where a matched position holds another word
    let swapped: Vec<&str> = (0..n).map(|i| texts[(i + 1) % n]).collect();
    let one: Vec<[(u64, &str); 1]> = (0..n).map(|i| [(b.hits[i].line_id, swapped[i])]).collect();
    let items: Vec<HitLines<'_>> =
        one.iter().enumerate().map(|(i, l)| HitLines { hit: Some(i), lines: &l[..] }).collect();
    let _ = b.session.locate_lines(&items);
    assert!(b.session.positioned_fallbacks() > n / 2);
    let items: Vec<HitLines<'_>> =
        one.iter().enumerate().map(|(i, l)| HitLines { hit: Some(i), lines: &l[..] }).collect();
    // no positions: the text path, same answers
    let dir2 = tempfile::tempdir().unwrap();
    let flat = LineIndex::create_sample(dir2.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
    let mut w = flat.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
    let mut c = flat.search(&request).unwrap();
    assert!(!c.session.locates_from_positions());
    // (the windows may differ: positions pick the word-tightest one,
    // FtsLib's text path the character-tightest, issue #21)
    let pass = |v: Vec<Option<seforim_engine::Snippet>>| v.iter().map(|s| s.is_some()).collect::<Vec<_>>();
    assert_eq!(pass(a.session.locate_many(&swapped)), pass(c.session.locate_lines(&items)));
}

/// `try_window_terms`: per asked line, the term ids of its snippet marks in
/// document order, read from the positions with no text, equal the term ids
/// of the marks the session locates on the same line's text (hit given), for
/// every request shape; words in reverse order and a prefixed form keep
/// their order and their own term.
#[test]
fn window_terms_equal_located_marks() {
    let lines = corpus(11, 400);
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for l in &lines {
        w.add(l).unwrap();
    }
    // reversed (W1 before W0) and a prefixed form of W0 ("ו" + W0)
    let extra = [
        (9000u64, format!("{} {} {} {}", W[2], W[1], W[0], W[3])),
        (9001, format!("{} \u{05D5}{} {}", W[4], W[0], W[1])),
    ];
    for (i, (id, text)) in extra.iter().enumerate() {
        w.add(&LineDoc { line_id: *id, position: 9000 + i as u64, book_id: 99, text: text.clone(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
    }
    w.commit(None).unwrap();
    let text_of = |id: u64| match id {
        9000 => extra[0].1.as_str(),
        9001 => extra[1].1.as_str(),
        _ => lines[(id - 1000) as usize].text.as_str(),
    };
    let (mut checked, mut inexact, mut plain) = (0, 0, 0);
    for json in requests() {
        let request: SearchRequest = serde_json::from_str(&json).unwrap();
        let Ok(mut r) = index.search(&request) else { continue };
        let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        let got = r.session.try_window_terms(&ids).unwrap();
        let one: Vec<[(u64, &str); 1]> = ids.iter().map(|&id| [(id, text_of(id))]).collect();
        let items: Vec<HitLines<'_>> = one.iter().enumerate().map(|(i, l)| HitLines { hit: Some(i), lines: &l[..] }).collect();
        let located = r.session.locate_lines(&items);
        for ((id, g), want) in ids.iter().zip(got).zip(located) {
            let Some(want) = want else { continue };
            // one position read twice by the tokenizer (a paired reading) is one occurrence in the
            // positions and two marks in the text: compared with repeats in a row collapsed
            let mut want: Vec<(u32, u32)> = want.marks.chunks_exact(3).map(|m| (m[0], m[2])).collect();
            want.sort_unstable();
            want.dedup();
            let mut want: Vec<u32> = want.into_iter().map(|m| m.1).collect();
            want.dedup();
            let g = g.unwrap_or_else(|| panic!("{} line {id}: none", json.escape_unicode()));
            let mut g = g.clone();
            g.sort_unstable();
            g.dedup();
            let mut g: Vec<u32> = g.into_iter().map(|m| m.1).collect();
            g.dedup();
            // a paired reading (geresh / gershayim, maqaf) is two text tokens at one position:
            // the text's context then reaches fewer positions, and its marks are a run of these
            // equal but where the text reads a word twice at one position (a paired reading: shape
            // `(w) [w]`, geresh / gershayim, maqaf) near the window: the text's context then reaches
            // other positions and its readings may carry other terms (counted, printed)
            if g == want {
                plain += 1;
            } else {
                inexact += 1;
                let paired = text_of(*id).contains(['"', '\'', '\u{05BE}', '(', '[']);
                assert!(paired, "line {id} (no paired reading): {g:?} {want:?} {}", text_of(*id));
            }
            checked += 1;
        }
    }
    eprintln!("window terms: {checked} lines, {plain} equal, {inexact} a longer run");
    assert!(checked > 200, "too few hits checked: {checked}");
    assert!(plain * 10 >= checked * 9, "too few equal: {plain} of {checked}");

    let pair = format!(
        "{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\",\"options\":{{\"grammar_prefixes\":true}}}}]}}",
        W[1], W[0]
    );
    let mut r = index.search(&serde_json::from_str::<SearchRequest>(&pair).unwrap()).unwrap();
    let got = r.session.try_window_terms(&[9000, 9001, 123_456_789]).unwrap();
    let terms = r.session.all_terms().to_vec();
    let words = |t: &Option<Vec<(u32, u32)>>| t.as_ref().unwrap().iter().map(|&(_, i)| terms[i as usize].to_string()).collect::<Vec<_>>();
    // reversed: W1 then W0, as they stand
    assert_eq!(words(&got[0]), vec![W[1].to_string(), W[0].to_string()]);
    // the prefixed form is its own term, before W1
    assert_eq!(words(&got[1]), vec![format!("\u{05D5}{}", W[0]), W[1].to_string()]);
    assert_eq!(got[2], None);
}

/// An index of `texts` (line ids from 1000), plain words.
fn index_of(texts: &[String], positions: bool) -> (tempfile::TempDir, LineIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions, keep_marks: false }).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, text) in texts.iter().enumerate() {
        let i = i as u64;
        w.add(&LineDoc { line_id: 1000 + i, position: i, book_id: 1, text: text.clone(), scope_key: None, no_cross: false, extra: Vec::new() })
            .unwrap();
    }
    w.commit(None).unwrap();
    (dir, index)
}

/// Among equally tight windows: the typed words in query order first, then
/// typed words over an expansion's, then the earliest; against a brute force
/// over every pair of words, for a search that reads no positions itself, one
/// that decides by a distance and one in order; the window shown on the text and
/// its marks are that one. The hits and their distances are the brute force's
/// too. Catches a rule that keeps the earliest, one with the two preferences
/// swapped, and one that changes which lines match.
#[test]
fn the_best_of_equally_tight_windows() {
    let prefixed = format!("\u{05D5}{}", W[0]);
    let pool = [W[0], prefixed.as_str(), W[1], W[5]];
    let mut r = Lcg(31);
    let texts: Vec<String> =
        (0..1500).map(|_| (0..2 + r.next(9)).map(|_| pool[r.next(4)]).collect::<Vec<_>>().join(" ")).collect();
    let (_dir, index) = index_of(&texts, true);
    let groups = format!(
        "\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\",\"options\":{{\"grammar_prefixes\":true}}}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"context_words\":0,\"word_windows\":true",
        W[0], W[1]
    );
    for (rule, limit, ordered) in [("", usize::MAX, false), (",\"max_word_distance\":1", 1, false), (",\"require_ordered\":true", usize::MAX, true)] {
        let mut result = index.search(&serde_json::from_str::<SearchRequest>(&format!("{{{groups}{rule}}}")).unwrap()).unwrap();
        // (span, penalty, left) of the best pair of each line
        let mut want: Vec<(u64, (usize, u8, usize))> = Vec::new();
        let mut moved = 0;
        for (i, text) in texts.iter().enumerate() {
            let words: Vec<&str> = text.split(' ').collect();
            let mut pairs: Vec<(usize, u8, usize)> = Vec::new();
            for (at, &a) in words.iter().enumerate().filter(|(_, &w)| w == W[0] || w == prefixed) {
                for (to, _) in words.iter().enumerate().filter(|(_, &w)| w == W[1]) {
                    let (reversed, inexact) = (to < at, a != W[0]);
                    if (ordered && reversed) || at.abs_diff(to) - 1 > limit {
                        continue;
                    }
                    // a prefixed form is no typed word: it has no order
                    pairs.push((at.abs_diff(to), u8::from(inexact) + if reversed && !inexact { 2 } else { 0 }, at.min(to)));
                }
            }
            let Some(&best) = pairs.iter().min() else { continue };
            let earliest = pairs.iter().map(|&(span, _, left)| (span, left)).min().unwrap();
            moved += usize::from(earliest.1 != best.2);
            want.push((1000 + i as u64, best));
        }
        assert!(moved > 20, "too few lines where the earliest is not the best: {moved}");
        assert_eq!(result.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), want.iter().map(|w| w.0).collect::<Vec<_>>(), "{rule}");
        let windows = result.window_words(0, usize::MAX).unwrap();
        for (&(id, (span, _, left)), (window, terms)) in want.iter().zip(windows) {
            let text = &texts[(id - 1000) as usize];
            let words: Vec<&str> = text.split(' ').collect();
            assert_eq!((window.left as usize, window.right as usize), (left, left + span), "{rule} {}", text.escape_unicode());
            let s = result.session.locate(text).unwrap();
            assert_eq!(s.word_distance, span - 1);
            let starts: Vec<usize> = words.iter().scan(0, |at, w| Some(std::mem::replace(at, *at + w.encode_utf16().count() + 1))).collect();
            assert_eq!(s.start, starts[left], "{rule} {}", text.escape_unicode());
            let all = result.session.all_terms();
            let spelled = |ids: &[u32]| ids.iter().map(|&t| all[t as usize].as_str()).collect::<Vec<_>>();
            assert_eq!(spelled(&terms), vec![words[left], words[left + span]]);
            assert_eq!(spelled(&s.window_terms), vec![words[left], words[left + span]]);
        }
    }
    // spans counted in characters (no positions): the earliest, as before
    let (_dir, flat) = index_of(&[format!("{b} {a} {x} {a} {b}", a = W[0], b = W[1], x = W[5])], false);
    let plain = format!("{{\"groups\":[{{\"kind\":\"word\",\"word\":\"{}\"}},{{\"kind\":\"word\",\"word\":\"{}\"}}],\"context_words\":0}}", W[0], W[1]);
    let mut s = flat.search(&serde_json::from_str::<SearchRequest>(&plain).unwrap()).unwrap();
    assert_eq!(s.session.locate(&format!("{b} {a} {x} {a} {b}", a = W[0], b = W[1], x = W[5])).unwrap().start, 0);
}

/// `window_words` gives each hit's window and its words from ONE read of its
/// positions: none after a search that decided its hits by them, one a hit
/// (of the asked page only) when no rule read them. Both equal the two calls it
/// joins, `word_windows` and `try_window_terms` with no context, and the
/// located snippet's own `window_terms`, whatever its context. Catches a
/// second read, words of another hit after hits were dropped, and context
/// words among the window's.
#[test]
fn a_window_and_its_words_come_from_one_read() {
    let mut r = Lcg(77);
    let texts: Vec<String> = (0..500)
        .map(|_| {
            let words = (0..1 + r.next(12)).map(|_| if r.next(6) == 0 { format!("\u{05D5}{}", W[r.next(6)]) } else { W[r.next(6)].to_string() });
            words.collect::<Vec<_>>().join(" ")
        })
        .collect();
    let (_dir, index) = index_of(&texts, true);
    let (mut decided, mut on_demand) = (0, 0);
    for json in requests().into_iter().filter(|r| !r.contains("context_words")) {
        let base = &json[..json.len() - 1];
        for context in [0, 8, 30] {
            let request: SearchRequest =
                serde_json::from_str(&format!("{base},\"context_words\":{context},\"word_windows\":true}}")).unwrap();
            let label = format!("{}, context {context}", json.escape_unicode());
            let mut s = index.search(&request).unwrap();
            let n = s.hits.len();
            let before = s.session.positions_read();
            let page = s.window_words(n / 3, 5).unwrap();
            assert_eq!(page.len(), n.saturating_sub(n / 3).min(5), "{label}");
            if before == 0 {
                assert_eq!(s.session.positions_read(), page.len(), "{label}: one read a hit");
                on_demand += 1;
            } else {
                assert_eq!(s.session.positions_read(), before, "{label}: read again");
                decided += 1;
            }
            let all = s.window_words(0, n).unwrap();
            assert_eq!(page, all[n / 3..n / 3 + page.len()], "{label}");
            let windows: Vec<WordWindow> = all.iter().map(|w| w.0).collect();
            assert_eq!(windows, s.word_windows(0, n).unwrap(), "{label}");
            let ids: Vec<u64> = s.hits.iter().map(|h| h.line_id).collect();
            if context == 0 {
                let terms = s.session.try_window_terms(&ids).unwrap();
                for (w, t) in all.iter().zip(terms) {
                    assert_eq!(w.1, t.unwrap().into_iter().map(|m| m.1).collect::<Vec<_>>(), "{label}");
                }
            }
            let lines: Vec<&str> = ids.iter().map(|id| texts[(id - 1000) as usize].as_str()).collect();
            for (w, snippet) in all.iter().zip(s.session.locate_many(&lines)) {
                assert_eq!(w.1, snippet.unwrap().window_terms, "{label}");
            }
        }
    }
    assert!(decided > 5 && on_demand > 5, "{decided} decided, {on_demand} on demand");
}

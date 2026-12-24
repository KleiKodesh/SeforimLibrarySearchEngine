//! `search::_hybrid`: the full-text side, the lexical candidates and the fusion without a
//! vector set (the coordinator ranks the full-text lines alone). The semantic side is tested
//! with the semantic test library in `dev/engine-tests/hybrid.rs`.

use seforim_engine::index::schema::{sample_line_spec, FieldSpec, FieldType};
use seforim_engine::search::_hybrid::{best_by_score, HitSource, HybridMode};
use seforim_engine::{CancelToken, Error, ExtraValue, HybridSearchRequest, LineDoc, LineIndex};
use serde_json::json;

/// Book 2: three lines; book 3: two. `line_index` = the line's place in its book; the
/// section column groups book 2's first two lines.
const LINES: [(u64, u64, &str); 5] = [
    (2, 0, "מאימתי קורין את שמע בערבית"),
    (2, 1, "שמע שמע שמע בערבית ובשחרית"),
    (2, 2, "עד סוף האשמורה הראשונה"),
    (3, 0, "אבן בית גן שדה"),
    (3, 1, "שמע קול בשדה"),
];

fn library(dir: &std::path::Path) -> LineIndex {
    let mut spec = sample_line_spec(true, false);
    for name in ["line_index", "section"] {
        spec.fields.push(FieldSpec {
            name: name.into(),
            field_type: FieldType::U64,
            indexed: false,
            fast: true,
            stored: false,
            positions: false,
            tokenizer: None,
        });
    }
    spec.fields.push(FieldSpec {
        name: "body".into(),
        field_type: FieldType::Text,
        indexed: false,
        fast: false,
        stored: true,
        positions: false,
        tokenizer: None,
    });
    let index = LineIndex::create(dir, &spec).unwrap();
    let (line_index, section, body) = (
        index.field("line_index").unwrap(),
        index.field("section").unwrap(),
        index.field("body").unwrap(),
    );
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, (book, line, text)) in LINES.iter().enumerate() {
        let id = 100 + i as u64;
        w.add(&LineDoc {
            line_id: id,
            position: id,
            book_id: *book,
            text: (*text).into(),
            scope_key: None,
            no_cross: false,
            extra: vec![
                (line_index, ExtraValue::U64s(vec![*line])),
                (
                    section,
                    ExtraValue::U64s(vec![if *book == 2 && *line < 2 { 7 } else { 100 + id }]),
                ),
                (body, ExtraValue::Text((*text).into())),
            ],
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    index
}

fn request(extra: serde_json::Value) -> HybridSearchRequest {
    let mut r = json!({
        "full_text": {"terms": [{"text": "שמע"}]},
        "semantic": {"query": "שמע", "k": 10},
        "columns": {"line_index": "line_index", "section": "section", "text": "body"},
    });
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    serde_json::from_value(r).unwrap()
}

#[test]
fn best_by_score_keeps_the_search_order_on_ties() {
    assert_eq!(best_by_score(&[1.0, 3.0, 2.0, 3.0], 3), vec![1, 3, 2]);
    assert_eq!(best_by_score(&[1.0], 5), vec![0]);
    assert!(best_by_score(&[], 5).is_empty());
}

#[test]
fn without_vectors_the_full_text_lines_are_ranked_alone() {
    let dir = tempfile::tempdir().unwrap();
    let index = library(dir.path());
    let result = index
        .hybrid_search(&request(json!({})), None, None)
        .unwrap();
    assert_eq!(result.mode, HybridMode::Lexical);
    assert!(!result.semantic_available && result.fallback_reason.is_some());
    assert_eq!(result.fulltext_total, 3);
    assert_eq!(result.fulltext_candidates, 3);
    // BM25: the line that says it three times first.
    assert_eq!((result.hits[0].book_id, result.hits[0].line_index), (2, 1));
    assert!(result
        .hits
        .iter()
        .all(|h| h.source == HitSource::Lexical && h.lexical_score.is_some()));
    assert_eq!(result.hits[0].line_id, Some(101));
    assert!(result.hits.windows(2).all(|w| w[0].score >= w[1].score));

    // Paging, and a pool smaller than the hits.
    let page = index
        .hybrid_search(
            &request(json!({"semantic": {"query": "שמע", "k": 1, "offset": 1}})),
            None,
            None,
        )
        .unwrap();
    assert_eq!(page.hits, result.hits[1..2]);
    let pool = index
        .hybrid_search(&request(json!({"lexical_pool": 2})), None, None)
        .unwrap();
    assert_eq!(
        (
            pool.fulltext_total,
            pool.fulltext_candidates,
            pool.hits.len()
        ),
        (3, 2, 2)
    );

    // Same-section grouping reads the host's section column.
    let grouped = index
        .hybrid_search(
            &request(json!({"semantic": {"query": "שמע", "k": 10, "grouping": "same_section"}})),
            None,
            None,
        )
        .unwrap();
    assert_eq!(grouped.group_count, Some(2));
    assert_eq!(grouped.hits[0].merged_count, 2);

    // Books order: the host's book order, then lines.
    let ordered = index
        .hybrid_search(&request(json!({"order": "books", "book_order": [3, 2], "semantic": {"query": "שמע", "k": 2}})), None, None)
        .unwrap();
    let lines: Vec<_> = ordered
        .hits
        .iter()
        .map(|h| (h.book_id, h.line_index))
        .collect();
    assert_eq!(lines, [(3, 1), (2, 0)]);
    assert!(!ordered.truncated);

    // Book filter on the full-text side (and the semantic side by default).
    let book3 = index
        .hybrid_search(
            &request(json!({"full_text": {"terms": [{"text": "שמע"}], "books": [3]}})),
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        book3.hits.iter().map(|h| h.book_id).collect::<Vec<_>>(),
        [3]
    );

    // Semantic only, without vectors: nothing, with the reason.
    let semantic = index
        .hybrid_search(
            &request(json!({"semantic": {"query": "שמע", "k": 10, "mode": "semantic"}})),
            None,
            None,
        )
        .unwrap();
    assert!(semantic.hits.is_empty() && semantic.fallback_reason.is_some());
    assert_eq!(semantic.fulltext_total, 0);
}

#[test]
fn refusals_and_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let index = library(dir.path());
    let missing = index
        .hybrid_search(
            &request(json!({"columns": {"line_index": "nope"}})),
            None,
            None,
        )
        .unwrap_err();
    assert!(missing.to_string().contains("no field `nope`"), "{missing}");
    let not_fast = index
        .hybrid_search(
            &request(json!({"columns": {"line_index": "body"}})),
            None,
            None,
        )
        .unwrap_err();
    assert!(
        not_fast.to_string().contains("not a fast u64 field"),
        "{not_fast}"
    );
    let bad_k = index
        .hybrid_search(
            &request(json!({"semantic": {"query": "x", "k": 0}})),
            None,
            None,
        )
        .unwrap_err();
    assert!(bad_k.to_string().contains("k must be"), "{bad_k}");
    assert!(serde_json::from_value::<HybridSearchRequest>(json!({"bogus": 1})).is_err());
    // a line regex's candidates are not hits: never the full-text side (issue #55 item 116)
    let regex = index
        .hybrid_search(&request(json!({"full_text": {"line_regex": "שמע"}})), None, None)
        .unwrap_err();
    assert!(regex.to_string().contains("line regex"), "{regex}");
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(
        index.hybrid_search(&request(json!({})), None, Some(token)),
        Err(Error::Cancelled)
    ));
}

/// No line-index column: a line's index is its position less its book's first live position,
/// also after a per-book update whose new positions overlap the next book's old ones (before
/// the repack) and over several segments.
#[test]
fn line_index_from_positions_also_after_a_book_update() {
    let dir = tempfile::tempdir().unwrap();
    let index = library(dir.path());
    let positions = |index: &LineIndex| {
        let mut r = request(json!({}));
        r.columns = Default::default();
        let mut lines: Vec<_> = index
            .hybrid_search(&r, None, None)
            .unwrap()
            .hits
            .iter()
            .map(|h| (h.line_id.unwrap(), h.book_id, h.line_index))
            .collect();
        lines.sort();
        lines
    };
    assert_eq!(positions(&index), [(100, 2, 0), (101, 2, 1), (104, 3, 1)]);

    // Book 2 rewritten with one more line in front, from position 100 (the current
    // numbering: its last line, 103, overlaps book 3's old first position).
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(2).unwrap();
    let new_book = ["פתיחה", "מאימתי קורין את שמע בערבית", "שמע שמע שמע בערבית ובשחרית", "עד סוף האשמורה הראשונה"];
    for (i, text) in new_book.iter().enumerate() {
        w.add(&LineDoc {
            line_id: 200 + i as u64,
            position: 100 + i as u64,
            book_id: 2,
            text: (*text).into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    assert_eq!(positions(&index), [(104, 3, 1), (201, 2, 1), (202, 2, 2)]);
}

/// A line whose book id does not fit the semantic key (a footnote's virtual notes book) is left
/// out of the combined list instead of failing the search.
#[test]
fn lines_outside_the_semantic_key_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let index = library(dir.path());
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&LineDoc {
        line_id: 900,
        position: 900,
        book_id: 1 << 40,
        text: "שמע בהערה".into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    })
    .unwrap();
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let mut r = request(json!({}));
    r.columns = Default::default();
    let result = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(result.fulltext_total, 4);
    assert_eq!(result.fulltext_candidates, 3);
    assert!(result.hits.iter().all(|h| h.book_id < 1 << 32));
}

/// A session's pages continue the lines shown: across window expansions no line repeats or is
/// skipped, and `has_more` turns false at the end.
#[test]
fn session_pages_continue_without_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create(dir.path(), &sample_line_spec(true, false)).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for i in 0..250u64 {
        // the word 1..=5 times: scores with ties, so the order depends on the window
        let text = format!("{} מלה{i}", "שמע ".repeat(1 + (i % 5) as usize));
        w.add(&LineDoc {
            line_id: 1000 + i,
            position: i,
            book_id: 2 + i / 100,
            text,
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let mut r = request(json!({}));
    r.columns = Default::default();
    let mut session = seforim_engine::HybridSession::new(r.clone());
    let mut seen = std::collections::HashSet::new();
    let mut offset = 0;
    loop {
        let page = index.hybrid_page(&mut session, offset, 40, None, None).unwrap();
        for h in &page.hits {
            assert!(seen.insert((h.book_id, h.line_index)), "repeated {h:?}");
        }
        offset += page.hits.len();
        if !page.has_more {
            break;
        }
        assert_eq!(page.hits.len(), 40);
    }
    assert_eq!(seen.len(), 250);
    // A page already held is served again as it was.
    let again = index.hybrid_page(&mut session, 0, 40, None, None).unwrap();
    assert_eq!(again.hits.len(), 40);
    // Stateless: the page's own `has_more`.
    r.semantic.k = 40;
    let one = index.hybrid_search(&r, None, None).unwrap();
    assert!(one.has_more);
    // Votes: the lines not shown are ranked again (nothing to embed them with here: same lines).
    session.set_votes(vec![seforim_engine::search::_hybrid::Vote { text: "שמע".into(), relevant: true }]);
    let after = index.hybrid_page(&mut session, 0, 40, None, None).unwrap();
    assert_eq!(after.hits, again.hits);
    assert!(index.hybrid_page(&mut session, 0, 0, None, None).is_err());
}

/// An index of `(line_id, book << 32 | position, text)` lines, no columns: the line index is
/// read from positions.
fn plain_lines(dir: &std::path::Path, lines: &[(u64, u64, String)]) -> LineIndex {
    let index = LineIndex::create(dir, &sample_line_spec(true, false)).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (id, book_position, text) in lines {
        let (book, position) = (book_position >> 32, book_position & 0xffff_ffff);
        w.add(&LineDoc {
            line_id: *id,
            position,
            book_id: book,
            text: text.clone(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    index
}

fn positions_request() -> HybridSearchRequest {
    let mut r = request(json!({}));
    r.columns = Default::default();
    r
}

fn lines_of(result: &seforim_engine::HybridSearchResult) -> Vec<(u64, u64, u64)> {
    let mut v: Vec<_> = result.hits.iter().map(|h| (h.line_id.unwrap(), h.book_id, h.line_index)).collect();
    v.sort();
    v
}

/// A book's first line rewritten in place (its new copy added last) and the index merged to one
/// segment: the book's least live position still gives every line its index. (Every line index
/// is sorted by position: create and open refuse a schema without the sort role.)
#[test]
fn line_index_after_a_line_update_and_a_merge() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..4u64).map(|i| (10 + i, 2 << 32 | (50 + i), format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(10);
    w.add(&LineDoc {
        line_id: 10,
        position: 50,
        book_id: 2,
        text: "שמע שוב".into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    })
    .unwrap();
    w.merge_all().unwrap();
    index.reload().unwrap();
    let result = index.hybrid_search(&positions_request(), None, None).unwrap();
    assert_eq!(lines_of(&result), [(10, 2, 0), (11, 2, 1), (12, 2, 2), (13, 2, 3)]);
}

/// A peer holding the same book id at lower positions changes nothing for this index's lines.
#[test]
fn line_index_is_read_in_the_index_holding_the_line() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let own = plain_lines(
        a.path(),
        &(0..3u64).map(|i| (10 + i, 2 << 32 | (50 + i), format!("שמע {i}"))).collect::<Vec<_>>(),
    );
    let peer = std::sync::Arc::new(plain_lines(
        b.path(),
        // Book 2 again (a user document reusing the id), lines 0..4; only 3 and 4 match.
        &(0..5u64)
            .map(|i| (900 + i, 2 << 32 | i, if i < 3 { format!("אחר {i}") } else { format!("שמע פה {i}") }))
            .collect::<Vec<_>>(),
    ));
    own.attach_peers(vec![peer]).unwrap();
    let result = own.hybrid_search(&positions_request(), None, None).unwrap();
    assert_eq!(
        lines_of(&result),
        [(10, 2, 0), (11, 2, 1), (12, 2, 2), (903, 2, 3), (904, 2, 4)]
    );
}

/// The cap: a list longer than `MAX_K` (10,000) lines says it was cut, and a page that ends at
/// the cap says nothing follows (relevance and `order: books`); a short `order: books` list
/// never pages past its end.
#[test]
fn has_more_stops_at_the_cap_and_the_list_end() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..10_050u64).map(|i| (1 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    for order in [seforim_engine::HybridOrder::Relevance, seforim_engine::HybridOrder::Books] {
        let mut r = positions_request();
        r.order = order;
        r.book_order = vec![2];
        r.semantic.offset = 9_980;
        r.semantic.k = 20;
        let last = index.hybrid_search(&r, None, None).unwrap();
        assert_eq!(last.hits.len(), 20, "{order:?}");
        assert!(!last.has_more && last.truncated, "{order:?}");
        r.semantic.offset = 10_000;
        let past = index.hybrid_search(&r, None, None).unwrap();
        assert!(past.hits.is_empty() && !past.has_more, "{order:?}");
    }

    let dir = tempfile::tempdir().unwrap();
    let index = library(dir.path());
    let mut r = request(json!({"semantic": {"query": "שמע", "k": 2}}));
    r.order = seforim_engine::HybridOrder::Books;
    let first = index.hybrid_search(&r, None, None).unwrap();
    assert!(first.has_more && !first.truncated);
    r.semantic.offset = 2;
    let last = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(last.hits.len(), 1);
    assert!(!last.has_more);
}

/// A list exactly as long as the session's first window: the last page says nothing follows.
#[test]
fn a_session_of_exactly_one_window_ends() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..100u64).map(|i| (1000 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut session = seforim_engine::HybridSession::new(positions_request());
    let one = index.hybrid_page(&mut session, 0, 50, None, None).unwrap();
    assert!(one.has_more);
    let two = index.hybrid_page(&mut session, 50, 50, None, None).unwrap();
    assert_eq!(two.hits.len(), 50);
    assert!(!two.has_more, "an empty page would follow");
}

/// Same-section grouping in a session: across wider windows and new votes no line shows twice
/// (as a lead or inside a group), and every matched line shows once.
#[test]
fn session_pages_with_grouping_show_each_line_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = sample_line_spec(true, false);
    spec.fields.push(FieldSpec {
        name: "section".into(),
        field_type: FieldType::U64,
        indexed: false,
        fast: true,
        stored: false,
        positions: false,
        tokenizer: None,
    });
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let section = index.field("section").unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for i in 0..300u64 {
        w.add(&LineDoc {
            line_id: 1000 + i,
            position: i,
            book_id: 2,
            text: format!("{} מלה{i}", "שמע ".repeat(1 + (i % 7) as usize)),
            scope_key: None,
            no_cross: false,
            extra: vec![(section, ExtraValue::U64s(vec![i / 3]))],
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let mut r = request(json!({"semantic": {"query": "שמע", "grouping": "same_section"}}));
    r.columns = serde_json::from_value(json!({"section": "section"})).unwrap();
    let mut session = seforim_engine::HybridSession::new(r);
    let mut seen = std::collections::HashSet::new();
    let mut offset = 0;
    loop {
        let page = index.hybrid_page(&mut session, offset, 20, None, None).unwrap();
        for h in &page.hits {
            assert!(seen.insert((h.book_id, h.line_index)), "lead repeated {h:?}");
            for m in &h.merged {
                assert!(seen.insert((m.book_id, m.line_index)), "member repeated {m:?}");
            }
            assert_eq!(h.merged_count as usize, h.merged.len() + 1);
        }
        offset += page.hits.len();
        if offset == 40 {
            // New votes rank the rest again; the lines shown stay held.
            session.set_votes(vec![seforim_engine::search::_hybrid::Vote {
                text: "מלה7".into(),
                relevant: true,
            }]);
        }
        if !page.has_more {
            break;
        }
    }
    assert_eq!(seen.len(), 300, "every line once");
}

/// A session notices that its index changed when it needs a wider window; the pages it holds
/// are still served (an attached index's commit does not break them).
#[test]
fn a_session_fails_once_its_index_changed() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..300u64).map(|i| (1000 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut session = seforim_engine::HybridSession::new(positions_request());
    let first = index.hybrid_page(&mut session, 0, 10, None, None).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(1299);
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let again = index.hybrid_page(&mut session, 0, 10, None, None).unwrap();
    assert_eq!(again.hits, first.hits, "a page held is served");
    let e = index.hybrid_page(&mut session, 150, 10, None, None).unwrap_err();
    assert!(e.to_string().contains("stale session"), "{e}");
}

/// The session's view is the first window that succeeded: a window that failed (here
/// cancelled) sets nothing, so an index change after it is not a stale session.
#[test]
fn a_failed_first_window_leaves_the_session_unset() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..30u64).map(|i| (1000 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut session = seforim_engine::HybridSession::new(positions_request());
    let token = CancelToken::new();
    token.cancel();
    assert!(index.hybrid_page(&mut session, 0, 10, None, Some(token)).is_err());
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete(1029);
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let page = index.hybrid_page(&mut session, 0, 10, None, None).unwrap();
    assert_eq!(page.hits.len(), 10);
}

#[test]
fn the_pool_is_cut_after_lines_out_of_the_key_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create(dir.path(), &sample_line_spec(true, false)).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    // The out-of-key line scores higher (more matches).
    for (id, book, text) in [(1u64, 2u64, "שמע"), (2, 1 << 40, "שמע שמע שמע שמע")] {
        w.add(&LineDoc {
            line_id: id,
            position: id,
            book_id: book,
            text: text.into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let mut r = positions_request();
    r.lexical_pool = Some(1);
    let result = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(result.fulltext_candidates, 1);
    assert_eq!(result.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), [Some(1)]);
}

/// A session pages up to the cap like a single search: the page ending at 10,000 lines says
/// nothing follows, and an offset past the cap is refused.
#[test]
fn a_session_stops_at_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..10_050u64).map(|i| (1 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut session = seforim_engine::HybridSession::new(positions_request());
    let last = index.hybrid_page(&mut session, 9_990, 20, None, None).unwrap();
    assert_eq!(last.hits.len(), 10);
    assert!(!last.has_more && last.truncated);
    assert!(index.hybrid_page(&mut session, 10_001, 10, None, None).is_err());
}

fn word_request(word: &str) -> seforim_engine::search::options::SearchRequest {
    seforim_engine::search::options::SearchRequest {
        groups: vec![seforim_engine::search::options::GroupSpec::Word {
            word: word.into(),
            options: Default::default(),
        }],
        with_scores: true,
        ..Default::default()
    }
}

/// The combined search's full-text order (`by_score`): every hit, best BM25 score first, ties in
/// catalog order: the same as the catalog list with scores sorted stably by score; on one segment
/// and on two.
#[test]
fn the_score_order_is_the_scored_list_sorted_by_score() {
    let dir = tempfile::tempdir().unwrap();
    // Scores vary with the word's count in the line and the line's length; many lines tie.
    let lines: Vec<(u64, u64, String)> = (0..3000u64)
        .map(|i| {
            let n = 1 + (i * 7) % 4;
            let filler = "דבר ".repeat((i % 3) as usize);
            (1000 + i, (2 + i % 5) << 32 | i, format!("{}{filler}סוף", "שמע ".repeat(n as usize)))
        })
        .collect();
    let index = plain_lines(dir.path(), &lines);
    let check = |index: &LineIndex| {
        let full = index.search(&word_request("שמע")).unwrap();
        let scores = full.scores().unwrap().to_vec();
        let mut want: Vec<usize> = (0..full.hits.len()).collect();
        want.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        let want: Vec<(u64, f32)> = want.iter().map(|&i| (full.hits[i].line_id, scores[i])).collect();
        // streamed, as the combined search reads it: a first part, then the rest; every hit, and
        // only the best 100 (the rest dropped when scored)
        for limit in [usize::MAX, 100] {
            let mut r = word_request("שמע");
            r.by_score = Some(limit);
            let mut open = index.search_streaming(&r, None).unwrap();
            open.pull(10, None).unwrap();
            open.pull(usize::MAX, None).unwrap();
            let got: Vec<(u64, f32)> = open.hits.iter().zip(open.scores().unwrap()).map(|(h, &s)| (h.line_id, s)).collect();
            assert_eq!(got, want[..want.len().min(limit)], "limit {limit}");
        }
        // two words adjacent in order (the positions decide the hits; about a third of the lines
        // pass): the first 100 that pass, in score order
        let phrase = |by_score: Option<usize>| {
            let mut r = word_request("שמע");
            r.groups.push(seforim_engine::search::options::GroupSpec::Word { word: "סוף".into(), options: Default::default() });
            r.gaps = Some(vec![0]);
            r.require_ordered = true;
            r.by_score = by_score;
            r
        };
        let full = index.search(&phrase(None)).unwrap();
        let scores = full.scores().unwrap().to_vec();
        let mut want: Vec<usize> = (0..full.hits.len()).collect();
        want.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        let want: Vec<(u64, f32)> = want.iter().map(|&i| (full.hits[i].line_id, scores[i])).collect();
        assert!(want.len() > 100 && want.len() < 3000, "{}", want.len());
        let mut open = index.search_streaming(&phrase(Some(100)), None).unwrap();
        open.pull(usize::MAX, None).unwrap();
        let got: Vec<(u64, f32)> = open.hits.iter().zip(open.scores().unwrap()).map(|(h, &s)| (h.line_id, s)).collect();
        assert_eq!(got, want[..100]);
    };
    check(&index);
    // A second segment (a per-book update of book 3).
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(3).unwrap();
    for i in 0..30u64 {
        w.add(&LineDoc {
            line_id: 9000 + i,
            position: 1 + i * 5,
            book_id: 3,
            text: format!("{}סוף", "שמע ".repeat((1 + i % 3) as usize)),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    assert!(index.searcher().segment_readers().len() >= 2);
    check(&index);
}

/// `books_in_ranges`: the books with a live line in the ranges, across the 65,536-doc read
/// blocks, without deleted lines, and with a per-book update's numbering overlapping the next
/// book's until the repack.
#[test]
fn books_in_ranges_reads_the_ranges_lines() {
    let dir = tempfile::tempdir().unwrap();
    // 70,000 lines: book b holds positions b*1000 .. b*1000+999 (book 65 spans doc 65,536).
    let lines: Vec<(u64, u64, String)> =
        (0..70_000u64).map(|p| (1 + p, (p / 1000) << 32 | p, "א".into())).collect();
    let index = plain_lines(dir.path(), &lines);
    let set = |v: &[u64]| v.iter().copied().collect::<std::collections::HashSet<u64>>();
    assert_eq!(index.books_in_ranges_now(&[(65_530, 65_540)]).unwrap(), set(&[65]));
    assert_eq!(index.books_in_ranges_now(&[(64_999, 66_000)]).unwrap(), set(&[64, 65, 66]));
    assert_eq!(index.books_in_ranges_now(&[(0, 0), (69_999, 70_500)]).unwrap(), set(&[0, 69]));
    assert!(index.books_in_ranges_now(&[(70_000, 80_000)]).unwrap().is_empty());
    // Book 30 deleted: not in its range any more.
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(30).unwrap();
    // Book 40 updated with one line more: its last line takes book 41's first position.
    w.delete_book(40).unwrap();
    for i in 0..1001u64 {
        w.add(&LineDoc {
            line_id: 100_000 + i,
            position: 40_000 + i,
            book_id: 40,
            text: "א".into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    assert_eq!(index.books_in_ranges_now(&[(29_500, 30_999)]).unwrap(), set(&[29]));
    assert_eq!(index.books_in_ranges_now(&[(41_000, 41_000)]).unwrap(), set(&[40, 41]));
    assert_eq!(index.books_in_ranges_now(&[(41_001, 41_002)]).unwrap(), set(&[41]));
}

/// The book map kept is the large segment's: a per-book update's small segment does not replace
/// it; the merged segment does.
#[test]
fn the_kept_book_map_is_the_large_segments() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> =
        (0..5_000u64).map(|p| (1 + p, (p / 100) << 32 | p, "שמע".into())).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut books = word_request("שמע");
    books.with_scores = false;
    books.books = Some(vec![3]);
    let large = |index: &LineIndex| index.searcher().segment_readers().iter().map(|s| s.max_doc()).max().unwrap();
    assert_eq!(index.search(&books).unwrap().hits.len(), 100);
    assert_eq!(index.kept_book_map().unwrap().1, large(&index));
    let first = index.kept_book_map().unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(3).unwrap();
    for i in 0..100u64 {
        w.add(&LineDoc {
            line_id: 10_000 + i,
            position: 300 + i,
            book_id: 3,
            text: "שמע".into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    assert!(index.searcher().segment_readers().len() >= 2);
    assert_eq!(index.search(&books).unwrap().hits.len(), 100);
    // each segment read, the small one last
    let segments = index.searcher().segment_readers().len();
    let mut by_size: Vec<usize> = (0..segments).collect();
    by_size.sort_by_key(|&i| std::cmp::Reverse(index.searcher().segment_reader(i as u32).max_doc()));
    for &i in &by_size {
        index.read_book_map(i).unwrap();
    }
    assert_eq!(index.kept_book_map().unwrap(), first, "the small segment did not replace it");
    let w = index.writer(50_000_000, 1).unwrap();
    w.merge_all().unwrap();
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(index.search(&books).unwrap().hits.len(), 100);
    let merged = index.kept_book_map().unwrap();
    assert_ne!(merged.0, first.0);
    assert_eq!(merged.1, large(&index));
}

/// The combined search reading on in its open full-text search gives the same pages as one that
/// reads the whole full-text list first (the reference), page by page to the cap: plain, with a
/// position filter, and on two segments.
#[test]
fn an_open_full_text_side_gives_the_reference_pages() {
    let dir = tempfile::tempdir().unwrap();
    // 12,000 lines over 6 books, scores varying with the word count and the line length.
    let lines: Vec<(u64, u64, String)> = (0..12_000u64)
        .map(|i| {
            let n = 1 + (i * 13) % 5;
            let filler = "דבר ".repeat((i % 4) as usize);
            (1 + i, (2 + i / 2000) << 32 | i, format!("{}{filler}סוף", "שמע ".repeat(n as usize)))
        })
        .collect();
    let index = plain_lines(dir.path(), &lines);
    let pages = |index: &LineIndex, r: &HybridSearchRequest, whole: bool| {
        let mut r = r.clone();
        r.whole_full_text = whole;
        let mut session = seforim_engine::HybridSession::new(r);
        let mut out = Vec::new();
        for page in 0.. {
            let p = index.hybrid_page(&mut session, page * 50, 50, None, None).unwrap();
            out.push((
                p.hits.iter().map(|h| (h.book_id, h.line_index, h.line_id, h.score.to_bits())).collect::<Vec<_>>(),
                p.has_more,
                p.total,
                (p.fulltext_total, p.fulltext_total_exact),
            ));
            if !p.has_more {
                break;
            }
        }
        out
    };
    let plain = positions_request();
    let mut ranged = positions_request();
    ranged.full_text.as_mut().unwrap().position_ranges = Some(vec![(1_500, 9_000)]);
    for r in [&plain, &ranged] {
        let want = pages(&index, r, true);
        assert!(want.len() > 20, "{} pages", want.len());
        // every full-text line counted, exactly, from the first page (more than a session holds)
        let lines = if r.full_text.as_ref().unwrap().position_ranges.is_some() { 7_501 } else { 12_000 };
        assert_eq!(want[0].3, (lines, true));
        assert_eq!(pages(&index, r, false), want);
        // one page asked alone, deep
        for offset in [0usize, 450, 4_950] {
            let mut one = r.clone();
            one.semantic.offset = offset;
            one.semantic.k = 50;
            let open = index.hybrid_search(&one, None, None).unwrap();
            one.whole_full_text = true;
            let reference = index.hybrid_search(&one, None, None).unwrap();
            assert_eq!(open.hits, reference.hits, "offset {offset}");
            assert_eq!((open.total, open.has_more), (reference.total, reference.has_more));
        }
    }
    // Two segments: a per-book update of book 3.
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.delete_book(3).unwrap();
    for i in 0..2000u64 {
        w.add(&LineDoc {
            line_id: 20_000 + i,
            position: 2000 + i,
            book_id: 3,
            text: format!("{}סוף", "שמע ".repeat((1 + i % 3) as usize)),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    assert!(index.searcher().segment_readers().len() >= 2);
    assert_eq!(pages(&index, &plain, false), pages(&index, &plain, true));
}

/// A page's cancel stops only that page: the open full-text search runs on its own token. The
/// first page's token cancelled after it, a cancelled deep page, then the walk on: the same
/// pages as a session never cancelled, to the cap.
#[test]
fn a_cancelled_page_leaves_the_open_search_whole() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> = (0..12_000u64)
        .map(|i| {
            let n = 1 + (i * 13) % 5;
            (1 + i, (2 + i / 2000) << 32 | i, format!("{}{}סוף", "שמע ".repeat(n as usize), "דבר ".repeat((i % 4) as usize)))
        })
        .collect();
    let index = plain_lines(dir.path(), &lines);
    let walk = |session: &mut seforim_engine::HybridSession, from: usize| {
        let mut out = Vec::new();
        for page in from.. {
            let p = index.hybrid_page(session, page * 50, 50, None, None).unwrap();
            out.push((p.hits.iter().map(|h| (h.line_id, h.score.to_bits())).collect::<Vec<_>>(), p.has_more));
            if !p.has_more {
                break;
            }
        }
        out
    };
    let want = walk(&mut seforim_engine::HybridSession::new(positions_request()), 0);
    let mut session = seforim_engine::HybridSession::new(positions_request());
    let first = CancelToken::new();
    let p = index.hybrid_page(&mut session, 0, 50, None, Some(first.clone())).unwrap();
    first.cancel();
    assert_eq!(p.hits.iter().map(|h| (h.line_id, h.score.to_bits())).collect::<Vec<_>>(), want[0].0);
    // a deep page, cancelled
    let deep = CancelToken::new();
    deep.cancel();
    assert!(matches!(index.hybrid_page(&mut session, 4_000, 50, None, Some(deep)), Err(Error::Cancelled)));
    let got = walk(&mut session, 1);
    assert_eq!(got, want[1..]);
}

/// `host_texts`: a session page first asks for the texts of its window's full-text pool only
/// (the window's pool, never the whole list), the page after the texts ranks with them (here:
/// two lines of the same text group under identical-text grouping, which without texts they do
/// not), and a deeper window asks only for the lines it adds. A one-shot search refuses it.
#[test]
fn host_texts_are_asked_for_the_pool_only() {
    let dir = tempfile::tempdir().unwrap();
    // 3,000 lines; lines 0 and 1 the same text (identical once the markup is left out).
    let lines: Vec<(u64, u64, String)> = (0..3000u64)
        .map(|i| {
            let text = match i {
                0 => "שמע שמע שמע מאימתי קורין את שמע בערבית".to_string(),
                1 => "<b>שמע שמע שמע</b> מאימתי קורין את שמע בערבית".to_string(),
                _ => format!("שמע {} סוף", "דבר ".repeat((i % 5) as usize)),
            };
            (1 + i, (2 + i / 1000) << 32 | i, text)
        })
        .collect();
    let index = plain_lines(dir.path(), &lines);
    let text_of = |id: u64| lines[(id - 1) as usize].2.clone();
    let mut r = positions_request();
    r.semantic.grouping = Some(seforim_engine::search::_hybrid::HybridGrouping::IdenticalText);
    r.host_texts = true;
    assert!(index.hybrid_search(&r, None, None).is_err());
    let mut session = seforim_engine::HybridSession::new(r.clone());
    let first = index.hybrid_page(&mut session, 0, 10, None, None).unwrap();
    assert!(first.hits.is_empty());
    // the first window (100 lines) hands 200 full-text lines to the ranking
    assert_eq!(first.need_texts.len(), 200);
    session.add_texts(first.need_texts.iter().map(|&id| (id, text_of(id))));
    let page = index.hybrid_page(&mut session, 0, 10, None, None).unwrap();
    assert!(page.need_texts.is_empty());
    let grouped = page.hits.iter().find(|h| h.line_id == Some(1) || h.line_id == Some(2)).expect("the two lines");
    assert_eq!(grouped.merged_count, 2, "{grouped:?}");
    // without the texts the two lines stay apart
    let mut plain = r.clone();
    plain.host_texts = false;
    let mut apart = seforim_engine::HybridSession::new(plain);
    let page = index.hybrid_page(&mut apart, 0, 10, None, None).unwrap();
    assert!(page.hits.iter().all(|h| h.merged_count == 1));
    // a deep page: only the lines its wider window adds
    let deep = index.hybrid_page(&mut session, 500, 10, None, None).unwrap();
    assert!(!deep.need_texts.is_empty() && deep.need_texts.iter().all(|&id| !first.need_texts.contains(&id)));
    assert!(deep.need_texts.len() <= 1020 - 200, "{}", deep.need_texts.len());
    session.add_texts(deep.need_texts.iter().map(|&id| (id, text_of(id))));
    let deep = index.hybrid_page(&mut session, 500, 10, None, None).unwrap();
    assert!(deep.need_texts.is_empty() && deep.hits.len() == 10);
}

/// The identical-text key without a vector set: letters only (markup, points, spaces and
/// punctuation left out), 0 under 12 letters.
#[test]
fn the_letters_hash_keys_letters_only() {
    use seforim_engine::search::_hybrid::letters_hash;
    let a = letters_hash("שמע שמע שמע מאימתי קורין");
    assert_ne!(a, 0);
    assert_eq!(a, letters_hash("<b>שְׁמַע</b> שמע, שמע: מאימתי  קורין."));
    assert_ne!(a, letters_hash("שמע שמע שמע מאימתי קורא"));
    assert_eq!(letters_hash("שמע ישראל"), 0);
}

/// The ranking beside Otzaria 7.6.2's (dev/otzaria-hybrid-reference): with
/// `SEFORIM_OTZARIA_REFERENCE=<fixture.json>,<queries.json>,<otzaria output.json>` set, the same
/// fixture is indexed here, each query runs as one exact phrase (Otzaria's exact lexical mode)
/// with the host's texts and no vector set, ungrouped and with identical-text grouping, and each
/// list is printed beside Otzaria's lexical-only one (book:line, score). Without the variable the
/// test does nothing.
#[test]
fn the_ranking_beside_otzaria() {
    let Ok(paths) = std::env::var("SEFORIM_OTZARIA_REFERENCE") else { return };
    let paths: Vec<&str> = paths.split(',').collect();
    let fixture: Vec<(u64, String)> = serde_json::from_str(&std::fs::read_to_string(paths[0]).unwrap()).unwrap();
    let queries: Vec<String> = serde_json::from_str(&std::fs::read_to_string(paths[1]).unwrap()).unwrap();
    let otzaria: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths[2]).unwrap()).unwrap();
    let mut at = std::collections::HashMap::<u64, u64>::new();
    let lines: Vec<(u64, u64, String)> = fixture
        .iter()
        .enumerate()
        .map(|(i, (book, text))| {
            let line = at.entry(*book).or_default();
            let place = *line;
            *line += 1;
            (1 + i as u64, book << 32 | (1000 * book + place), text.clone())
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let index = plain_lines(dir.path(), &lines);
    let text_of = |id: u64| lines[(id - 1) as usize].2.clone();
    let (mut same, mut all) = (0, 0);
    let mut otzaria_ranking_differs = Vec::new();
    for otzaria_ranking in [false, true] {
    println!("==== otzaria_ranking: {otzaria_ranking}");
    for q in &queries {
        for (mode, grouping) in [("lexical", "none"), ("lexical", "identical_text"), ("fuzzy", "none"), ("fuzzy", "identical_text")] {
            let full_text = if mode == "fuzzy" {
                let words: Vec<serde_json::Value> = q.split(' ').map(|w| json!({"text": w, "fuzzy_distance": 1})).collect();
                json!({"terms": words})
            } else {
                let words: Vec<serde_json::Value> = q.split(' ').map(|w| json!({"text": w})).collect();
                json!({"terms": words, "max_word_distance": 0, "require_ordered": true})
            };
            let mut r: HybridSearchRequest = serde_json::from_value(json!({
                "full_text": full_text,
                "semantic": {"query": q, "k": 20},
                "host_texts": true,
                "otzaria_ranking": otzaria_ranking,
            }))
            .unwrap();
            if grouping == "identical_text" {
                r.semantic.grouping = Some(seforim_engine::search::_hybrid::HybridGrouping::IdenticalText);
            }
            let mut session = seforim_engine::HybridSession::new(r);
            let mut page = index.hybrid_page(&mut session, 0, 20, None, None).unwrap();
            if !page.need_texts.is_empty() {
                session.add_texts(page.need_texts.iter().map(|&id| (id, text_of(id))));
                page = index.hybrid_page(&mut session, 0, 20, None, None).unwrap();
            }
            let ours: Vec<String> = page
                .hits
                .iter()
                .map(|h| format!("{}:{} x{} {:.4}", h.book_id, h.line_index, h.merged_count, h.score))
                .collect();
            let theirs: Vec<String> = otzaria[q][format!("{mode}/{grouping}")]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| format!("{}:{} x{} {:.4}", h["book"], h["line"], h["merged_count"], h["score"].as_f64().unwrap()))
                .collect();
            let key = |s: &String| s.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let matching = ours.iter().zip(&theirs).filter(|(a, b)| key(a) == key(b)).count();
            if otzaria_ranking {
                same += matching;
                all += ours.len().max(theirs.len());
                // the same lines, groups and fused scores (Otzaria's are f32, printed as f64)
                if ours != theirs {
                    otzaria_ranking_differs.push(format!("{q} / {mode} / {grouping}"));
                }
            }
            println!("== {q} / {mode} / {grouping}: {matching} of {} places the same line", ours.len().max(theirs.len()));
            for i in 0..ours.len().max(theirs.len()) {
                let (a, b) = (ours.get(i).cloned().unwrap_or_default(), theirs.get(i).cloned().unwrap_or_default());
                println!("{}{:>3}  ours {:<24} otzaria {}", if key(&a) == key(&b) { ' ' } else { '*' }, i, a, b);
            }
        }
    }
    }
    println!("== otzaria_ranking, in all: {same} of {all} places the same line");
    assert!(otzaria_ranking_differs.is_empty(), "otzaria_ranking differs from Otzaria on {otzaria_ranking_differs:?}");
}

/// `otzaria_ranking` without a vector set: Otzaria's rank fusion (`1 / (60 + rank)`), the
/// full-text lines in BM25 order with each word counted once per line (a short line holding the
/// word once before a longer one holding it three times), no text bonuses.
#[test]
fn otzaria_ranking_ranks_by_place_with_each_word_once() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> = vec![
        (1, 2 << 32, "שמע שמע שמע אבן בית".to_string()),
        (2, 2 << 32 | 1, "שמע אבן".to_string()),
        (3, 2 << 32 | 2, "גן שמע בית שדה".to_string()),
    ];
    let index = plain_lines(dir.path(), &lines);
    let mut r = positions_request();
    let plain = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(plain.hits[0].line_index, 0, "term frequencies count without the option");
    r.plain_fusion = true;
    let got = index.hybrid_search(&r, None, None).unwrap();
    let order: Vec<u64> = got.hits.iter().map(|h| h.line_index).collect();
    assert_eq!(order, vec![1, 2, 0]);
    for (rank, h) in got.hits.iter().enumerate() {
        assert_eq!(h.score, 1.0 / (60.0 + rank as f32 + 1.0), "{h:?}");
    }
    // an explicit ranking still wins
    r.semantic.ranking = Some(seforim_engine::search::_hybrid::RankingProfile::from_profile(
        seforim_engine::search::_hybrid::SearchProfile::Balanced,
    ));
    assert_ne!(index.hybrid_search(&r, None, None).unwrap().hits[0].score, got.hits[0].score);
}

/// `foundational_books`: a full-text line of a foundational book gets the ranking's foundational
/// bonus (Otzaria 7.6.2's 0.002 under `plain_fusion`), once; other lines none.
#[test]
fn foundational_books_get_the_foundational_bonus() {
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> = vec![
        (1, 1 << 32, "שמע שמע שמע אבן בית".to_string()),
        (2, 2 << 32, "שמע אבן".to_string()),
        (3, 3 << 32, "גן שמע בית שדה".to_string()),
    ];
    let index = plain_lines(dir.path(), &lines);
    let mut r = positions_request();
    r.plain_fusion = true;
    let plain = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(plain.hits.iter().map(|h| h.book_id).collect::<Vec<_>>(), [2, 3, 1]);
    // book 1's line, last by rank, is a foundational book's: 1 / 63 + 0.002 ranks it first
    r.foundational_books = vec![1];
    let got = index.hybrid_search(&r, None, None).unwrap();
    assert_eq!(got.hits.iter().map(|h| h.book_id).collect::<Vec<_>>(), [1, 2, 3]);
    let first = &got.hits[0];
    assert!((first.score - (1.0 / 63.0 + 0.002)).abs() < 1e-6, "{first:?}");
    assert_eq!(got.hits[1].score, plain.hits[0].score);
    assert_eq!(got.hits[2].score, plain.hits[1].score);
    // the wire name
    let wire: HybridSearchRequest = serde_json::from_value(json!({
        "semantic": {"query": "x"},
        "foundational_books": [4, 5],
    }))
    .unwrap();
    assert_eq!(wire.foundational_books, [4, 5]);
}

/// `host_texts` asks for texts only when the ranking resolved reads them: the default preset
/// (Balanced) and Otzaria's ranking have no phrase / rare-word bonus, so a session pages with no
/// texts; the Best preset, or an explicit `semantic.ranking` with a bonus (it wins over
/// `plain_fusion`), asks for the pool's texts first.
#[test]
fn host_texts_only_when_the_ranking_reads_them() {
    use seforim_engine::search::_hybrid::{plain_fusion_profile, RankingProfile, SearchProfile};
    let dir = tempfile::tempdir().unwrap();
    let lines: Vec<(u64, u64, String)> = (0..300u64).map(|i| (1 + i, 2 << 32 | i, format!("שמע {i}"))).collect();
    let index = plain_lines(dir.path(), &lines);
    let mut r = positions_request();
    r.host_texts = true;
    let first = |r: &HybridSearchRequest| {
        let mut session = seforim_engine::HybridSession::new(r.clone());
        index.hybrid_page(&mut session, 0, 10, None, None).unwrap()
    };
    let page = first(&r);
    assert!(page.need_texts.is_empty() && page.hits.len() == 10, "{:?}", page.need_texts.len());
    r.plain_fusion = true;
    assert!(first(&r).need_texts.is_empty());
    r.semantic.ranking = Some(RankingProfile { phrase_match_bonus: 0.1, ..plain_fusion_profile() });
    assert_eq!(first(&r).need_texts.len(), 200);
    r.semantic.ranking = None;
    r.plain_fusion = false;
    r.semantic.profile = Some(SearchProfile::Best);
    assert_eq!(first(&r).need_texts.len(), 200);
}

/// A full-text-only search in books order with no grouping is the regular search in that order:
/// the books `book_order` lists, then the rest by book id, each book's lines in order; no
/// 10,000-line cap (offsets and `has_more` go past it, `has_more` exact at the end), no scores, no
/// texts asked for. Both ways: a book order that is the catalog order (streamed in catalog order)
/// and one that is not (a generation order of one book per generation). A short list gives the
/// lines (and order) of the fused list without a vector set.
#[test]
fn a_lexical_books_order_is_the_plain_search() {
    let dir = tempfile::tempdir().unwrap();
    // catalog: book 5 (positions 0..5000), book 3 (5000..10000), book 9 (10000..12500); every
    // tenth line of book 3 does not match
    let mut lines: Vec<(u64, u64, String)> = Vec::new();
    for (book, from, to) in [(5u64, 0u64, 5000u64), (3, 5000, 10_000), (9, 10_000, 12_500)] {
        for p in from..to {
            let text = if book == 3 && p % 10 == 0 { format!("אחר {p}") } else { format!("שמע {p}") };
            lines.push((1 + p, book << 32 | p, text));
        }
    }
    let index = plain_lines(dir.path(), &lines);
    let start = |book: u64| match book {
        5 => 0,
        3 => 5000,
        _ => 10_000,
    };
    let expected = |books: &[u64]| -> Vec<(u64, u64)> {
        lines
            .iter()
            .filter(|(_, _, t)| t.starts_with("שמע"))
            .map(|(_, bp, _)| (bp >> 32, (bp & 0xffff_ffff) - start(bp >> 32)))
            .fold(std::collections::BTreeMap::<usize, Vec<(u64, u64)>>::new(), |mut m, key| {
                m.entry(books.iter().position(|&b| b == key.0).unwrap()).or_default().push(key);
                m
            })
            .into_values()
            .flatten()
            .collect()
    };
    let keys = |r: &seforim_engine::HybridSearchResult| -> Vec<(u64, u64)> {
        r.hits.iter().map(|h| (h.book_id, h.line_index)).collect()
    };
    // [5, 3, 9]: the catalog order; [9] then 3, 5 by id: not
    for (book_order, order) in [(vec![5u64, 3, 9], vec![5u64, 3, 9]), (vec![9], vec![9, 3, 5])] {
        let all = expected(&order);
        assert_eq!(all.len(), 12_000);
        let mut r = positions_request();
        r.semantic.mode = HybridMode::Lexical;
        r.order = seforim_engine::HybridOrder::Books;
        r.book_order = book_order.clone();
        r.host_texts = true;
        let mut session = seforim_engine::HybridSession::new(r.clone());
        let first = index.hybrid_page(&mut session, 0, 20, None, None).unwrap();
        assert!(first.need_texts.is_empty());
        assert_eq!(keys(&first), all[..20], "{book_order:?}");
        assert!(first.has_more && !first.truncated && first.mode == HybridMode::Lexical);
        assert!(first.hits.iter().all(|h| h.score == 0.0 && h.lexical_score.is_none() && h.source == HitSource::Lexical));
        let past_cap = index.hybrid_page(&mut session, 10_000, 50, None, None).unwrap();
        assert_eq!(keys(&past_cap), all[10_000..10_050]);
        assert!(past_cap.has_more);
        let end = index.hybrid_page(&mut session, 11_980, 20, None, None).unwrap();
        assert_eq!(keys(&end), all[11_980..]);
        assert!(!end.has_more && end.fulltext_total_exact && end.total == 12_000 && end.fulltext_total == 12_000);
        let short = index.hybrid_page(&mut session, 11_990, 20, None, None).unwrap();
        assert_eq!(short.hits.len(), 10);
        assert!(!short.has_more);
        // a one-shot search the same, past the cap too
        r.host_texts = false;
        r.semantic.offset = 10_500;
        r.semantic.k = 30;
        let one = index.hybrid_search(&r, None, None).unwrap();
        assert_eq!(keys(&one), all[10_500..10_530]);
        assert!(one.has_more);
    }
    // a short list: the fused list without a vector set (hybrid mode, the lexical fallback) has
    // the same lines in the same order
    let dir = tempfile::tempdir().unwrap();
    let short: Vec<(u64, u64, String)> = lines.iter().filter(|(_, bp, _)| (bp & 0xffff_ffff) % 1000 < 3).cloned().collect();
    let small = plain_lines(dir.path(), &short);
    let mut r = positions_request();
    r.order = seforim_engine::HybridOrder::Books;
    r.book_order = vec![9];
    r.semantic.k = 100;
    let fused = small.hybrid_search(&r, None, None).unwrap();
    r.semantic.mode = HybridMode::Lexical;
    let plain = small.hybrid_search(&r, None, None).unwrap();
    assert!(!fused.hits.is_empty());
    assert_eq!(keys(&plain), keys(&fused));
    assert_eq!(
        plain.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
        fused.hits.iter().map(|h| h.line_id).collect::<Vec<_>>()
    );
}

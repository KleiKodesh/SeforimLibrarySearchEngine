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

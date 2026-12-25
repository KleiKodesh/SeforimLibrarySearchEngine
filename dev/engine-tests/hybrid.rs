//! Hybrid search end to end: the full-text search on a line index of the semantic test
//! library's lines and the semantic search on its installed set (mock embedding), ranked as
//! one list. Needs `SEFORIM_SEMANTIC_TEST_LIBRARY` (the JSON `semantic-test-library <dir>`
//! prints) and a `semantic-test` build: `cargo test -p engine-tests --no-default-features
//! --features semantic-test --test hybrid`. Books 2 and 3 only (book 1's text holds a
//! Divine Name).

use seforim_engine::index::schema::sample_line_spec;
use seforim_engine::search::_hybrid::{HitSource, HybridMode};
use seforim_engine::{CancelToken, Error, HybridSearchRequest, LineDoc, LineIndex};
use serde_json::json;

struct Library {
    vectors: String,
    lines: Vec<(u64, u64, String)>,
}

fn library() -> Library {
    let path = std::env::var("SEFORIM_SEMANTIC_TEST_LIBRARY")
        .expect("SEFORIM_SEMANTIC_TEST_LIBRARY: the JSON dev/semantic-test-library prints");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut next = std::collections::HashMap::<u64, u64>::new();
    let lines = v["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let book = l[0].as_u64().unwrap();
            let at = next.entry(book).or_default();
            let line = *at;
            *at += 1;
            (book, line, l[1].as_str().unwrap().to_string())
        })
        .filter(|(book, _, _)| *book != 1)
        .collect();
    Library {
        vectors: v["vectors_dir"].as_str().unwrap().into(),
        lines,
    }
}

/// A line index of `lines` in their order, positions dense from 1000: the line's index in its
/// book is read from its position (no line-index column).
fn index(dir: &std::path::Path, lines: &[(u64, u64, String)]) -> LineIndex {
    index_of_sections(dir, lines, |_, _| None)
}

/// [`index`] with each `(book, line)`'s section (its scope key; None: a section of its own).
fn index_of_sections(
    dir: &std::path::Path,
    lines: &[(u64, u64, String)],
    section: impl Fn(u64, u64) -> Option<u64>,
) -> LineIndex {
    let index = LineIndex::create(dir, &sample_line_spec(true, false)).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, (book, line, text)) in lines.iter().enumerate() {
        let id = 1000 + i as u64;
        w.add(&LineDoc {
            line_id: id,
            position: id,
            book_id: *book,
            text: text.clone(),
            scope_key: section(*book, *line),
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    index
}

#[test]
fn full_text_and_semantic_hits_ranked_as_one_list() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib
        .lines
        .iter()
        .find(|(b, l, _)| (*b, *l) == (2, 0))
        .unwrap()
        .2;
    let request = |extra: serde_json::Value| -> HybridSearchRequest {
        let mut r = json!({
            "full_text": {"terms": [{"text": "קורין"}], "books": [2, 3]},
            "semantic": {"query": query, "k": 20},
        });
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        serde_json::from_value(r).unwrap()
    };

    let result = index
        .hybrid_search(&request(json!({})), Some(&engine), None)
        .unwrap();
    assert!(result.semantic_available, "{:?}", result.fallback_reason);
    assert_eq!(result.mode, HybridMode::Hybrid);
    assert!(result.generation > 0);
    assert_eq!(result.fulltext_total, 1);
    let first = &result.hits[0];
    assert_eq!(
        (first.book_id, first.line_index, first.source),
        (2, 0, HitSource::Both)
    );
    assert!(
        first.line_id.is_some() && first.lexical_score.is_some() && first.semantic_score.is_some()
    );
    assert!(first.window.is_some());
    assert!(result
        .hits
        .iter()
        .skip(1)
        .all(|h| h.source == HitSource::Semantic && h.line_id.is_none()));
    assert!(result.hits.iter().all(|h| h.book_id == 2 || h.book_id == 3));

    // Votes move the semantic side's query: the marked line comes first.
    let marked = lib
        .lines
        .iter()
        .find(|(b, l, _)| (*b, *l) == (3, 150))
        .unwrap();
    let voted = index
        .hybrid_search(
            &request(
                json!({"semantic": {"query": query, "k": 20, "mode": "semantic",
                "votes": [{"text": marked.2, "relevant": true}]}}),
            ),
            Some(&engine),
            None,
        )
        .unwrap();
    assert_eq!((voted.hits[0].book_id, voted.hits[0].line_index), (3, 150));

    // Lexical only ignores the set.
    let lexical = index
        .hybrid_search(
            &request(json!({"semantic": {"query": query, "k": 20, "mode": "lexical"}})),
            Some(&engine),
            None,
        )
        .unwrap();
    assert_eq!(lexical.hits.len(), 1);
    assert_eq!(lexical.hits[0].source, HitSource::Lexical);

    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(
        index.hybrid_search(&request(json!({})), Some(&engine), Some(token)),
        Err(Error::Cancelled)
    ));
}

/// The full-text side's position filters and sources hold for the semantic side's lines too.
#[test]
fn the_semantic_lines_pass_the_full_text_filters() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let library_index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib
        .lines
        .iter()
        .find(|(b, l, _)| (*b, *l) == (2, 0))
        .unwrap()
        .2;
    // Book 3's lines 0..=9, but line 5 already held by the caller (positions: 1000 + the line's
    // place in the library, book 2 first).
    let start = 1000 + lib.lines.iter().position(|(b, _, _)| *b == 3).unwrap() as u64;
    let held = start + 5;
    let mut skip = vec![0u8; (held >> 3) as usize + 1];
    skip[(held >> 3) as usize] |= 1 << (held & 7);
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "position_ranges": [[start, start + 9]]},
        "semantic": {"query": query, "k": 20, "mode": "hybrid"},
    }))
    .unwrap();
    let mut request = request;
    if let Some(ft) = request.full_text.as_mut() {
        ft.skip_positions = Some(seforim_engine::search::searcher::PositionSet(
            std::sync::Arc::new(skip),
        ));
    }
    let result = library_index
        .hybrid_search(&request, Some(&engine), None)
        .unwrap();
    assert!(result.semantic_available, "{:?}", result.fallback_reason);
    assert_eq!(result.hits.len(), 9, "the ten lines less the one held");
    assert!(
        result
            .hits
            .iter()
            .all(|h| h.book_id == 3 && h.line_index < 10 && h.line_index != 5),
        "{:?}",
        result
            .hits
            .iter()
            .map(|h| (h.book_id, h.line_index))
            .collect::<Vec<_>>()
    );
    // A search of the attached indexes alone: the semantic set holds none of their lines.
    let peer_dir = tempfile::tempdir().unwrap();
    let peer = index(peer_dir.path(), &[(7, 0, lib.lines[0].2.clone())]);
    peer.reload().unwrap();
    library_index
        .attach_peers(vec![std::sync::Arc::new(peer)])
        .unwrap();
    let peers: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "sources": "user"},
        "semantic": {"query": query, "k": 20},
    }))
    .unwrap();
    let result = library_index
        .hybrid_search(&peers, Some(&engine), None)
        .unwrap();
    assert_eq!(
        result
            .hits
            .iter()
            .map(|h| (h.book_id, h.source))
            .collect::<Vec<_>>(),
        [(7, HitSource::Lexical)]
    );
}

/// Under grouping the filters hold for the grouped lines too; a lead that fails them gives its
/// place to its first grouped line that passes (with that line's own source and scores). The
/// semantic side's lines group by the index's sections: here lines 3, 103, 130 and 173 of book 3
/// are one, and the others go by tens.
#[test]
fn the_filters_hold_for_grouped_lines() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let section = |book: u64, line: u64| match (book, line) {
        (3, 3 | 103 | 130 | 173) => 5000,
        _ => 6000 + book * 100 + line / 10,
    };
    let library_index = index_of_sections(dir.path(), &lib.lines, |b, l| Some(section(b, l)));
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (3, 3)).unwrap().2;
    // Book 3's lines 100..=199, line 103 held by the caller.
    let start = 1000 + lib.lines.iter().position(|(b, _, _)| *b == 3).unwrap() as u64;
    let held = start + 103;
    let mut skip = vec![0u8; (held >> 3) as usize + 1];
    skip[(held >> 3) as usize] |= 1 << (held & 7);
    let mut request: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "books": [2, 3],
                      "position_ranges": [[start + 100, start + 199]]},
        "semantic": {"query": query, "k": 50, "grouping": "same_section"},
    }))
    .unwrap();
    request.full_text.as_mut().unwrap().skip_positions =
        Some(seforim_engine::search::searcher::PositionSet(std::sync::Arc::new(skip)));
    let result = library_index.hybrid_search(&request, Some(&engine), None).unwrap();
    let mut seen = std::collections::HashSet::new();
    for h in &result.hits {
        for (b, l) in std::iter::once((h.book_id, h.line_index))
            .chain(h.merged.iter().map(|m| (m.book_id, m.line_index)))
        {
            assert!(b == 3 && (100..200).contains(&l) && l != 103, "{:?}", (b, l));
            assert!(seen.insert((b, l)), "repeated {:?}", (b, l));
            assert_eq!(section(b, l), section(h.book_id, h.line_index), "({b}, {l}) under {h:?}");
        }
        assert_eq!(h.merged_count as usize, h.merged.len() + 1);
    }
    // Line 3's group (103, 173, 130) is led by its first line in range.
    assert!(seen.contains(&(3, 173)) && seen.contains(&(3, 130)), "{seen:?}");
    let promoted = result.hits.iter().find(|h| h.line_index == 173).unwrap();
    // Found by the semantic side alone: its own vector score and window, no line id.
    assert_eq!((promoted.source, promoted.line_id), (HitSource::Semantic, None));
    assert!(promoted.semantic_score.is_some() && promoted.window.is_some(), "{promoted:?}");
    assert_eq!(promoted.merged.iter().map(|m| m.line_index).collect::<Vec<_>>(), [130]);
}

/// The semantic side's lines take their section and text hash from the columns the host names
/// (issue #55 items 147 and 149), found by the host's line index column too: here the positions
/// run against the line order, so nothing but the column finds a line.
#[test]
fn a_semantic_line_reads_the_named_columns() {
    use seforim_engine::index::schema::{FieldSpec, FieldType};
    use seforim_engine::ExtraValue;
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let mut spec = sample_line_spec(true, false);
    for name in ["line_index", "section", "text_hash"] {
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
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let field = |name: &str| index.field(name).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, (book, line, text)) in lib.lines.iter().rev().enumerate() {
        let id = 1000 + i as u64;
        w.add(&LineDoc {
            line_id: id,
            position: id,
            book_id: *book,
            text: text.clone(),
            scope_key: None,
            no_cross: false,
            extra: vec![
                (field("line_index"), ExtraValue::U64s(vec![*line])),
                (field("section"), ExtraValue::U64s(vec![1 + line / 100])),
                (field("text_hash"), ExtraValue::U64s(vec![1 + line % 3])),
            ],
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (3, 3)).unwrap().2;
    let groups = |grouping: &str| {
        let request: HybridSearchRequest = serde_json::from_value(json!({
            "semantic": {"query": query, "k": 50, "mode": "semantic", "books": [3], "grouping": grouping},
            "columns": {"line_index": "line_index", "section": "section", "line_hash": "text_hash"},
        }))
        .unwrap();
        index.hybrid_search(&request, Some(&engine), None).unwrap()
    };
    let by_section = groups("same_section");
    assert_eq!(by_section.group_count, Some(2), "{:?}", by_section.hits);
    let by_text = groups("identical_text");
    assert_eq!(by_text.group_count, Some(3), "{:?}", by_text.hits);
    let keys: [fn(u64) -> u64; 2] = [|l| l / 100, |l| l % 3];
    for (result, key) in [by_section, by_text].iter().zip(keys) {
        for h in &result.hits {
            assert!(!h.merged.is_empty());
            assert!(h.merged.iter().all(|m| key(m.line_index) == key(h.line_index)), "{h:?}");
        }
    }
}

/// The section bonus goes to the lines of one section only (issue #55 item 148): each line of a
/// section with another line in the list gains it, a line alone in its section does not.
#[test]
fn the_section_bonus_goes_to_shared_sections() {
    use seforim_engine::search::_hybrid::{RankingProfile, SearchProfile};
    let lib = library();
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    // book 3: its lines under 150 are one section, each other line its own
    let index = index_of_sections(dir.path(), &lib.lines, |b, l| (b == 3 && l < 150).then_some(5000));
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (3, 3)).unwrap().2;
    let scores = |bonus: f32| {
        let mut request: HybridSearchRequest = serde_json::from_value(json!({
            "semantic": {"query": query, "k": 200, "mode": "semantic", "books": [3]},
        }))
        .unwrap();
        request.semantic.ranking = Some(RankingProfile {
            section_coverage_bonus: bonus,
            ..RankingProfile::from_profile(SearchProfile::Balanced)
        });
        let result = index.hybrid_search(&request, Some(&engine), None).unwrap();
        result.hits.iter().map(|h| (h.line_index, h.score)).collect::<std::collections::HashMap<_, _>>()
    };
    let (without, with) = (scores(0.0), scores(0.5));
    let mut gained = [0, 0];
    for (line, score) in &with {
        let gain = score - without[line];
        assert!((gain - if *line < 150 { 0.5 } else { 0.0 }).abs() < 1e-4, "line {line}: {gain}");
        gained[usize::from(*line < 150)] += 1;
    }
    assert!(gained[0] > 0 && gained[1] > 1, "{gained:?}");
}

/// A session's windows share the semantic side's scans (issue #55 items 21 and 119): the first
/// window has its own, so the first page and its `total` are a one-window search's, and the
/// windows after it share one; new votes scan again.
#[test]
fn a_session_scans_once_for_the_windows_after_its_first() {
    use seforim_semantic::resolver::{
        BookSet, CandidateResolver, ResolveError, ResolvedLine, SearchFilters, SelectedSlot, SlotRef, VectorHit,
    };
    use seforim_semantic::CancellationToken;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    struct Counting(Arc<dyn CandidateResolver>, Arc<AtomicUsize>);
    impl CandidateResolver for Counting {
        fn generation(&self) -> u64 {
            self.0.generation()
        }
        fn selected_slots(
            &self,
            filters: Option<&SearchFilters>,
            generation: u64,
            cancel: &CancellationToken,
        ) -> Result<Option<Vec<SelectedSlot>>, ResolveError> {
            self.0.selected_slots(filters, generation, cancel)
        }
        fn admissible_books(&self, filters: Option<&SearchFilters>) -> Result<Option<BookSet>, ResolveError> {
            self.0.admissible_books(filters)
        }
        fn resolve(
            &self,
            hits: &[VectorHit],
            filters: Option<&SearchFilters>,
            cancel: &CancellationToken,
        ) -> Result<Vec<ResolvedLine>, ResolveError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.resolve(hits, filters, cancel)
        }
        fn unreached(
            &self,
            filters: Option<&SearchFilters>,
            generation: u64,
            cancel: &CancellationToken,
        ) -> Result<Vec<SlotRef>, ResolveError> {
            self.0.unreached(filters, generation, cancel)
        }
    }

    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    engine.set_resolver(Some(Arc::new(move |inner: Arc<dyn CandidateResolver>| {
        Arc::new(Counting(inner, counted.clone())) as Arc<dyn CandidateResolver>
    })));
    let scans = || count.swap(0, Ordering::SeqCst);
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (3, 150)).unwrap().2;
    let request = |k: usize| -> HybridSearchRequest {
        serde_json::from_value(json!({
            "semantic": {"query": query, "mode": "semantic", "k": k, "books": [2, 3]},
        }))
        .unwrap()
    };
    // the first window of a session is 100 lines
    let one_window = index.hybrid_search(&request(100), Some(&engine), None).unwrap();
    let one = scans();
    assert!(one > 0);

    let mut session = seforim_engine::HybridSession::new(request(10));
    let first = index.hybrid_page(&mut session, 0, 10, Some(&engine), None).unwrap();
    assert_eq!(scans(), one);
    assert_eq!(first.total, one_window.total);
    assert_eq!(first.hits, one_window.hits[..10]);
    let (mut lines, mut more) = (first.hits, first.has_more);
    while more {
        let page = index.hybrid_page(&mut session, lines.len(), 10, Some(&engine), None).unwrap();
        lines.extend(page.hits);
        more = page.has_more;
    }
    assert!(lines.len() > 200, "past the second window: {}", lines.len());
    assert_eq!(scans(), one, "every wider window from one scan");
    let places: std::collections::HashSet<_> = lines.iter().map(|h| (h.book_id, h.line_index)).collect();
    assert_eq!(places.len(), lines.len(), "no line twice");

    // new votes: another query vector
    let mut voted = seforim_engine::HybridSession::new(request(10));
    index.hybrid_page(&mut voted, 0, 10, Some(&engine), None).unwrap();
    scans();
    voted.set_votes(vec![seforim_engine::search::_hybrid::Vote { text: query.clone(), relevant: true }]);
    index.hybrid_page(&mut voted, 10, 10, Some(&engine), None).unwrap();
    assert_eq!(scans(), one);

    // a one-shot search that widens for its filter shares its scans too
    let start = 1000 + lib.lines.iter().position(|(b, _, _)| *b == 3).unwrap() as u64;
    let narrow: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "\u{05E7}\u{05D5}\u{05E8}\u{05D9}\u{05DF}"}],
                      "position_ranges": [[start + 40, start + 49]]},
        "semantic": {"query": query, "mode": "semantic", "k": 1},
    }))
    .unwrap();
    let page = index.hybrid_search(&narrow, Some(&engine), None).unwrap();
    assert!(page.hits.iter().all(|h| (40..50).contains(&h.line_index)), "{:?}", page.hits);
    assert_eq!(page.hits.len(), 1);
    assert!(scans() <= 4 * one);
    engine.set_resolver(None);
}

/// The semantic side skipped is not the semantic side unavailable (issue #55 item 224).
#[test]
fn a_skipped_semantic_side_is_not_an_unavailable_one() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let word = lib.lines.iter().find(|(b, l, _)| (*b, *l) == (2, 0)).unwrap().2.split(' ').nth(1).unwrap();
    let state = |query: String, mode: &str, engine: Option<&seforim_semantic::Engine>| {
        let request: HybridSearchRequest = serde_json::from_value(json!({
            "full_text": {"terms": [{"text": word}], "books": [2, 3]},
            "semantic": {"query": query, "mode": mode},
        }))
        .unwrap();
        let r = index.hybrid_search(&request, engine, None).unwrap();
        (r.semantic_available, r.semantic_skipped, r.fallback_reason.is_some())
    };
    assert_eq!(state(word.into(), "hybrid", Some(&engine)), (true, false, false));
    assert_eq!(state(word.into(), "lexical", Some(&engine)), (false, true, false));
    // a quoted phrase gives the semantic side no weight
    assert_eq!(state(format!("\"{word} {word}\""), "hybrid", Some(&engine)), (false, true, false));
    assert_eq!(state(word.into(), "hybrid", None), (false, false, true));
}

/// A session under a filter that most of the first window fails: it widens until every line in
/// range was shown (a window that adds no line in range does not end it early).
#[test]
fn a_filtered_session_walks_to_the_end() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let library_index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (2, 0)).unwrap().2;
    let start = 1000 + lib.lines.iter().position(|(b, _, _)| *b == 3).unwrap() as u64;
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "position_ranges": [[start + 190, start + 199]]},
        "semantic": {"query": query, "mode": "semantic"},
    }))
    .unwrap();
    let mut session = seforim_engine::HybridSession::new(request);
    let mut seen = std::collections::HashSet::new();
    let mut offset = 0;
    loop {
        let page = library_index.hybrid_page(&mut session, offset, 3, Some(&engine), None).unwrap();
        for h in &page.hits {
            assert!(h.book_id == 3 && (190..200).contains(&h.line_index), "{h:?}");
            assert!(seen.insert(h.line_index));
        }
        offset += page.hits.len();
        if !page.has_more {
            break;
        }
        assert!(offset < 100, "endless pages");
    }
    assert_eq!(seen.len(), 10, "{seen:?}");
}

/// A semantic-only search the semantic side can serve no line of (ranges before the library's
/// first position, or the attached indexes alone) ends empty and says why; it never turns into a
/// full-text search.
#[test]
fn a_semantic_search_with_no_library_line_ends_empty() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let library_index = index(dir.path(), &lib.lines);
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib.lines[0].2;
    let ranges: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "position_ranges": [[0, 10]]},
        "semantic": {"query": query, "mode": "semantic"},
    }))
    .unwrap();
    let r = library_index.hybrid_search(&ranges, Some(&engine), None).unwrap();
    assert!(r.hits.is_empty() && !r.has_more, "{:?}", r.hits);
    assert_eq!(r.mode, HybridMode::Semantic);
    assert!(r.fallback_reason.as_deref().is_some_and(|w| w.contains("no semantic lines")), "{:?}", r.fallback_reason);

    // Ranges that cover library books, but none of the books asked for.
    let book_three = 1000 + lib.lines.iter().position(|l| l.0 == 3).unwrap() as u64;
    let elsewhere: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "position_ranges": [[book_three, book_three + 5]], "books": [2]},
        "semantic": {"query": query, "mode": "semantic"},
    }))
    .unwrap();
    let r = library_index.hybrid_search(&elsewhere, Some(&engine), None).unwrap();
    assert!(r.hits.is_empty(), "{:?}", r.hits);
    assert!(
        r.fallback_reason.as_deref().is_some_and(|w| w.contains("none of the books asked for")),
        "{:?}",
        r.fallback_reason
    );

    let peer_dir = tempfile::tempdir().unwrap();
    let peer = index(peer_dir.path(), &[(7, 0, lib.lines[0].2.clone())]);
    peer.reload().unwrap();
    library_index.attach_peers(vec![std::sync::Arc::new(peer)]).unwrap();
    let peers: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}], "sources": "user"},
        "semantic": {"query": query, "mode": "semantic"},
    }))
    .unwrap();
    let r = library_index.hybrid_search(&peers, Some(&engine), None).unwrap();
    assert!(r.hits.is_empty(), "{:?}", r.hits);
    assert_eq!(r.mode, HybridMode::Semantic);
}

/// The full-text side reads the view taken when the search started: a line deleted (and the index
/// reloaded) while the search runs is still found, at the same line index; the next search does
/// not find it. A peer attached while the search runs fails it ("search again").
#[test]
fn the_full_text_side_reads_one_view() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let library_index = std::sync::Arc::new(index(dir.path(), &lib.lines));
    library_index.reload().unwrap();
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "full_text": {"terms": [{"text": "קורין"}]},
        "semantic": {"query": "קורין"},
    }))
    .unwrap();
    let before = library_index.hybrid_search(&request, None, None).unwrap();
    assert!(!before.hits.is_empty());
    // The first line found: deleting it moves the line indexes after it in a new view.
    let gone = before.hits.iter().filter_map(|h| h.line_id).min().unwrap();
    let key = |r: &seforim_engine::HybridSearchResult| -> Vec<(u64, u64, Option<u64>)> {
        let mut k: Vec<_> = r.hits.iter().map(|h| (h.book_id, h.line_index, h.line_id)).collect();
        k.sort_unstable();
        k
    };
    let writer_index = library_index.clone();
    seforim_engine::search::_hybrid::set_full_text_hook(Some(Box::new(move || {
        let mut w = writer_index.writer(50_000_000, 1).unwrap();
        w.delete(gone);
        w.commit(None).unwrap();
        drop(w);
        writer_index.reload().unwrap();
    })));
    let during = library_index.hybrid_search(&request, None, None);
    seforim_engine::search::_hybrid::set_full_text_hook(None);
    assert_eq!(key(&during.unwrap()), key(&before));
    let after = library_index.hybrid_search(&request, None, None).unwrap();
    assert!(after.hits.iter().all(|h| h.line_id != Some(gone)));

    let peer_dir = tempfile::tempdir().unwrap();
    let peer = std::sync::Arc::new(index(peer_dir.path(), &[(7, 0, lib.lines[0].2.clone())]));
    peer.reload().unwrap();
    let attaching = library_index.clone();
    seforim_engine::search::_hybrid::set_full_text_hook(Some(Box::new(move || {
        attaching.attach_peers(vec![peer.clone()]).unwrap();
    })));
    let attached = library_index.hybrid_search(&request, None, None);
    seforim_engine::search::_hybrid::set_full_text_hook(None);
    let e = attached.unwrap_err();
    assert!(e.to_string().contains("search again"), "{e}");
}

/// With a vector set open a full-text line's identical-text key is the semantic side's own (the
/// key of the line's first embedded window, as the key file holds it), so a line either side
/// finds groups with its copies the same way; a line the set holds no window of has none.
#[test]
fn a_full_text_line_is_keyed_as_the_semantic_side_keys_it() {
    let lib = library();
    let engine =
        seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let version = engine.library_version().unwrap();
    let keys = line_keys::KeyFile::open(&line_keys::key_file_path(std::path::Path::new(&lib.vectors), version)).unwrap();
    let places: Vec<(u64, u64)> = lib.lines.iter().map(|(b, l, _)| (*b, *l)).take(40).collect();
    let got = engine.line_hashes(&places);
    for (&(book, line), h) in places.iter().zip(&got) {
        let want = keys.find(book as i64).and_then(|b| keys.block(b).first_key(line as usize));
        assert_eq!(*h, want, "book {book} line {line}");
    }
    assert!(got.iter().any(Option::is_some));
    assert_eq!(engine.line_hashes(&[(2, 1_000_000), (999_999, 0)]), [None, None]);
}

/// `se_sss_relocate`'s capability (`semantic_lines`): a set line lands on the current library's
/// line with its first window's key, at its own index when unchanged, at its new index after
/// lines were inserted before it, nowhere when its text changed.
#[test]
fn set_lines_relocate_into_a_moved_library() {
    use seforim_engine::semantic_lines::{first_window_keys, relocate};
    let lib = library();
    let engine = seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    // the book with the most lines
    let mut sizes = std::collections::HashMap::<u64, usize>::new();
    for (b, _, _) in &lib.lines {
        *sizes.entry(*b).or_default() += 1;
    }
    let id = *sizes.iter().max_by_key(|(b, n)| (**n, **b)).unwrap().0;
    let book: Vec<(u64, String)> = lib
        .lines
        .iter()
        .filter(|(b, _, _)| *b == id)
        .map(|(_, l, t)| (*l, t.clone()))
        .collect();
    let lines: Vec<u64> = book.iter().map(|(l, _)| *l).collect();
    let places: Vec<(u64, u64)> = lines.iter().map(|&l| (id, l)).collect();
    let set_keys = engine.line_hashes(&places);
    assert!(rows_ok(&lines), "book {id} has {} lines", lines.len());
    assert!(set_keys.iter().all(Option::is_some), "the set keys every line of book {id}: {set_keys:?}");
    let rows: Vec<String> = book.iter().map(|(_, t)| t.clone()).collect();
    fn rows_ok(lines: &[u64]) -> bool {
        lines.len() >= 6
    }

    // the library the set was built for: every keyed line stays where it is
    let same = relocate(&lines, &set_keys, &first_window_keys(&rows, &[]).unwrap());
    for ((&line, key), at) in lines.iter().zip(&set_keys).zip(&same) {
        assert_eq!(*at, key.map(|_| line), "line {line}");
    }

    // two lines inserted at the start and the third line rewritten: every other keyed line
    // moves by two, the rewritten one is found nowhere
    let mut moved = vec!["שורה חדשה בראש הספר ובה מילים רבות".to_string(), "ועוד שורה חדשה אחריה ובה מילים".to_string()];
    moved.extend(rows.iter().cloned());
    moved[2 + 2] = "שורה שנכתבה מחדש ואין בה דבר מן הישנה".to_string();
    let got = relocate(&lines, &set_keys, &first_window_keys(&moved, &[]).unwrap());
    for ((&line, key), at) in lines.iter().zip(&set_keys).zip(&got) {
        let want = match key {
            None => None,
            Some(_) if line == 2 => None,
            Some(_) => Some(line + 2),
        };
        assert_eq!(*at, want, "line {line}");
    }
}

/// `relocate_lines` (an option, off by default): book 3 of the library has two lines inserted at
/// its start and its tenth line rewritten since the set was built. Off, the semantic lines keep
/// the set's numbering (unchanged behaviour); on, a page first asks for the rows of the books its
/// hits name, then every set line of book 3 is at its new place (two on), the rewritten one is in
/// no hit, book 2's lines are where they were, and no line is anywhere else.
#[test]
fn relocated_lines_land_at_their_new_place() {
    let lib = library();
    let engine = seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let rewritten = 10u64;
    let mut moved: Vec<(u64, u64, String)> = Vec::new();
    for (b, l, t) in &lib.lines {
        if *b == 3 && *l == 0 {
            moved.push((3, 0, "שורה חדשה בראש הספר ובה מילים רבות".into()));
            moved.push((3, 0, "ועוד שורה חדשה אחריה ובה מילים".into()));
        }
        let text = if (*b, *l) == (3, rewritten) { "שורה שנכתבה מחדש ואין בה דבר מן הישנה".into() } else { t.clone() };
        moved.push((*b, *l, text));
    }
    let dir = tempfile::tempdir().unwrap();
    let moved_index = index(dir.path(), &moved);
    let rows_of = |book: u64| -> Vec<String> { moved.iter().filter(|(b, _, _)| *b == book).map(|(_, _, t)| t.clone()).collect() };
    let text_of = |book: u64, line: u64| lib.lines.iter().find(|(b, l, _)| (*b, *l) == (book, line)).unwrap().2.clone();
    let request = |query: &str, relocate: bool| -> HybridSearchRequest {
        serde_json::from_value(json!({
            "semantic": {"query": query, "mode": "semantic", "books": [2, 3]},
            "relocate_lines": relocate,
        }))
        .unwrap()
    };
    let page = |query: &str, relocate: bool| {
        let mut session = seforim_engine::HybridSession::new(request(query, relocate));
        let mut asked = Vec::new();
        loop {
            let page = moved_index.hybrid_page(&mut session, 0, 20, Some(&engine), None).unwrap();
            if page.need_books.is_empty() {
                return (page, asked);
            }
            assert!(relocate, "off asks for no rows");
            for &b in &page.need_books {
                assert!(!asked.contains(&b), "book {b} asked for twice");
                asked.push(b);
                session.add_book_rows(b, &rows_of(b), &[]).unwrap();
            }
        }
    };
    let places = |r: &seforim_engine::HybridSearchResult| -> Vec<(u64, u64)> { r.hits.iter().map(|h| (h.book_id, h.line_index)).collect() };

    for (query_book, query_line) in [(3u64, 150u64), (3, rewritten), (2, 0)] {
        let query = text_of(query_book, query_line);
        let (off, asked_off) = page(&query, false);
        assert!(asked_off.is_empty());
        let (on, asked) = page(&query, true);
        assert!(!asked.is_empty(), "the hits' books' rows are asked for");
        // off: the set's numbering, as before the option
        if query_line != rewritten {
            assert_eq!(places(&off)[0], (query_book, query_line));
        }
        // on: each set line at its new place, the rewritten line nowhere, the rest in order
        let want: Vec<(u64, u64)> = places(&off)
            .into_iter()
            .filter(|&(b, l)| (b, l) != (3, rewritten))
            .map(|(b, l)| (b, if b == 3 { l + 2 } else { l }))
            .collect();
        let got = places(&on);
        // (a line dropped lets the next one into the page)
        let n = got.len().min(want.len());
        assert!(n >= 10, "{got:?}");
        assert_eq!(got[..n], want[..n], "query ({query_book}, {query_line})");
        // and every line shown holds the set line's text (0 wrong)
        for (b, l) in &got {
            let set_line = if *b == 3 { l - 2 } else { *l };
            let now = &moved.iter().filter(|(mb, _, _)| mb == b).nth(*l as usize).unwrap().2;
            assert_eq!(now, &text_of(*b, set_line), "({b}, {l})");
        }
    }
    // a one-shot search with the option is refused (the rows come between a session's calls)
    assert!(moved_index.hybrid_search(&request("x", true), Some(&engine), None).is_err());
}

/// Foundational books (optional): with none, the foundational-books query of `plain_fusion`
/// (share 0.5) does not run; with some, it runs and appends their lines.
#[test]
fn foundational_books_are_optional_on_the_semantic_side() {
    let lib = library();
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), &lib.lines);
    let engine = seforim_semantic::Engine::open(seforim_semantic::OpenRequest::new(&lib.vectors)).unwrap();
    let query = &lib.lines.iter().find(|(b, l, _)| (*b, *l) == (3, 150)).unwrap().2;
    let run = |foundational: Vec<u64>| {
        let request: HybridSearchRequest = serde_json::from_value(json!({
            "semantic": {"query": query, "mode": "semantic", "k": 5, "books": [2, 3]},
            "plain_fusion": true,
            "foundational_books": foundational,
        }))
        .unwrap();
        index.hybrid_search(&request, Some(&engine), None).unwrap()
    };
    let off = run(Vec::new());
    assert!(off.semantic_available, "{:?}", off.fallback_reason);
    let on = run(vec![2]);
    assert!(on.total > off.total, "the foundational query appends book 2's lines: {} vs {}", on.total, off.total);
    assert_eq!(on.hits[0].book_id, off.hits[0].book_id);
}

//! The tests of `seforim_engine::indexing::reorder`, over the public API.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use seforim_engine::indexing::reorder::ResortStage;
use seforim_engine::{CancelToken, Error, GroupSpec, IndexOptions, LineDoc, LineIndex, SearchRequest};

fn line(id: u64, position: u64, book: u64, text: &str) -> LineDoc {
    LineDoc { line_id: id, position, book_id: book, text: text.into(), scope_key: None, no_cross: false, extra: Vec::new() }
}

/// Books 1..=4, 50 lines each in catalog order 1, 2, 3, 4 (dense
/// positions), in two commits (two segments); line 7 deleted.
fn index(dir: &std::path::Path, positions: bool) -> LineIndex {
    let options = IndexOptions { positions, ..IndexOptions::default() };
    let index = LineIndex::create_sample(dir, options).unwrap();
    let mut w = index.writer(60_000_000, 1).unwrap();
    for p in 0..200u64 {
        let text = if p % 3 == 0 { "alpha beta" } else { "gamma alpha" };
        w.add(&line(1000 + p, p, 1 + p / 50, text)).unwrap();
        if p == 120 {
            w.commit(Some("payload-1")).unwrap();
        }
    }
    w.commit(Some("payload-2")).unwrap();
    w.delete(1007);
    w.commit(Some("payload-3")).unwrap();
    index
}

fn hits(index: &LineIndex, word: &str) -> Vec<(u64, u64, u64)> {
    let request = SearchRequest {
        groups: vec![GroupSpec::Wildcard { pattern: format!("{word}*"), ignore_quotes: false }],
        ..Default::default()
    };
    index.search(&request).unwrap().hits.iter().map(|h| (h.position, h.line_id, h.book_id)).collect()
}

#[test]
fn resort_moves_books_and_keeps_every_hit() {
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let index = index(dir.path(), positions);
        let before = hits(&index, "alph");
        let stamp = index.order_stamp().unwrap();
        let stages = Arc::new(Mutex::new(Vec::new()));
        let seen = stages.clone();
        let progress: seforim_engine::indexing::reorder::ResortProgressFn = Arc::new(move |stage, _, _| seen.lock().unwrap().push(stage));
        // book 3 to the front, book 1 to the end; 9 has no lines
        let w = index.writer(60_000_000, 1).unwrap();
        let lines = w.resort_and_close(&[3, 9, 2, 4, 1], None, Some(progress)).unwrap();
        assert_eq!(lines, 199);
        let after = hits(&index, "alph");
        // same lines, new order: positions strictly increasing, books 3, 2, 4, 1
        let mut a: Vec<u64> = before.iter().map(|h| h.1).collect();
        let mut b: Vec<u64> = after.iter().map(|h| h.1).collect();
        a.sort();
        b.sort();
        assert_eq!(a, b);
        assert!(after.windows(2).all(|w| w[0].0 < w[1].0), "0 inversions");
        let books: Vec<u64> = after.iter().map(|h| h.2).fold(Vec::new(), |mut v, b| {
            if v.last() != Some(&b) {
                v.push(b);
            }
            v
        });
        assert_eq!(books, vec![3, 2, 4, 1]);
        // a line keeps its offset in its book: book 3 starts at 0, book 1 at 150
        for &(p, id, book) in &after {
            let old = id - 1000;
            let start = match book { 3 => 0, 2 => 50, 4 => 100, _ => 150 };
            assert_eq!(p, start + old % 50);
        }
        let searcher = index.reader().unwrap().searcher();
        assert!(index.catalog_ordered(&searcher));
        assert_ne!(index.order_stamp().unwrap(), stamp, "a resume from the old order fails");
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("payload-3"));
        if positions {
            assert!(index.has_fm_sidecar());
        }
        // one segment's files only (old segments and sidecars removed)
        let live = searcher.segment_readers()[0].segment_id().uuid_string();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.len() > 32 && name.as_bytes()[32] == b'.' {
                assert!(name.starts_with(&live), "leftover file {name}");
            }
        }
        let stages = stages.lock().unwrap();
        for s in [ResortStage::Plan, ResortStage::Postings, ResortStage::FastFields, ResortStage::Publish, ResortStage::Done] {
            assert!(stages.contains(&s), "{s:?} reported");
        }
    }
}

#[test]
fn books_missing_from_the_order_go_last_and_duplicates_fail() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), true);
    let before = hits(&index, "alph");
    let w = index.writer(60_000_000, 1).unwrap();
    assert!(matches!(w.resort_and_close(&[3, 2, 1, 4, 2], None, None), Err(Error::Unsupported(_))));
    assert_eq!(hits(&index, "alph"), before);
    // 2 and 4 are not listed: after 3 and 1, in their old order (2 before 4)
    let w = index.writer(60_000_000, 1).unwrap();
    assert_eq!(w.resort_and_close(&[3, 1], None, None).unwrap(), 199);
    let after = hits(&index, "alph");
    let books: Vec<u64> = after.iter().map(|h| h.2).fold(Vec::new(), |mut v, b| {
        if v.last() != Some(&b) {
            v.push(b);
        }
        v
    });
    assert_eq!(books, vec![3, 1, 2, 4]);
    assert!(after.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn cancelled_resort_leaves_the_old_index() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path(), true);
    let before = hits(&index, "alph");
    let stamp = index.order_stamp().unwrap();
    let files = |d: &std::path::Path| {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    };
    // cancelled before it starts, and from inside the merge
    let token = CancelToken::new();
    token.cancel();
    let w = index.writer(60_000_000, 1).unwrap();
    assert!(matches!(w.resort_and_close(&[4, 3, 2, 1], Some(token), None), Err(Error::Cancelled)));
    let listed = files(dir.path());
    let token = CancelToken::new();
    let inside = token.clone();
    let calls = Arc::new(AtomicU64::new(0));
    let counted = calls.clone();
    let progress: seforim_engine::indexing::reorder::ResortProgressFn = Arc::new(move |stage, _, _| {
        counted.fetch_add(1, Ordering::Relaxed);
        if stage == ResortStage::Plan {
            inside.cancel();
        }
    });
    let w = index.writer(60_000_000, 1).unwrap();
    assert!(matches!(w.resort_and_close(&[4, 3, 2, 1], Some(token), Some(progress)), Err(Error::Cancelled)));
    assert!(calls.load(Ordering::Relaxed) > 0);
    assert_eq!(hits(&index, "alph"), before);
    assert_eq!(index.order_stamp().unwrap(), stamp);
    // the cancelled merge's partial files are gone (checked before the
    // reopen: opening resumes the unfinished update's background merge)
    drop(index.writer(60_000_000, 1).unwrap());
    assert_eq!(files(dir.path()), listed);
    let reopened = LineIndex::open(dir.path()).unwrap();
    assert_eq!(hits(&reopened, "alph"), before);
}

//! The tests of `seforim_engine::index::merge_updates`, over the public API.

use seforim_engine::{IndexOptions, LineDoc, LineIndex};

fn line(id: u64, position: u64, book: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position,
        book_id: book,
        text: text.into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    }
}

fn positions(index: &LineIndex) -> Vec<(u64, u64, u64)> {
    let searcher = index.searcher();
    let mut out = Vec::new();
    for segment in searcher.segment_readers() {
        let ids = seforim_engine::index::lines::fast_u64(segment, index.fields().line_id).unwrap();
        let pos = seforim_engine::index::lines::fast_u64(segment, index.fields().position).unwrap();
        let books = seforim_engine::index::lines::fast_u64(segment, index.fields().book_id).unwrap();
        for doc in segment.doc_ids_alive() {
            out.push((pos.first(doc).unwrap(), books.first(doc).unwrap(), ids.first(doc).unwrap()));
        }
    }
    out.sort_unstable();
    out
}

/// Three books of 3 lines each, one merged segment.
fn three_books(dir: &std::path::Path) -> LineIndex {
    let index = LineIndex::create_sample(dir, IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut w = index.writer(30_000_000, 1).unwrap();
    let mut pos = 0;
    for book in 1..=3u64 {
        for i in 0..3u64 {
            w.add(&line(book * 100 + i, pos, book, "alpha beta")).unwrap();
            pos += 1;
        }
    }
    w.commit(Some("built")).unwrap();
    w.merge_all().unwrap();
    index
}

/// Book 2 updated with the same line count: only its lines change, every
/// other line keeps its position, and a plain background merge brings the
/// index back to one sorted segment with its sidecar.
#[test]
fn delete_book_then_plain_background_merge() {
    let dir = tempfile::tempdir().unwrap();
    let index = three_books(dir.path());
    let before = positions(&index);
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.delete_book(2).unwrap();
    for i in 0..3u64 {
        w.add(&line(250 + i, 3 + i, 2, "gamma")).unwrap();
    }
    w.commit(Some("book 2 done")).unwrap();
    drop(w);
    assert_eq!(index.searcher().segment_readers().len(), 2);
    let after = positions(&index);
    assert_eq!(after.len(), 9);
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(a.0, b.0, "positions unchanged");
        if b.1 != 2 {
            assert_eq!(a, b, "other books untouched");
        } else {
            assert!(a.2 >= 250, "book 2 replaced");
        }
    }
    assert!(index.start_background_merge(None).unwrap());
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    let searcher = index.searcher();
    assert_eq!(searcher.segment_readers().len(), 1);
    assert!(index.catalog_ordered(&searcher));
    assert!(index.has_fm_sidecar());
    assert_eq!(positions(&index), after);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("book 2 done"));
}

/// Book 1 grows from 3 to 5 lines and a new book 4 arrives between books
/// 2 and 3: the host writes their lines with the fresh catalog numbering
/// (overlapping the old numbering of the books after them) and asks for
/// a repack in catalog order; the repack renumbers every line densely.
#[test]
fn grown_and_new_books_are_repacked() {
    let dir = tempfile::tempdir().unwrap();
    let index = three_books(dir.path());
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.delete_book(1).unwrap();
    for i in 0..5u64 {
        w.add(&line(150 + i, i, 1, "delta")).unwrap();
    }
    w.commit(Some("book 1")).unwrap();
    for i in 0..2u64 {
        // fresh numbering: book 1 (5) + book 2 (3) = 8
        w.add(&line(400 + i, 8 + i, 4, "epsilon")).unwrap();
    }
    w.commit(Some("book 4")).unwrap();
    drop(w);
    assert!(index.start_background_merge(Some(vec![1, 2, 4, 3])).unwrap());
    index.wait_background_merge().unwrap();
    let got: Vec<(u64, u64)> = positions(&index).iter().map(|&(p, b, _)| (p, b)).collect();
    let want: Vec<(u64, u64)> = [(1, 5), (2, 3), (4, 2), (3, 3)]
        .iter()
        .flat_map(|&(b, n)| std::iter::repeat(b).take(n))
        .enumerate()
        .map(|(p, b)| (p as u64, b))
        .collect();
    assert_eq!(got, want);
    let searcher = index.searcher();
    assert_eq!(searcher.segment_readers().len(), 1);
    assert!(index.catalog_ordered(&searcher));
    assert!(index.has_fm_sidecar());
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("book 4"));
}

/// A removed book: deletes alone keep one segment, a repack still runs.
#[test]
fn removed_book_repack_closes_the_gap() {
    let dir = tempfile::tempdir().unwrap();
    let index = three_books(dir.path());
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.delete_book(2).unwrap();
    w.commit(None).unwrap();
    drop(w);
    // deletes alone keep the one segment: a plain merge has nothing to do
    assert!(!index.start_background_merge(None).unwrap());
    assert!(index.start_background_merge(Some(vec![1, 3])).unwrap());
    index.wait_background_merge().unwrap();
    let got: Vec<(u64, u64)> = positions(&index).iter().map(|&(p, b, _)| (p, b)).collect();
    assert_eq!(got, vec![(0, 1), (1, 1), (2, 1), (3, 3), (4, 3), (5, 3)]);
}

/// The process ends between the update's commit and the merge (the
/// record was written, the merge never ran): opening the index restarts
/// it. A repack request survives a later plain request.
#[test]
fn interrupted_merge_restarts_on_open() {
    let dir = tempfile::tempdir().unwrap();
    {
        let index = three_books(dir.path());
        let mut w = index.writer(30_000_000, 1).unwrap();
        w.delete_book(3).unwrap();
        for i in 0..4u64 {
            w.add(&line(350 + i, 6 + i, 3, "zeta")).unwrap();
        }
        w.commit(Some("book 3")).unwrap();
        drop(w);
        // the host records the repack before its update, then "crashes"
        index.record_background_merge(Some(vec![3, 1, 2])).unwrap();
        assert!(!index.background_merge_running());
    }
    let index = LineIndex::open(dir.path()).unwrap();
    assert!(index.background_merge_pending());
    assert_eq!(index.searcher().segment_readers().len(), 2);
    // the open restarted it; a resume while it runs leaves it alone (issue #55 item 81)
    let running = index.background_merge_running();
    let resumed = index.resume_background_merge().unwrap();
    assert!(running || resumed || !index.background_merge_pending());
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    let got: Vec<(u64, u64)> = positions(&index).iter().map(|&(p, b, _)| (p, b)).collect();
    let want: Vec<(u64, u64)> = [(3, 4), (1, 3), (2, 3)]
        .iter()
        .flat_map(|&(b, n)| std::iter::repeat(b).take(n))
        .enumerate()
        .map(|(p, b)| (p as u64, b))
        .collect();
    assert_eq!(got, want);
    // one segment, nothing recorded: nothing to resume
    assert!(!index.resume_background_merge().unwrap());
}

/// Several segments with no record (an update that never asked for a
/// merge, or a crash before the record): open's resume merges them.
#[test]
fn several_segments_without_record_are_merged_on_resume() {
    let dir = tempfile::tempdir().unwrap();
    let index = three_books(dir.path());
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.add(&line(999, 9, 9, "eta")).unwrap();
    w.commit(None).unwrap();
    drop(w);
    assert!(index.resume_background_merge().unwrap());
    index.wait_background_merge().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(positions(&index).len(), 10);
}

/// A writer asked for while a background merge runs waits for it (one
/// writer per index) instead of failing with the lock error.
#[test]
fn writer_stops_the_background_merge() {
    let dir = tempfile::tempdir().unwrap();
    let index = three_books(dir.path());
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.delete_book(1).unwrap();
    w.add(&line(160, 0, 1, "theta")).unwrap();
    w.commit(None).unwrap();
    drop(w);
    assert!(index.start_background_merge(Some(vec![1, 2, 3])).unwrap());
    let mut w = index.writer(30_000_000, 1).unwrap();
    w.add(&line(170, 1, 1, "iota")).unwrap();
    w.commit(None).unwrap();
    drop(w);
    assert!(!index.background_merge_running());
    // the host's update is followed by its repack again
    assert!(index.start_background_merge(Some(vec![1, 2, 3])).unwrap());
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    let got: Vec<(u64, u64)> = positions(&index).iter().map(|&(p, b, _)| (p, b)).collect();
    assert_eq!(got, vec![(0, 1), (1, 1), (2, 2), (3, 2), (4, 2), (5, 3), (6, 3), (7, 3)]);
}

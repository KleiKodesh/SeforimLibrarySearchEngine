//! The tests of `seforim_engine::index::lines`, over the public API.

use seforim_engine::index::lines::*;
use seforim_engine::index::schema::Role;
use std::fs;
use std::path::Path;

fn doc(id: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position: id,
        book_id: 1,
        text: text.into(),
        scope_key: None,
        no_cross: false,
        extra: Vec::new(),
    }
}

fn scoped(id: u64, group: u64, sort: u64, scope_key: Option<u64>) -> LineDoc {
    LineDoc { line_id: id, position: sort, book_id: group, text: "x".into(), scope_key, no_cross: false, extra: Vec::new() }
}

/// The scope value a document was given is what the index stores; without
/// one a document is its own scope. Both lookups skip deleted documents
/// and read every segment.
#[test]
fn scope_of_and_scope_before_read_the_stored_values() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
    assert_eq!(index.scope_of(1).unwrap(), None);
    assert_eq!(index.scope_before(1, 100).unwrap(), None);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.no_merges();
    w.add(&scoped(1, 1, 10, Some(77))).unwrap();
    w.add(&scoped(2, 1, 20, None)).unwrap();
    w.add(&scoped(3, 2, 30, Some(0))).unwrap();
    w.commit(None).unwrap();
    // a second segment, fed out of sort order
    w.add(&scoped(4, 1, 15, Some(88))).unwrap();
    w.commit(None).unwrap();
    assert_eq!(index.scope_of(1).unwrap(), Some(77));
    assert_eq!(index.scope_of(2).unwrap(), Some(2));
    assert_eq!(index.scope_of(3).unwrap(), Some(0));
    assert_eq!(index.scope_of(4).unwrap(), Some(88));
    assert_eq!(index.scope_of(5).unwrap(), None);
    // strictly below `sort`, the greatest one, of that group only
    assert_eq!(index.scope_before(1, 10).unwrap(), None);
    assert_eq!(index.scope_before(1, 11).unwrap(), Some(77));
    assert_eq!(index.scope_before(1, 20).unwrap(), Some(88));
    assert_eq!(index.scope_before(1, u64::MAX).unwrap(), Some(2));
    assert_eq!(index.scope_before(2, 30).unwrap(), None);
    assert_eq!(index.scope_before(2, 31).unwrap(), Some(0));
    assert_eq!(index.scope_before(3, 100).unwrap(), None);
    // deleted documents are skipped
    w.delete(2);
    w.delete_book(2).unwrap();
    w.commit(None).unwrap();
    assert_eq!(index.scope_of(2).unwrap(), None);
    assert_eq!(index.scope_of(3).unwrap(), None);
    assert_eq!(index.scope_before(1, u64::MAX).unwrap(), Some(88));
    assert_eq!(index.scope_before(2, 31).unwrap(), None);
    // a document fed again: its new value
    w.delete(1);
    w.add(&scoped(1, 1, 10, Some(5))).unwrap();
    w.commit(None).unwrap();
    assert_eq!(index.scope_of(1).unwrap(), Some(5));
    assert_eq!(index.scope_before(1, 11).unwrap(), Some(5));
}

/// The writer's lookups read the last commit only; the index's read what
/// searches see (a refreshed view included).
#[test]
fn writer_scope_lookups_read_the_last_commit() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&scoped(1, 1, 0, Some(7))).unwrap();
    w.commit(None).unwrap();
    w.delete_book(1).unwrap();
    w.add(&scoped(1, 1, 0, Some(8))).unwrap();
    w.add(&scoped(2, 1, 1, Some(9))).unwrap();
    for refreshed in [false, true] {
        if refreshed {
            w.refresh().unwrap();
            // searches see the queued documents
            assert_eq!(index.scope_of(1).unwrap(), Some(8));
            assert_eq!(index.scope_of(2).unwrap(), Some(9));
            assert_eq!(index.scope_before(1, 5).unwrap(), Some(9));
        } else {
            assert_eq!(index.scope_of(1).unwrap(), Some(7));
            assert_eq!(index.scope_of(2).unwrap(), None);
        }
        assert_eq!(w.scope_of(1).unwrap(), Some(7), "refreshed={refreshed}");
        assert_eq!(w.scope_of(2).unwrap(), None, "refreshed={refreshed}");
        assert_eq!(w.scope_before(1, 5).unwrap(), Some(7), "refreshed={refreshed}");
    }
    w.commit(None).unwrap();
    assert_eq!(w.scope_of(1).unwrap(), Some(8));
    assert_eq!(w.scope_before(1, 5).unwrap(), Some(9));
    assert_eq!(index.scope_before(1, 5).unwrap(), Some(9));
}

/// An index whose schema has no scope role: nothing stored, both lookups
/// answer None.
#[test]
fn scope_lookups_without_a_scope_role() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = seforim_engine::index::schema::sample_line_spec(false, false);
    spec.roles.remove(&Role::Scope);
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&scoped(1, 1, 0, Some(7))).unwrap();
    w.commit(None).unwrap();
    assert_eq!(index.scope_of(1).unwrap(), None);
    assert_eq!(index.scope_before(1, 5).unwrap(), None);
    assert_eq!(w.scope_of(1).unwrap(), None);
    assert_eq!(w.scope_before(1, 5).unwrap(), None);
}

fn hits(index: &LineIndex, q: &str) -> usize {
    let o = ftslib_query_syntax::opts_plain(&q);
    index.search_options(&o).unwrap().hits.len()
}

/// Issue #31: one writer per index directory. A second writer, on the
/// same handle or on another handle opened on the same directory, fails
/// with tantivy's lockfile error (`LockFailure(LockBusy, ..)`); once the
/// first writer is dropped a new one opens.
#[test]
fn second_writer_fails_with_lock_error() {
    // the threading contract (README "Threading"): an index is shared by
    // threads (concurrent searches and counts), a writer moves between them
    fn shared<T: Send + Sync>() {}
    fn movable<T: Send>() {}
    shared::<LineIndex>();
    movable::<LineWriter>();
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let other = LineIndex::open(dir.path()).unwrap();
    let first = index.writer(50_000_000, 1).unwrap();
    for second in [index.writer(50_000_000, 1), other.writer(50_000_000, 1)] {
        let error = second.err().expect("second writer must fail");
        assert!(
            matches!(&error, seforim_engine::Error::Tantivy(tantivy::TantivyError::LockFailure(_, _))),
            "{error}"
        );
        assert!(error.to_string().contains("LockBusy"), "{error}");
    }
    drop(first);
    let mut w = other.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha")).unwrap();
    w.commit(None).unwrap();
    // the other handle sees it after an explicit reload
    assert_eq!(hits(&index, "alpha"), 0);
    index.reload().unwrap();
    assert_eq!(hits(&index, "alpha"), 1);
}

/// An index with no segment (created, nothing committed yet) returns no
/// hits instead of panicking (the catalog-order scan read segment 0),
/// both flavours, blocking and streaming.
#[test]
fn search_on_an_empty_index_returns_no_hits() {
    for positions in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let options = IndexOptions { positions, ..IndexOptions::default() };
        let index = LineIndex::create_sample(dir.path(), options).unwrap();
        assert_eq!(hits(&index, "alpha"), 0, "positions={positions}");
        let o = ftslib_query_syntax::opts_plain("alpha");
        let mut streamed = index.search_options_streaming(&o, None).unwrap();
        assert!(streamed.pull(usize::MAX, None).unwrap());
        assert!(streamed.hits.is_empty(), "positions={positions}");
    }
}

/// Issue #22: one reader for the index's life, reloaded by our writer.
#[test]
fn shared_reader_reloads_after_our_writes() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha beta")).unwrap();
    w.commit(None).unwrap();
    // reused: no commit, same generation across searches and counts
    let g = index.searcher().generation().generation_id();
    assert_eq!(hits(&index, "alpha"), 1);
    assert_eq!(index.num_lines().unwrap(), 1);
    assert_eq!(index.searcher().generation().generation_id(), g);
    // a search started before a commit keeps its snapshot
    let before = index.search_options(&ftslib_query_syntax::opts_plain("alpha")).unwrap();
    let snapshot = index.searcher();
    w.add(&doc(2, "alpha gamma")).unwrap();
    w.commit(None).unwrap();
    assert_eq!(before.hits.len(), 1);
    assert_eq!(snapshot.num_docs(), 1);
    // the next search and the count see the commit
    assert_eq!(hits(&index, "alpha"), 2);
    assert_eq!(index.num_lines().unwrap(), 2);
    // a delete, a rollback and the merge reload too
    w.delete(1);
    w.commit(None).unwrap();
    assert_eq!(index.num_lines().unwrap(), 1);
    w.add(&doc(3, "alpha")).unwrap();
    w.rollback().unwrap();
    assert_eq!(hits(&index, "alpha"), 1);
    w.add(&doc(4, "alpha delta")).unwrap();
    w.merge_all().unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar());
}

/// Bytes in `dir` and the segment ids that own files there (`<uuid>.*`,
/// sidecars included).
fn dir_state(dir: &Path) -> (u64, std::collections::BTreeSet<String>) {
    let mut bytes = 0;
    let mut ids = std::collections::BTreeSet::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        bytes += e.metadata().map_or(0, |m| m.len());
        let name = e.file_name().to_string_lossy().to_string();
        let stem = name.split('.').next().unwrap_or("");
        if stem.len() == 32 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
            ids.insert(stem.to_string());
        }
    }
    (bytes, ids)
}

fn uuid(id: tantivy::index::SegmentId) -> String {
    id.uuid_string()
}

/// Issue #29: a merge left the old segments' files (and the old
/// segment's FM sidecar) on disk for good: the shared reader still held
/// them when tantivy collected garbage, and on Windows a mapped file
/// cannot be deleted. Now the merge deletes them once no snapshot uses
/// them; a search still holding an old snapshot keeps them until the
/// next write or writer open after it ends.
#[test]
fn merge_deletes_the_old_segment_files() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let text: String = (0..400).map(|i| format!("word{i} alpha{} ", i % 37)).collect();
    // one merged segment with its sidecar, mapped by a search
    let mut w = index.writer(50_000_000, 1).unwrap();
    for i in 0..300 {
        w.add(&doc(i, &text)).unwrap();
        if i % 100 == 99 {
            w.commit(None).unwrap();
        }
    }
    w.merge_all().unwrap();
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar()); // the sidecar is now mapped
    let old = uuid(index.searcher().segment_readers()[0].segment_id());
    assert_eq!(hits(&index, "*lpha3"), 300);
    // more lines, then a merge while a search holds the old snapshot
    let mut w = index.writer(50_000_000, 1).unwrap();
    for i in 300..400 {
        w.add(&doc(i, &text)).unwrap();
    }
    w.commit(None).unwrap();
    let held = index.searcher();
    let (before, _) = dir_state(dir.path());
    w.merge_all().unwrap();
    let (peak, ids) = dir_state(dir.path());
    let new = uuid(index.searcher().segment_readers()[0].segment_id());
    // a held snapshot keeps working: its files are kept while it is
    // live (tantivy's inventory), or, once deleted, stay readable
    // through their open mappings (deleted while mapped on every OS)
    let count = held.search(&tantivy::query::AllQuery, &tantivy::collector::Count).unwrap();
    assert_eq!(count, 400);
    assert!(ids.contains(&new));
    drop(held);
    // the next writer open collects what the held search kept
    drop(index.writer(50_000_000, 1).unwrap());
    assert!(index.build_fm_sidecar().unwrap());
    let (after, ids) = dir_state(dir.path());
    assert!(!ids.contains(&old), "the old segment and its sidecar are gone");
    assert_eq!(ids, [new.clone()].into_iter().collect(), "only the merged segment remains");
    eprintln!("issue #29 fixture: before merge {before} B, after merge {peak} B, after cleanup {after} B");
    // without a held search the merge itself cleans up
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(500, "alpha")).unwrap();
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    let (_, ids) = dir_state(dir.path());
    let newest = uuid(index.searcher().segment_readers()[0].segment_id());
    assert_eq!(ids, [newest].into_iter().collect(), "merge_all deletes the merged-away files and sidecar");
    // and a reopen sees a clean index
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    assert_eq!(hits(&index, "alpha"), 1);
}

/// Issue #22: a write through ANOTHER handle is seen after `reload`.
#[test]
fn reload_sees_another_handles_commit() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let other = LineIndex::open(dir.path()).unwrap();
    let mut w = other.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha")).unwrap();
    w.commit(None).unwrap();
    assert_eq!(other.num_lines().unwrap(), 1);
    assert_eq!(index.num_lines().unwrap(), 0); // no watcher
    index.reload().unwrap();
    assert_eq!(index.num_lines().unwrap(), 1);
    assert_eq!(hits(&index, "alpha"), 1);
}

/// Issue #7 A11: merge_all commits pending adds and deletes first and
/// keeps the last committed payload.
#[test]
fn merge_all_commits_pending_changes() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha beta")).unwrap();
    w.add(&doc(2, "gamma")).unwrap();
    w.commit(Some("p1")).unwrap();
    w.add(&doc(3, "delta")).unwrap();
    w.delete(2);
    w.merge_all().unwrap(); // no commit before it
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    assert_eq!(index.num_lines().unwrap(), 2);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p1"));
}

/// Issue #19: the auto writer indexes, and a pressure signal drops its
/// budget to the minimum (the flush itself is tantivy's
/// `test_lowering_the_memory_budget_flushes_the_segment`).
#[test]
fn auto_writer_follows_the_load() {
    use seforim_engine::throttle::{Load, MIN_BUDGET_PER_THREAD};
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer_auto().unwrap();
    assert!(w.num_threads() >= 1);
    w.simulate_load(Some(Load::Idle));
    assert!(w.memory_budget_per_thread() >= MIN_BUDGET_PER_THREAD);
    w.add(&doc(1, "alpha beta")).unwrap();
    w.simulate_load(Some(Load::Pressure));
    assert_eq!(w.memory_budget_per_thread(), MIN_BUDGET_PER_THREAD);
    w.add(&doc(2, "gamma")).unwrap();
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    assert_eq!(index.num_lines().unwrap(), 2);
}

/// The disjoint full build: one indexing thread, every commit a segment
/// of contiguous positions, 4 adjacent ones merged as it goes, then one
/// segment in catalog order with every line.
#[test]
fn full_build_merges_disjoint_segments_as_it_goes() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer_auto().unwrap();
    assert_eq!(w.num_threads(), 1);
    for batch in 0..9u64 {
        for i in 0..3u64 {
            let id = batch * 3 + i + 1;
            w.add(&doc(id, "alpha beta")).unwrap();
        }
        w.commit(Some("p")).unwrap();
    }
    w.merge_all().unwrap();
    assert_eq!(index.num_lines().unwrap(), 27);
    assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), 1);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
}

/// Refresh: lines are searchable before the first commit, on this handle
/// only, and nothing is committed by it.
#[test]
fn refresh_makes_lines_searchable_before_the_first_commit() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let other = LineIndex::open(dir.path()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    // nothing queued: a refresh is a no-op view of the (empty) commit
    w.refresh().unwrap();
    assert_eq!(index.num_lines().unwrap(), 0);
    w.add(&doc(1, "alpha beta")).unwrap();
    w.add(&doc(2, "gamma")).unwrap();
    assert_eq!(hits(&index, "alpha"), 0);
    w.refresh().unwrap();
    assert_eq!(index.num_lines().unwrap(), 2);
    assert_eq!(hits(&index, "alpha"), 1);
    assert_eq!(hits(&index, "alpha beta"), 1);
    assert_eq!(hits(&index, "gam*"), 1);
    // not committed: no payload, and another handle sees nothing
    assert_eq!(index.committed_payload().unwrap(), None);
    other.reload().unwrap();
    assert_eq!(other.num_lines().unwrap(), 0);
    // reloads of this handle keep the refreshed view
    index.reload().unwrap();
    index.release_memory().unwrap();
    assert_eq!(hits(&index, "alpha"), 1);
    // a second refresh adds to it
    w.add(&doc(3, "alpha")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
    // the commit publishes exactly that
    w.commit(Some("p")).unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
    assert_eq!(index.num_lines().unwrap(), 3);
    other.reload().unwrap();
    assert_eq!(other.num_lines().unwrap(), 3);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
}

/// Refresh: a writer dropped without a commit (a cancelled build, or the
/// state a crash leaves) takes its uncommitted lines with it.
#[test]
fn refresh_ends_when_the_writer_is_dropped_or_rolled_back() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha")).unwrap();
    w.commit(Some("p1")).unwrap();
    w.add(&doc(2, "alpha")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
    w.rollback().unwrap();
    assert_eq!(hits(&index, "alpha"), 1);
    // the writer goes on after the rollback
    w.add(&doc(3, "alpha")).unwrap();
    w.add(&doc(4, "alpha")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "alpha"), 3);
    drop(w);
    assert_eq!(hits(&index, "alpha"), 1);
    assert_eq!(index.num_lines().unwrap(), 1);
    // on disk there is only the commit, and a new writer builds on it
    drop(index);
    let index = LineIndex::open(dir.path()).unwrap();
    assert_eq!(index.num_lines().unwrap(), 1);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p1"));
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(5, "alpha")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
    w.commit(Some("p2")).unwrap();
    assert_eq!(hits(&index, "alpha"), 2);
}

/// Refresh during a per-book update: the deleted book's old lines are
/// gone from the view and its new lines are there, as after the commit;
/// a rollback brings the old lines back.
#[test]
fn refresh_shows_a_book_update_as_the_commit_will() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha old")).unwrap();
    w.add(&doc(2, "beta old")).unwrap();
    w.commit(None).unwrap();
    w.delete_book(1).unwrap();
    // the delete alone, nothing flushed after it
    w.refresh().unwrap();
    assert_eq!(index.num_lines().unwrap(), 0);
    assert_eq!(hits(&index, "old"), 0);
    w.add(&doc(1, "alpha new")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "old"), 0);
    assert_eq!(hits(&index, "new"), 1);
    assert_eq!(index.num_lines().unwrap(), 1);
    w.rollback().unwrap();
    assert_eq!(hits(&index, "old"), 2);
    assert_eq!(hits(&index, "new"), 0);
    // the same update, committed
    w.delete_book(1).unwrap();
    w.add(&doc(1, "alpha new")).unwrap();
    w.refresh().unwrap();
    w.commit(None).unwrap();
    assert_eq!(hits(&index, "old"), 0);
    assert_eq!(hits(&index, "new"), 1);
    assert_eq!(index.num_lines().unwrap(), 1);
}

/// Refresh inside the disjoint full build: every refresh shows all the
/// lines fed so far while commits and the merges they start go on, and
/// the finished index is the same one segment with every line.
#[test]
fn refresh_during_a_full_build_shows_every_line_fed() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer_auto().unwrap();
    for batch in 0..12u64 {
        for i in 0..3u64 {
            let id = batch * 3 + i + 1;
            w.add(&doc(id, "alpha beta")).unwrap();
        }
        w.refresh().unwrap();
        let fed = ((batch + 1) * 3) as usize;
        assert_eq!(index.num_lines().unwrap() as usize, fed);
        assert_eq!(hits(&index, "alpha"), fed);
        if batch % 3 == 2 {
            w.commit(Some("p")).unwrap();
            assert_eq!(hits(&index, "alpha"), fed);
        }
    }
    // lines fed after the last commit, refreshed, then the final merge
    w.add(&doc(37, "alpha beta")).unwrap();
    w.refresh().unwrap();
    assert_eq!(hits(&index, "alpha"), 37);
    w.merge_all().unwrap();
    assert_eq!(index.num_lines().unwrap(), 37);
    assert_eq!(hits(&index, "alpha"), 37);
    assert_eq!(index.reader().unwrap().searcher().segment_readers().len(), 1);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
}

/// Refresh under load: searches on other threads while lines are fed,
/// refreshed and committed never fail and never see fewer lines than a
/// search before them (no deletes); the end state is the last commit.
#[test]
fn refresh_while_other_threads_search() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let index = Arc::new(LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    // a failing assert below must stop the search threads, not hang the test
    struct StopOnDrop(Arc<AtomicBool>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let _stop_guard = StopOnDrop(stop.clone());
    let searchers: Vec<_> = (0..4)
        .map(|_| {
            let (index, stop) = (index.clone(), stop.clone());
            std::thread::spawn(move || {
                let (mut last, mut runs) = (0usize, 0u64);
                while !stop.load(Ordering::Acquire) {
                    let n = hits(&index, "alpha");
                    assert!(n >= last, "a search saw {n} lines after {last}");
                    last = n;
                    runs += 1;
                }
                runs
            })
        })
        .collect();
    let mut w = index.writer(50_000_000, 2).unwrap();
    for id in 1..=2000u64 {
        w.add(&doc(id, "alpha beta")).unwrap();
        if id % 100 == 0 {
            w.refresh().unwrap();
            assert_eq!(hits(&index, "alpha"), id as usize);
        }
        if id % 500 == 0 {
            w.commit(Some("p")).unwrap();
        }
    }
    stop.store(true, Ordering::Release);
    for s in searchers {
        assert!(s.join().unwrap() > 0, "every search thread ran");
    }
    drop(w);
    assert_eq!(hits(&index, "alpha"), 2000);
    assert_eq!(index.num_lines().unwrap(), 2000);
}

/// A refreshed view has its own order stamp, new at every refresh, so a
/// resume across a refresh fails as stale; a commit gives the committed
/// stamp again.
#[test]
fn refresh_gives_a_new_order_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha")).unwrap();
    w.commit(None).unwrap();
    let committed = index.order_stamp().unwrap();
    w.add(&doc(2, "alpha")).unwrap();
    w.refresh().unwrap();
    let first = index.order_stamp().unwrap();
    assert_ne!(first, committed);
    assert_eq!(index.order_stamp().unwrap(), first, "stable while the view stays");
    w.add(&doc(3, "alpha")).unwrap();
    w.refresh().unwrap();
    let second = index.order_stamp().unwrap();
    assert_ne!(second, first);
    w.commit(None).unwrap();
    let after = index.order_stamp().unwrap();
    assert_ne!(after, second);
    drop(w);
    assert_eq!(index.order_stamp().unwrap(), after);
}

/// Refresh is refused when the index's rules say so, and the writer
/// stays usable.
#[test]
fn refresh_is_refused_by_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    index.set_rules(IndexRules { refresh: false, ..Default::default() });
    let mut w = index.writer(50_000_000, 1).unwrap();
    assert!(matches!(w.refresh(), Err(seforim_engine::Error::Unsupported(_))));
    w.commit(None).unwrap();
}

#[test]
fn generic_accessors_read_fields_columns_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    let f = index.fields();
    assert_eq!(index.field("line_id"), Some(f.line_id));
    assert_eq!(index.field("book_id"), Some(f.book_id));
    assert_eq!(index.field("no_such_field"), None);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&scoped(1, 7, 10, Some(100))).unwrap();
    w.add(&scoped(2, 8, 20, Some(200))).unwrap();
    w.commit(None).unwrap();
    // a deleted (updated) doc is never read: line 1 re-added in a new segment
    w.delete(1);
    w.add(&scoped(1, 9, 30, Some(300))).unwrap();
    w.commit(None).unwrap();
    assert_eq!(index.searcher().num_docs(), 2);
    assert_eq!(index.column_values("book_id", &[1, 2, 3]).unwrap(), vec![vec![9], vec![8], vec![]]);
    assert_eq!(index.column_values("section_id", &[2, 1]).unwrap(), vec![vec![200], vec![300]]);
    assert!(index.column_values("no_such_field", &[1]).is_err());
    assert_eq!(index.first_values("line_hash", &[1, 2]).unwrap(), vec![0, 0]); // no hash column
}

#[test]
fn extra_columns_are_written_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    // the sample spec plus a host column of its own
    let mut spec = seforim_engine::index::schema::sample_line_spec(true, false);
    spec.fields.push(seforim_engine::index::schema::FieldSpec {
        name: "extra_col".to_string(),
        field_type: seforim_engine::index::schema::FieldType::U64,
        indexed: false,
        fast: true,
        stored: false,
        positions: false,
        tokenizer: None,
    });
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    let key = w.extra_field("extra_col", ExtraKind::U64).unwrap().unwrap();
    assert!(w.extra_field("nope", ExtraKind::U64).unwrap().is_none());
    assert!(w.extra_field("extra_col", ExtraKind::Text).is_err()); // wrong type
    assert!(w.extra_field("position", ExtraKind::U64).is_err()); // a role's field
    let mut line = doc(1, "alpha");
    line.extra = vec![(key, ExtraValue::U64s(vec![7, 9]))];
    w.add(&line).unwrap();
    let mut bad = doc(2, "beta");
    bad.extra = vec![(key, ExtraValue::Text("x".into()))];
    assert!(w.add(&bad).is_err());
    let mut role = doc(3, "gamma");
    role.extra = vec![(index.fields().position, ExtraValue::U64s(vec![1]))];
    assert!(w.add(&role).is_err());
    w.commit(None).unwrap();
    assert_eq!(index.column_values("extra_col", &[1]).unwrap(), vec![vec![7, 9]]);
    assert_eq!(index.first_values("extra_col", &[1, 5]).unwrap(), vec![7, 0]);
}

#[test]
fn stored_text_reads_by_key_and_skips_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = seforim_engine::index::schema::sample_line_spec(false, false);
    spec.fields.push(seforim_engine::index::schema::FieldSpec {
        name: "body".into(),
        field_type: seforim_engine::index::schema::FieldType::Text,
        indexed: false,
        fast: false,
        stored: true,
        positions: false,
        tokenizer: None,
    });
    let index = LineIndex::create(dir.path(), &spec).unwrap();
    let body = index.field("body").unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (id, t) in [(1, "alpha"), (2, "beta")] {
        let mut d = doc(id, t);
        d.extra = vec![(body, ExtraValue::Text(t.into()))];
        w.add(&d).unwrap();
    }
    w.commit(None).unwrap();
    w.delete(1);
    let mut d = doc(1, "gamma");
    d.extra = vec![(body, ExtraValue::Text("gamma".into()))];
    w.add(&d).unwrap();
    w.delete(2);
    w.commit(None).unwrap();
    let texts = index.stored_text("body", &[1, 2, 12345]).unwrap();
    assert_eq!(texts, vec![Some("gamma".to_string()), None, None]);
    assert!(index.stored_text("no_such_field", &[1]).is_err());
}

#[test]
fn raw_payload_is_the_payload_as_stored() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
    assert_eq!(index.raw_payload().unwrap(), None);
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.add(&doc(1, "alpha")).unwrap();
    w.commit(Some("p1")).unwrap();
    assert_eq!(index.raw_payload().unwrap().as_deref(), Some("p1"));
    // a writer state's section is wrapped with the host payload
    struct S;
    impl WriterState for S {
        fn payload_section(&self) -> Option<(String, String)> {
            Some(("sec".into(), "v".into()))
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
        fn as_any_mut_ref(&self) -> &dyn std::any::Any {
            self
        }
    }
    w.state(|_| Ok(S)).unwrap();
    w.commit(Some("host")).unwrap();
    let raw = index.raw_payload().unwrap().unwrap();
    assert_ne!(raw, "host");
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("host"));
    assert_eq!(index.payload_section("sec").unwrap().as_deref(), Some("v"));
    // a later commit without the state keeps the section
    w.commit(Some("h2")).unwrap();
    assert_eq!(index.payload_section("sec").unwrap().as_deref(), Some("v"));
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("h2"));
    // a rolled-back state's section is never saved
    w.rollback().unwrap();
}

fn segments(index: &LineIndex) -> usize {
    index.reload().unwrap();
    index.searcher().segment_readers().len()
}

/// Ten one-line commits: tantivy's merge policy merges them on its own,
/// `close_wait` returns after those merges ended (the index then holds
/// fewer segments than commits); a no-merge handle's writer keeps every
/// commit's segment, and its open restarts no recorded background merge.
#[test]
fn close_wait_and_the_no_merge_open() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut w = index.writer(30_000_000, 1).unwrap();
    for i in 0..10 {
        w.add(&doc(i, "alpha")).unwrap();
        w.commit(None).unwrap();
    }
    w.close_wait().unwrap();
    assert!(segments(&index) < 10, "the automatic merges ran and close_wait waited for them");
    drop(index);

    let flags = OpenFlags { read_only: false, no_merge: true, warm: false };
    let index = LineIndex::open_ex(dir.path(), flags).unwrap();
    assert!(index.is_no_merge() && !index.is_read_only());
    let before = segments(&index);
    let mut w = index.writer(30_000_000, 1).unwrap();
    for i in 10..20 {
        w.add(&doc(i, "beta")).unwrap();
        w.commit(None).unwrap();
    }
    w.close_wait().unwrap();
    assert_eq!(segments(&index), before + 10, "no merge on its own");
    // a recorded merge stays recorded: the host starts it
    index.record_background_merge(None).unwrap();
    drop(index);
    let index = LineIndex::open_ex(dir.path(), flags).unwrap();
    assert!(!index.background_merge_running());
    assert!(index.background_merge_pending());
    assert!(index.start_background_merge(None).unwrap());
    index.wait_background_merge().unwrap();
    assert_eq!(segments(&index), 1, "the host's explicit merge still runs");
    assert!(!index.background_merge_pending());
    drop(index);

    // read-only + no-merge opens; the flags' defaults are the plain open
    let ro = LineIndex::open_ex(dir.path(), OpenFlags { read_only: true, no_merge: true, warm: false }).unwrap();
    assert!(ro.is_read_only() && ro.writer(30_000_000, 1).is_err());
    assert_eq!(OpenFlags::default(), OpenFlags { read_only: false, no_merge: false, warm: false });
}

/// The format number hosts compare is the one the hosts' format names carry.
#[test]
fn index_format_is_exported() {
    assert_eq!(seforim_engine::INDEX_FORMAT, 23);
}

/// Lines built of parts (opt-in per schema, `LineFields::text_parts`): one
/// document per line, its parts' words `LINE_PART_GAP` positions apart.
mod text_parts {
    use seforim_engine::index::schema::{sample_line_spec, Role};
    use seforim_engine::*;

    fn line(id: u64, position: u64, text: &str, parts: &[&str]) -> LineDoc {
        LineDoc {
            line_id: id,
            position,
            book_id: 1,
            text: join_parts(text, parts),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        }
    }

    fn word(w: &str) -> GroupSpec {
        GroupSpec::Word { word: w.into(), options: WalkOptionsSpec::default() }
    }

    /// An index on the sample schema, its text field reading parts or not.
    fn build(dir: &std::path::Path, positions: bool, parts: bool, lines: &[LineDoc]) -> LineIndex {
        let mut spec = sample_line_spec(positions, false);
        if parts {
            let text = spec.roles[&Role::Text].clone();
            let field = spec.fields.iter_mut().find(|f| f.name == text).unwrap();
            field.tokenizer = Some(HEBREW_PARTS_TOKENIZER_NAME.into());
        }
        let index = LineIndex::create(dir, &spec).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for l in lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        index
    }

    fn ids(r: &SearchResult) -> Vec<u64> {
        r.hits.iter().map(|h| h.line_id).collect()
    }

    fn positions_of(text: &str, parts: bool) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        scan_parts(text, false, parts, |w, s| out.push((w.to_string(), s.position)));
        out
    }

    #[test]
    fn the_scanner_reads_parts_only_when_asked() {
        let text = join_parts("alpha beta", &["gamma delta"]);
        let gap = LINE_PART_GAP;
        let p = |w: &str, at: usize| (w.to_string(), at);
        assert_eq!(positions_of(&text, true), vec![p("alpha", 0), p("beta", 1), p("gamma", 2 + gap), p("delta", 3 + gap)]);
        // off: today's scanner, the break a plain separator
        assert_eq!(positions_of(&text, false), vec![p("alpha", 0), p("beta", 1), p("gamma", 2), p("delta", 3)]);
        let mut old = Vec::new();
        scan_with(&text, false, |w, s| old.push((w.to_string(), s.position)));
        assert_eq!(old, positions_of(&text, false));
        // a tag never runs across a part break: the '<' without a '>' in its
        // part is a separator, the next part's '>' too
        let tagged = join_parts("one <two", &["three> four"]);
        let words: Vec<String> = positions_of(&tagged, true).into_iter().map(|(w, _)| w).collect();
        assert_eq!(words, ["one", "two", "three", "four"]);
        let words: Vec<String> = positions_of(&tagged, false).into_iter().map(|(w, _)| w).collect();
        assert_eq!(words, ["one", "four"]);
        // a paired reading's check stops at the break too
        let paired = join_parts("(alpha)", &["[beta] gamma"]);
        assert_eq!(positions_of(&paired, true), vec![p("alpha", 0), p("beta", 1 + gap), p("gamma", 2 + gap)]);
        assert_eq!(first_part(&text), "alpha beta");
        assert_eq!(first_part("alpha"), "alpha");
        assert_eq!(join_parts::<&str>("alpha", &[]), "alpha");
    }

    /// All / any / most words, exclusion and counts take a line with its
    /// parts as one document; no phrase or distance spans two parts; the
    /// locator reads the joined text the same way.
    #[test]
    fn a_line_and_its_parts_are_one_document() {
        let lines = [
            line(1, 0, "alpha beta", &["gamma delta"]),
            line(2, 1, "alpha gamma", &[]),
            line(3, 2, "beta", &["alpha"]),
        ];
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(dir.path(), positions, true, &lines);
            assert!(index.fields().text_parts);
            let all = index.search(&SearchRequest { groups: vec![word("alpha"), word("gamma")], ..Default::default() }).unwrap();
            assert_eq!(ids(&all), vec![1, 2], "positions {positions}");
            let most = SearchRequest {
                groups: vec![word("alpha"), word("beta"), word("delta")],
                min_groups: Some(2),
                ..Default::default()
            };
            assert_eq!(ids(&index.search(&most).unwrap()), vec![1, 3]);
            let any = SearchRequest { groups: vec![word("delta"), word("beta")], min_groups: Some(1), ..Default::default() };
            assert_eq!(ids(&index.search(&any).unwrap()), vec![1, 3]);
            let excluded = SearchRequest {
                groups: vec![word("alpha")],
                exclude: Some(ExcludeSpec { groups: vec![word("delta")], ..Default::default() }),
                ..Default::default()
            };
            assert_eq!(ids(&index.search(&excluded).unwrap()), vec![2, 3]);
            // counted once per line, its parts' words included
            let one = index.search(&SearchRequest { groups: vec![word("alpha")], ..Default::default() }).unwrap();
            let c = one.counts();
            assert_eq!((c.total, c.books.clone()), (3, vec![(1, 3)]));
            // a phrase across the part break is no match: not a hit with
            // positions, refused by the locator on the joined text without
            let mut phrase = index
                .search(&SearchRequest {
                    groups: vec![word("beta"), word("gamma")],
                    max_word_distance: Some(0),
                    require_ordered: true,
                    ..Default::default()
                })
                .unwrap();
            let joined = join_parts("alpha beta", &["gamma delta"]);
            if positions {
                assert!(ids(&phrase).is_empty());
            } else {
                assert!(phrase.session.locate(&joined).is_none());
            }
            // a phrase inside one part is found, its marks on the joined text
            let mut inside = index
                .search(&SearchRequest {
                    groups: vec![word("gamma"), word("delta")],
                    max_word_distance: Some(0),
                    require_ordered: true,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(ids(&inside), vec![1]);
            let s = inside.session.locate(&joined).expect("the phrase in the second part");
            let u16s: Vec<u16> = joined.encode_utf16().collect();
            let (at, len) = (s.marks[0] as usize, s.marks[1] as usize);
            assert_eq!(String::from_utf16(&u16s[at..at + len]).unwrap(), "gamma");
        }
    }

    /// A phrase continues across lines from the first part's last word only.
    #[test]
    fn cross_line_edges_are_the_first_parts() {
        let lines = [line(10, 0, "one two", &["three"]), line(11, 1, "four five", &["six"])];
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), true, true, &lines);
        let phrase = |a: &str, b: &str| SearchRequest {
            groups: vec![word(a), word(b)],
            max_word_distance: Some(0),
            require_ordered: true,
            cross_line: true,
            ..Default::default()
        };
        let r = index.search(&phrase("two", "four")).unwrap();
        assert_eq!(r.hits.iter().map(|h| (h.line_id, h.next_line_id)).collect::<Vec<_>>(), vec![(10, Some(11))]);
        assert!(ids(&index.search(&phrase("three", "four")).unwrap()).is_empty());
        assert!(ids(&index.search(&phrase("two", "six")).unwrap()).is_empty());
    }

    /// An index whose schema does not opt in reads the same texts exactly
    /// as before: the break is a plain separator.
    #[test]
    fn without_the_option_nothing_changes() {
        let lines = [line(1, 0, "alpha beta", &["gamma delta"])];
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(dir.path(), positions, false, &lines);
            assert!(!index.fields().text_parts);
            let mut r = index
                .search(&SearchRequest {
                    groups: vec![word("beta"), word("gamma")],
                    max_word_distance: Some(0),
                    require_ordered: true,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(ids(&r), vec![1]);
            assert!(r.session.locate(&join_parts("alpha beta", &["gamma delta"])).is_some());
        }
    }
}

//! Cancelling a merge and a sidecar build (issue #55 item 199): the index stays as it was,
//! no partial file stays, and the next call completes. The cancel comes at a counted check
//! of the merge or term of the sidecar build, never by time.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use seforim_engine::index::fm_index::{build_streamed, BUILD_CANCELLED};
use seforim_engine::index::lines::fast_u64;
use seforim_engine::index::sort::ResortProgressFn;
use seforim_engine::{CancelToken, Error, IndexOptions, LineDoc, LineIndex, LineWriter};

const LINES: u64 = 20_000;

/// A word of its own for each number: its digits as the letters a..j.
fn word(n: u64) -> String {
    format!("{n:06}")
        .bytes()
        .map(|d| (d - b'0' + b'a') as char)
        .collect()
}

fn feed(w: &mut LineWriter, commits: u64) {
    for i in 0..LINES {
        w.add(&LineDoc {
            line_id: i,
            position: i,
            book_id: 1 + i / 100,
            text: format!("alpha {}", word(i)),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
        if (i + 1) % (LINES / commits) == 0 {
            w.commit(Some("built")).unwrap();
        }
    }
}

/// `LINES` lines, a word of its own in each, in two segments.
fn two_segments(dir: &Path) -> LineIndex {
    let index = LineIndex::create_sample(
        dir,
        IndexOptions {
            positions: true,
            keep_marks: false,
        },
    )
    .unwrap();
    let mut w = index.writer(60_000_000, 1).unwrap();
    feed(&mut w, 2);
    drop(w);
    assert_eq!(index.searcher().segment_readers().len(), 2);
    index
}

fn segments(index: &LineIndex) -> Vec<String> {
    let mut ids: Vec<_> = index
        .searcher()
        .segment_readers()
        .iter()
        .map(|s| s.segment_id().uuid_string())
        .collect();
    ids.sort();
    ids
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn assert_every_line(index: &LineIndex) {
    let mut ids = Vec::new();
    for segment in index.searcher().segment_readers() {
        let column = fast_u64(segment, index.fields().line_id).unwrap();
        ids.extend(
            segment
                .doc_ids_alive()
                .map(|doc| column.first(doc).unwrap()),
        );
    }
    ids.sort_unstable();
    assert!(ids.into_iter().eq(0..LINES));
}

/// Counts a merge's reports and cancels `token` at report `stop_at` (0: never).
fn stop_at(token: &CancelToken, stop_at: u64) -> (ResortProgressFn, Arc<AtomicU64>) {
    let (token, seen) = (token.clone(), Arc::new(AtomicU64::new(0)));
    let count = seen.clone();
    let progress: ResortProgressFn = Arc::new(move |_, _, _| {
        if count.fetch_add(1, Ordering::Relaxed) + 1 == stop_at {
            token.cancel();
        }
    });
    (progress, seen)
}

#[test]
fn a_cancelled_merge_leaves_the_segments_and_files_as_they_were() {
    // the reports of a whole merge
    let whole = tempfile::tempdir().unwrap();
    let token = CancelToken::new();
    let (progress, reports) = stop_at(&token, 0);
    let index = two_segments(whole.path());
    index
        .writer(60_000_000, 1)
        .unwrap()
        .merge_all_cancellable(Some(&token), Some(progress))
        .unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    let reports = reports.load(Ordering::Relaxed);
    assert!(reports > 2, "{reports} reports");

    let dir = tempfile::tempdir().unwrap();
    let index = two_segments(dir.path());
    let (segments_before, files_before) = (segments(&index), files(dir.path()));
    for stop in 1..=reports {
        let token = CancelToken::new();
        let (progress, seen) = stop_at(&token, stop);
        let w = index.writer(60_000_000, 1).unwrap();
        assert!(matches!(
            w.merge_all_cancellable(Some(&token), Some(progress)),
            Err(Error::Cancelled)
        ));
        assert_eq!(
            seen.load(Ordering::Relaxed),
            stop,
            "the merge went on after the cancel"
        );
        assert_eq!(segments(&index), segments_before);
        assert_eq!(files(dir.path()), files_before);
        assert_every_line(&index);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("built"));
    }
    index.writer(60_000_000, 1).unwrap().merge_all().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_every_line(&index);
}

/// A full build's writer: its merges as it went stop too, what was queued is committed.
#[test]
fn a_cancelled_final_merge_of_a_full_build_keeps_every_commit() {
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(
        dir.path(),
        IndexOptions {
            positions: true,
            keep_marks: false,
        },
    )
    .unwrap();
    let mut w = index.writer_auto().unwrap();
    feed(&mut w, 10);
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(
        w.merge_all_cancellable(Some(&token), None),
        Err(Error::Cancelled)
    ));
    assert!(index.searcher().segment_readers().len() > 1);
    assert_every_line(&index);
    index.writer_auto().unwrap().merge_all().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_every_line(&index);
}

/// A stopped background merge keeps its record, and the next start completes it.
#[test]
fn a_stopped_background_merge_is_finished_later() {
    let dir = tempfile::tempdir().unwrap();
    let index = two_segments(dir.path());
    assert!(index.start_background_merge(None).unwrap());
    index.stop_background_merge();
    assert!(!index.background_merge_running());
    assert_every_line(&index);
    if index.searcher().segment_readers().len() > 1 {
        assert!(
            index.background_merge_pending(),
            "a stopped merge lost its record"
        );
    }
    index.start_background_merge(None).unwrap();
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_every_line(&index);
}

#[test]
fn a_cancelled_sidecar_build_stops_in_the_middle_of_its_terms() {
    const TERMS: u64 = 400_000;
    let build = |stop: u64| {
        let (flag, read) = (AtomicBool::new(false), AtomicU64::new(0));
        let built = build_streamed(
            || {
                Ok((0..TERMS).map(|n| {
                    if read.fetch_add(1, Ordering::Relaxed) + 1 == stop {
                        flag.store(true, Ordering::Relaxed);
                    }
                    Ok(word(n))
                }))
            },
            Some(&flag),
        );
        (built, read.load(Ordering::Relaxed))
    };
    // in the first and in the second read of the terms: at most one block of terms more
    for stop in [100_000, TERMS + 100_000] {
        let (built, read) = build(stop);
        assert!(built.is_err_and(|e| e.0 == BUILD_CANCELLED));
        assert!(
            read >= stop && read <= stop + 65_536,
            "cancelled at term {stop}, read {read}"
        );
    }
}

#[test]
fn a_cancelled_sidecar_build_leaves_the_index_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let index = two_segments(dir.path());
    index.writer(60_000_000, 1).unwrap().merge_all().unwrap();
    index.set_fm_auto_repair(false);
    let files_before = files(dir.path());
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(
        index.build_fm_sidecar_cancellable(Some(&token)),
        Err(Error::Cancelled)
    ));
    assert!(!index.has_fm_sidecar());
    assert_eq!(files(dir.path()), files_before);
    assert_every_line(&index);
    assert!(index.build_fm_sidecar().unwrap());
    assert!(index.has_fm_sidecar());
}

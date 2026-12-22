//! Two processes on one index directory (Otzaria and Kitvei HaKodesh on the
//! same files): the update lock, the open lock, change detection, the
//! background merge restart, the FM sidecar repair and its yield.
//!
//! Each test runs this binary again as the OTHER process: the child runs
//! `child_entry` with `SE_MP_ROLE` naming its part. Parent and child talk
//! through marker files in `SE_MP_CTL`.

use seforim_engine::index::lines::*;
use seforim_engine::index::locks::{open, update};
use seforim_engine::Error;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

fn doc(id: u64, book: u64, text: &str) -> LineDoc {
    LineDoc { line_id: id, position: id, book_id: book, text: text.into(), scope_key: None, no_cross: false, extra: Vec::new() }
}

fn hits(index: &LineIndex, q: &str) -> usize {
    index.search_options(&ftslib_query_syntax::opts_plain(q)).unwrap().hits.len()
}

fn options() -> IndexOptions {
    IndexOptions { positions: true, keep_marks: false }
}

/// A fresh index with `segments` commits of `per` lines each (word `alpha`
/// in every line, plus `w<id>`).
fn build(dir: &Path, segments: u64, per: u64) {
    let index = LineIndex::create_sample(dir, options()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.no_merges();
    let mut id = 1;
    for _ in 0..segments {
        for _ in 0..per {
            w.add(&doc(id, 1, &format!("alpha w{id}"))).unwrap();
            id += 1;
        }
        w.commit(None).unwrap();
    }
    drop(w);
    index.stop_background_merge();
}

fn wait_for(path: &Path, what: &str) {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < Duration::from_secs(120), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn touch(path: &Path) {
    std::fs::write(path, b"1").unwrap();
}

/// Runs this test binary's `child_entry` as another process.
fn spawn(role: &str, dir: &Path, ctl: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["child_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env("SE_MP_ROLE", role)
        .env("SE_MP_DIR", dir)
        .env("SE_MP_CTL", ctl)
        .spawn()
        .unwrap()
}

fn finish(mut child: Child) {
    let status = child.wait().unwrap();
    assert!(status.success(), "the child process failed: {status}");
}

fn kill(mut child: Child) {
    child.kill().unwrap();
    let _ = child.wait();
}

/// `f` retried for a few seconds while it is busy: Windows releases a dead
/// process's file locks shortly after the process ends, not at once.
fn after_death<T>(mut f: impl FnMut() -> seforim_engine::Result<T>) -> T {
    let start = Instant::now();
    loop {
        match f() {
            Ok(v) => return v,
            Err(e) if is_busy(&e) && start.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("index");
    let ctl = tmp.path().join("ctl");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&ctl).unwrap();
    (tmp, dir, ctl)
}

fn is_busy(e: &Error) -> bool {
    matches!(e, Error::Busy(m) if m.starts_with(seforim_engine::index::locks::BUSY_PREFIX))
}

/// The other process. Does nothing unless run by a test as a child.
#[test]
fn child_entry() {
    let Ok(role) = std::env::var("SE_MP_ROLE") else { return };
    let dir = PathBuf::from(std::env::var("SE_MP_DIR").unwrap());
    let ctl = PathBuf::from(std::env::var("SE_MP_CTL").unwrap());
    match role.as_str() {
        // holds the update lock until killed
        "hold" => {
            let _lock = update::take(&dir, update::Phase::Writing, Some("child")).unwrap();
            touch(&ctl.join("ready"));
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        // per-book updates, then the background merge
        "update" => {
            let index = LineIndex::open(&dir).unwrap();
            touch(&ctl.join("ready"));
            for round in 0..20u64 {
                let mut w = index.writer(50_000_000, 1).unwrap();
                w.no_merges();
                let id = 1000 + round;
                w.add(&doc(id, 2, &format!("beta w{id}"))).unwrap();
                w.commit(None).unwrap();
            }
            assert!(index.start_background_merge(None).unwrap());
            index.wait_background_merge().unwrap();
            touch(&ctl.join("done"));
        }
        // replaces the index with the same schema while the parent has it open
        "create-same" => {
            let index = LineIndex::create_sample(&dir, options()).unwrap();
            let mut w = index.writer(50_000_000, 1).unwrap();
            w.add(&doc(1, 1, "gamma")).unwrap();
            w.add(&doc(2, 1, "gamma")).unwrap();
            w.commit(None).unwrap();
            touch(&ctl.join("done"));
        }
        // tries another schema while the parent has it open
        "create-other" => {
            let e = LineIndex::create_sample(&dir, IndexOptions { positions: false, keep_marks: false }).err().expect("busy");
            assert!(is_busy(&e), "{e}");
            touch(&ctl.join("done"));
        }
        // holds the exclusive open lock until killed
        "exclusive" => {
            let _x = open::exclusive(&dir).unwrap().expect("nobody has it open");
            touch(&ctl.join("ready"));
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        // starts the sidecar repair and reports when it yielded
        "repair" => {
            let index = LineIndex::open(&dir).unwrap();
            index.set_fm_auto_repair(true);
            // a leading `*` looks for the sidecar: the repair starts
            let _ = index.search_options(&ftslib_query_syntax::opts_plain("*lph*")).unwrap();
            let start = Instant::now();
            loop {
                if update::owner(&dir).unwrap().is_some_and(|o| o.phase == "sidecar") {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(60), "the repair never took the lock");
                std::thread::sleep(Duration::from_millis(1));
            }
            touch(&ctl.join("ready"));
            while index.fm_sidecar_rebuilding() {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::fs::write(ctl.join("yielded"), index.fm_sidecar_stats().rebuilds_yielded.to_string()).unwrap();
            wait_for(&ctl.join("go"), "go");
        }
        other => panic!("unknown role {other}"),
    }
}

/// Case 1: The update lock is busy across processes (with the owner) and freed
/// at once when its holder dies.
#[test]
fn update_lock_busy_across_processes_and_freed_by_a_crash() {
    let (_tmp, dir, ctl) = dirs();
    let child = spawn("hold", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child's lock");
    let e = update::take(&dir, update::Phase::Writing, None).unwrap_err();
    assert!(is_busy(&e), "{e}");
    assert!(e.to_string().contains(&format!("\"pid\":{}", child.id())), "{e}");
    let owner = update::owner(&dir).unwrap().expect("held");
    assert_eq!(owner.pid, child.id());
    assert_eq!(owner.phase, "writing");
    assert_eq!(owner.host, "child");
    assert!(!owner.here);
    assert!(update::try_take(&dir, update::Phase::Writing).unwrap().is_none());
    kill(child);
    // the OS dropped the lock with the process: no stale lock
    let lock = after_death(|| update::take(&dir, update::Phase::Writing, Some("parent")));
    let owner = update::owner(&dir).unwrap().expect("held here");
    assert!(owner.here);
    assert_eq!(owner.pid, std::process::id());
    drop(lock);
    assert!(update::owner(&dir).unwrap().is_none());
}

/// Case 2: While another process updates: a writer here is busy, and an open
/// does not start a background merge on the multi-segment index.
#[test]
fn a_writer_is_busy_and_open_does_not_merge_during_another_update() {
    let (_tmp, dir, ctl) = dirs();
    build(&dir, 3, 5);
    let child = spawn("hold", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child's lock");
    let index = LineIndex::open(&dir).unwrap();
    assert!(!index.background_merge_running());
    assert_eq!(index.searcher().segment_readers().len(), 3);
    let e = index.writer(50_000_000, 1).err().expect("busy");
    assert!(is_busy(&e), "{e}");
    let e = index.start_background_merge(None).unwrap_err();
    assert!(is_busy(&e), "{e}");
    kill(child);
    let mut w = after_death(|| index.writer(50_000_000, 1));
    w.add(&doc(500, 1, "delta")).unwrap();
    w.commit(None).unwrap();
    assert_eq!(hits(&index, "delta"), 1);
}

/// Case 3: Searches never fail while another process updates and merges; the
/// change shows after `reload_if_changed` (true once, then false).
#[test]
fn searches_run_during_another_update_and_reload_if_changed_follows_it() {
    let (_tmp, dir, ctl) = dirs();
    build(&dir, 1, 20);
    let index = LineIndex::open(&dir).unwrap();
    assert!(!index.changed().unwrap());
    assert!(!index.reload_if_changed().unwrap());
    let child = spawn("update", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child");
    let mut searches = 0;
    while !ctl.join("done").exists() {
        // the old snapshot or a newer one after a reload: never an error
        assert_eq!(hits(&index, "alpha"), 20);
        let _ = index.reload_if_changed().unwrap();
        searches += 1;
    }
    finish(child);
    assert!(searches > 0);
    index.reload_if_changed().unwrap();
    assert!(!index.changed().unwrap());
    assert!(!index.reload_if_changed().unwrap());
    assert_eq!(hits(&index, "beta"), 20);
    assert_eq!(hits(&index, "alpha"), 20);
    assert_eq!(index.searcher().segment_readers().len(), 1);
}

/// Case 4: The sidecar: a repair never runs during another process's update,
/// and a handle on an older snapshot never deletes the newer segment's
/// sidecar (nor rebuilds the old one).
#[test]
fn the_sidecar_repair_waits_for_the_update_lock_and_keeps_newer_sidecars() {
    let (_tmp, dir, ctl) = dirs();
    build(&dir, 1, 50);
    let fmis = |dir: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".fmi"))
            .collect();
        v.sort();
        v
    };
    assert!(fmis(&dir).is_empty());
    // another process holds the update lock: no repair here
    let child = spawn("hold", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child's lock");
    let index = LineIndex::open(&dir).unwrap();
    index.set_fm_auto_repair(true);
    let _ = hits(&index, "*lph*");
    while index.fm_sidecar_rebuilding() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(fmis(&dir).is_empty(), "a repair ran during another process's update");
    kill(child);
    // the handle's sidecar, then another handle replaces the segment
    assert!(after_death(|| index.build_fm_sidecar()));
    let old = fmis(&dir);
    assert_eq!(old.len(), 1);
    let other = LineIndex::open(&dir).unwrap();
    let mut w = other.writer(50_000_000, 1).unwrap();
    w.add(&doc(900, 1, "alpha epsilon")).unwrap();
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    other.wait_background_merge().unwrap();
    assert!(other.build_fm_sidecar().unwrap());
    let new = fmis(&dir);
    assert_eq!(new.len(), 1);
    assert_ne!(new, old);
    // the stale handle searches: its old sidecar is gone, the repair must
    // not rebuild it (nor delete the new one)
    drop(other);
    assert!(index.changed().unwrap());
    let _ = hits(&index, "*lph*");
    while index.fm_sidecar_rebuilding() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fmis(&dir), new);
    assert!(index.reload_if_changed().unwrap());
    assert_eq!(hits(&index, "*psil*"), 1);
    assert_eq!(fmis(&dir), new);
}

/// Case 5: A merge recorded by a process that died restarts at the next open,
/// but only once the update lock is free.
#[test]
fn a_merge_left_by_a_dead_process_restarts_only_when_the_lock_is_free() {
    let (_tmp, dir, ctl) = dirs();
    build(&dir, 3, 5);
    // a process recorded the merge of its update, holds the lock, and dies
    std::fs::write(dir.join("background_merge.json"), "{}").unwrap();
    let child = spawn("hold", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child");
    let index = LineIndex::open(&dir).unwrap();
    assert!(!index.background_merge_running());
    assert!(index.background_merge_pending());
    assert_eq!(index.searcher().segment_readers().len(), 3);
    drop(index);
    kill(child);
    // the open restarts the merge once the lock is free
    let index = LineIndex::open(&dir).unwrap();
    after_death(|| {
        if index.background_merge_pending() && !index.background_merge_running() {
            index.resume_background_merge()?;
            return Err(Error::Busy(format!("{}not yet", seforim_engine::index::locks::BUSY_PREFIX)));
        }
        Ok(())
    });
    index.wait_background_merge().unwrap();
    assert!(!index.background_merge_pending());
    index.reload().unwrap();
    assert_eq!(index.searcher().segment_readers().len(), 1);
    assert_eq!(hits(&index, "alpha"), 15);
}

/// Case 6: Replacing an index another process has open: in place with the same
/// schema (the reader keeps its snapshot until it reloads), busy with
/// another; an open during an exclusive hold fails at once.
#[test]
fn replacing_an_index_open_elsewhere() {
    let (_tmp, dir, ctl) = dirs();
    build(&dir, 2, 5);
    let reader = LineIndex::open(&dir).unwrap();
    // its open merges the two segments under the update lock (a replace
    // meanwhile is busy): let it end
    reader.wait_background_merge().unwrap();
    assert_eq!(hits(&reader, "alpha"), 10);
    finish(spawn("create-other", &dir, &ctl));
    std::fs::remove_file(ctl.join("done")).unwrap();
    finish(spawn("create-same", &dir, &ctl));
    // the old snapshot until the reload, then only the new lines
    assert_eq!(hits(&reader, "alpha"), 10);
    assert!(reader.reload_if_changed().unwrap());
    assert_eq!(hits(&reader, "alpha"), 0);
    assert_eq!(hits(&reader, "gamma"), 2);
    drop(reader);
    // nobody has it open: a wipe takes it
    let fresh = LineIndex::create_sample(&dir, options()).unwrap();
    assert_eq!(hits(&fresh, "gamma"), 0);
    drop(fresh);
    let child = spawn("exclusive", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child's exclusive lock");
    let start = Instant::now();
    let e = LineIndex::open(&dir).err().expect("being replaced");
    assert!(is_busy(&e), "{e}");
    assert!(start.elapsed() < Duration::from_secs(1));
    kill(child);
    after_death(|| LineIndex::open(&dir));
}

/// Case 7: A read-only open writes nothing: no lock file, no merge restart, no
/// sidecar, no garbage collection; writes are refused.
#[test]
fn a_read_only_open_writes_nothing() {
    let (_tmp, dir, _ctl) = dirs();
    build(&dir, 3, 5);
    std::fs::write(dir.join("background_merge.json"), "{}").unwrap();
    for name in [".seforim-open.lock", ".seforim-update.lock"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let listing = |dir: &Path| -> Vec<(String, u64)> {
        let mut v: Vec<(String, u64)> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
            .collect();
        v.sort();
        v
    };
    let before = listing(&dir);
    let index = LineIndex::open_read_only(&dir).unwrap();
    assert!(index.is_read_only());
    assert!(!index.background_merge_running());
    assert_eq!(hits(&index, "alpha"), 15);
    let _ = hits(&index, "*lph*");
    assert!(!index.fm_sidecar_rebuilding());
    assert!(index.writer(50_000_000, 1).is_err());
    assert!(index.start_background_merge(None).is_err());
    assert!(index.build_fm_sidecar().is_err());
    assert!(!index.reload_if_changed().unwrap());
    drop(index);
    assert_eq!(listing(&dir), before);
}

/// Case 8: A taker in another process makes the engine's sidecar repair yield:
/// the repair stops, releases the lock, and the taker gets it within the
/// wait.
#[test]
fn the_sidecar_repair_yields_to_another_process() {
    let (_tmp, dir, ctl) = dirs();
    // a dictionary large enough that the build runs a while
    {
        let index = LineIndex::create_sample(&dir, options()).unwrap();
        let mut w = index.writer(200_000_000, 1).unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut word = || {
            let mut s = String::new();
            for _ in 0..10 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                s.push((b'a' + (seed % 26) as u8) as char);
            }
            s
        };
        for id in 1..=60_000u64 {
            let text = format!("alpha {} {} {} {}", word(), word(), word(), word());
            w.add(&doc(id, 1, &text)).unwrap();
        }
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        index.wait_background_merge().unwrap();
    }
    let child = spawn("repair", &dir, &ctl);
    wait_for(&ctl.join("ready"), "the child's repair");
    let start = Instant::now();
    let lock = update::take(&dir, update::Phase::Writing, None).unwrap();
    assert!(start.elapsed() <= update::YIELD_WAIT + Duration::from_millis(500), "{:?}", start.elapsed());
    wait_for(&ctl.join("yielded"), "the child's report");
    let yielded: usize = std::fs::read_to_string(ctl.join("yielded")).unwrap().parse().unwrap();
    assert_eq!(yielded, 1);
    drop(lock);
    touch(&ctl.join("go"));
    finish(child);
}

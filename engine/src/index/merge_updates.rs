//! The background full merge after an update (issue #29).
//!
//! A per-book update (delete the book's lines, add its new ones, commit)
//! leaves extra segments: every walk then repeats per segment, the hits need
//! a sort and the FM-index sidecar is off. So after an update the host asks
//! for a FULL merge to one segment, run on a background thread at low
//! priority ([`LineIndex::start_background_merge`]); searches keep working on
//! the committed segments meanwhile and switch to the merged one when it is
//! published (atomically). Then the FM sidecar is rebuilt.
//!
//! Two kinds:
//! - a plain merge (no book order): the lines keep their positions;
//! - a REPACK (a book order given): one reordering merge (the re-sort of
//!   [`crate::index::sort`]) that renumbers the positions densely in that book
//!   order. Needed when an update changed a book's line count, added or
//!   removed a book: the host gives the changed books' new lines their
//!   catalog positions in the CURRENT seforim.db numbering, which can
//!   overlap the old numbering of the books after them until the repack
//!   rewrites every position (the hits are sorted by position meanwhile,
//!   since the index has several segments).
//!
//! Restart: the request is recorded in `background_merge.json` beside the
//! index before it starts and removed when it finished. [`LineIndex::open`]
//! restarts it when that file exists or the index has more than one segment
//! (a merge is atomic: a process that ended mid-way left the old segments
//! whole; the partial files go at the next writer's garbage collection).
//!
//! Memory: a plain merge needs what [`crate::LineWriter::merge_all`] needs;
//! a repack the same (see [`crate::index::sort`]). Disk: old and new segment
//! coexist until the publish (about twice the index).
//!
//! One writer per index: [`LineIndex::writer_with`] / [`LineIndex::writer_auto`]
//! stop a running background merge first (a repack stops at its next check;
//! a plain merge already running is waited for, it cannot be interrupted).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};

use crate::index::lines::WriterParts;
use crate::index::locks::update::{self, Phase, UpdateLock};
use crate::search::searcher::CancelToken;
use crate::{Error, LineIndex, Result};

const PENDING_FILE: &str = "background_merge.json";

/// The recorded request.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct Pending {
    /// The repack's book order; None = a plain merge.
    book_order: Option<Vec<u64>>,
    /// The record existed but could not be read (not written to the file):
    /// a merge was pending, its book order (if any) is lost.
    #[serde(skip)]
    unreadable: bool,
}

fn read_pending(dir: &Path) -> Option<Pending> {
    let text = std::fs::read_to_string(dir.join(PENDING_FILE)).ok()?;
    // an unreadable record still means "a merge was pending": a plain
    // merge, and the lost order is reported (the merge's error) once it ends
    Some(serde_json::from_str(&text).unwrap_or(Pending { book_order: None, unreadable: true }))
}

/// The message a merge reports when its record could not be read.
const UNREADABLE_RECORD: &str =
    "the background merge record (background_merge.json) could not be read: merged without a book order; a repack that was recorded must be requested again";

fn write_pending(dir: &Path, pending: &Pending) -> Result<()> {
    let text = serde_json::to_string(pending).map_err(|e| Error::Unsupported(e.to_string()))?;
    // temp + rename, retried on Windows while another handle reads the file
    crate::index::fm_index::file::write_atomic(&dir.join(PENDING_FILE), text.as_bytes())?;
    Ok(())
}

pub(crate) fn remove_pending(dir: &Path) {
    let _ = crate::index::fm_index::file::remove_file(&dir.join(PENDING_FILE));
}

struct Running {
    cancel: CancelToken,
    done: Arc<Done>,
    handle: JoinHandle<()>,
}

/// Set (and signalled) by a merge thread when its run ended.
#[derive(Default)]
struct Done {
    ended: Mutex<bool>,
    signal: std::sync::Condvar,
}

impl Done {
    fn set(&self) {
        *self.ended.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.signal.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.ended.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait(&self) {
        let mut ended = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        while !*ended {
            ended = self.signal.wait(ended).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// The background merge of one index DIRECTORY, shared by every
/// [`LineIndex`] handle on it in this process: a merge left running by a
/// dropped handle (a plain merge cannot be interrupted) is still stopped or
/// waited for by the next handle's writer, never a lock error.
pub(crate) fn scheduler_for(dir: &Path) -> Arc<Scheduler> {
    use std::collections::HashMap;
    use std::sync::Weak;
    static ALL: Mutex<Option<HashMap<std::path::PathBuf, Weak<Scheduler>>>> = Mutex::new(None);
    let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let map = all.get_or_insert_with(HashMap::new);
    map.retain(|_, w| w.strong_count() > 0);
    if let Some(s) = map.get(&key).and_then(Weak::upgrade) {
        s.handles.fetch_add(1, Ordering::AcqRel);
        return s;
    }
    let s = Arc::new(Scheduler::default());
    s.handles.fetch_add(1, Ordering::AcqRel);
    map.insert(key, Arc::downgrade(&s));
    s
}

/// The background merge of an index directory (see [`scheduler_for`]).
#[derive(Default)]
pub(crate) struct Scheduler {
    running: Mutex<Option<Running>>,
    /// The open [`LineIndex`] handles on the directory (each counted once by
    /// [`scheduler_for`], released by [`Self::release_handle`]).
    handles: std::sync::atomic::AtomicUsize,
    /// The last finished run's error (None = ok or none ran).
    last_error: Arc<Mutex<Option<String>>>,
}

impl Scheduler {
    /// Cancels a running merge and waits for its thread.
    pub(crate) fn stop(&self) {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(r) = running {
            r.cancel.cancel();
            let _ = r.handle.join();
        }
    }

    /// A handle on the directory was dropped: the LAST one cancels a
    /// running merge without waiting for it (issue #55 item 82: a merge
    /// keeps running while any handle on its directory is open).
    pub(crate) fn release_handle(&self) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        if let Some(r) = self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            r.cancel.cancel();
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|r| !r.done.is_set())
    }

    /// Waits for a running merge to end and returns the last run's error.
    /// The merge stays registered while it is waited for (issue #55 item
    /// 83): other threads still see it running, and [`Self::stop`] or a
    /// writer's open still stop it.
    fn wait(&self) -> Option<String> {
        let done = self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| r.done.clone());
        if let Some(done) = done {
            done.wait();
            // the ended run's thread is joined by whoever takes it first
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if running.as_ref().is_some_and(|r| Arc::ptr_eq(&r.done, &done)) {
                let r = running.take().expect("checked above");
                drop(running);
                let _ = r.handle.join();
            }
        }
        self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `lock`: the update lock the merge holds until it ends (its sidecar
    /// build included).
    /// `warning`: reported as the run's error when the merge itself succeeds.
    fn spawn(self: &Arc<Self>, parts: WriterParts, order: Option<Vec<u64>>, lock: UpdateLock, warning: Option<String>) -> Result<()> {
        let keep = self.clone();
        let cancel = CancelToken::new();
        let done = Arc::new(Done::default());
        let last_error = self.last_error.clone();
        *last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let (c, d) = (cancel.clone(), done.clone());
        let handle = std::thread::Builder::new()
            .name("seforim background merge".into())
            .spawn(move || {
                let result = run(&parts, order.as_deref(), &c);
                match result {
                    Ok(()) => {
                        remove_pending(parts.dir());
                        *last_error.lock().unwrap_or_else(|p| p.into_inner()) = warning;
                    }
                    // cancelled: the record stays, the next open or request restarts it
                    Err(Error::Cancelled) => {}
                    Err(e) => *last_error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string()),
                }
                // the update lock goes before the merge counts as done
                drop(lock);
                d.set();
                // keeps the scheduler (and so the per-directory entry) alive while it runs
                drop(keep);
            })?;
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running { cancel, done, handle });
        Ok(())
    }
}

/// The merge itself, on the background thread.
fn run(parts: &WriterParts, order: Option<&[u64]>, cancel: &CancelToken) -> Result<()> {
    // this thread (the sidecar build) and the writer's merge thread run in
    // the OS background mode
    let _background = tantivy::indexer::BackgroundPriority::enter();
    CancelToken::check(Some(cancel))?;
    const HEAP: usize = 15_000_000;
    let writer = parts.writer_with(HEAP, 1, true, Phase::Merging)?;
    match order {
        // the re-sort commits, merges, publishes and rebuilds the sidecar
        Some(order) => {
            writer.resort_and_close(order, Some(cancel.clone()), None)?;
        }
        None => {
            if parts.num_segments()? > 1 {
                writer.merge_all_in_background()?;
                // the merged-away files: a writer collects them when it opens
                drop(parts.writer_with(HEAP, 1, true, Phase::Merging)?);
            } else {
                drop(writer);
            }
            // a stop asked during the merge ends the run here: the sidecar
            // is left to the repair (issue #55 item 90; the record stays,
            // the next open finds one segment and removes it)
            CancelToken::check(Some(cancel))?;
            if parts.num_segments()? == 1 {
                parts.build_fm_sidecar(Some(cancel))?;
            }
        }
    }
    Ok(())
}

impl LineIndex {
    /// Starts the background full merge (issue #29; see
    /// [`crate::index::merge_updates`]). `book_order` = None: a plain merge to one
    /// segment (nothing to do on one segment); Some: a repack in that book
    /// order (the re-sort's rules: every book keeps its lines' order and
    /// spacing, books not listed go last in their old order), run even on one
    /// segment. A repack recorded earlier and not finished is kept when a
    /// plain merge is asked. A merge already running is stopped first (a
    /// repack at its next check, a plain merge waited for). Returns at once;
    /// false when there is nothing to do. The request is recorded beside the
    /// index, so an interrupted merge restarts at the next open.
    ///
    /// The merge holds the directory's update lock until it ends
    /// ([`crate::index::locks::update`]): [`crate::Error::Busy`] while
    /// another process holds it.
    pub fn start_background_merge(&self, book_order: Option<Vec<u64>>) -> Result<bool> {
        self.refuse_read_only()?;
        self.bg.stop();
        let lock = update::take(&self.dir, Phase::Merging, None)?;
        self.start_locked(book_order, lock)
    }

    /// [`Self::start_background_merge`] with the update lock taken.
    fn start_locked(&self, book_order: Option<Vec<u64>>, lock: UpdateLock) -> Result<bool> {
        let recorded = read_pending(&self.dir);
        let lost = book_order.is_none() && recorded.as_ref().is_some_and(|p| p.unreadable);
        let order = book_order.or_else(|| recorded.and_then(|p| p.book_order));
        if order.is_none() && self.index.searchable_segment_ids()?.len() <= 1 {
            if lost {
                *self.bg.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(UNREADABLE_RECORD.into());
            }
            // nothing to merge; the sidecar repair covers a missing sidecar
            remove_pending(&self.dir);
            return Ok(false);
        }
        write_pending(&self.dir, &Pending { book_order: order.clone(), unreadable: false })?;
        self.bg.spawn(self.parts(), order, lock, lost.then(|| UNREADABLE_RECORD.to_string()))?;
        Ok(true)
    }

    /// Records a background merge WITHOUT starting it (issue #29): a host that
    /// is about to write an update needing a repack records it first, so a
    /// process that ends mid-update still repacks at the next open (or at the
    /// next [`Self::start_background_merge`], which picks the record up).
    /// `book_order` None keeps a recorded order (or records a plain merge).
    pub fn record_background_merge(&self, book_order: Option<Vec<u64>>) -> Result<()> {
        self.refuse_read_only()?;
        // a merge finishing now would remove the new record
        self.bg.stop();
        // the record is the update lock holder's
        let _lock = update::take(&self.dir, Phase::Writing, None)?;
        let order = book_order.or_else(|| read_pending(&self.dir).and_then(|p| p.book_order));
        write_pending(&self.dir, &Pending { book_order: order, unreadable: false })
    }

    /// Restarts a background merge that did not finish (its record exists)
    /// or one the index needs (more than one segment). [`LineIndex::open`]
    /// calls it. Returns true when one started.
    ///
    /// Never while another process holds the update lock (that process
    /// merges when its update ends): false then.
    pub fn resume_background_merge(&self) -> Result<bool> {
        if self.read_only {
            return Ok(false);
        }
        let pending = read_pending(&self.dir).is_some();
        if !pending && self.index.searchable_segment_ids()?.len() <= 1 {
            return Ok(false);
        }
        // a merge this process already runs on the directory (started
        // through another handle) goes on undisturbed (issue #55 item 81)
        if self.bg.is_running() {
            return Ok(false);
        }
        let Some(lock) = update::try_take(&self.dir, Phase::Merging)? else { return Ok(false) };
        self.start_locked(None, lock)
    }

    /// True while the background merge runs.
    pub fn background_merge_running(&self) -> bool {
        self.bg.is_running()
    }

    /// True when a background merge is recorded and not finished (running,
    /// cancelled, failed, or interrupted by the end of the process).
    pub fn background_merge_pending(&self) -> bool {
        read_pending(&self.dir).is_some()
    }

    /// Waits for the background merge (if any) and returns its error.
    pub fn wait_background_merge(&self) -> Result<()> {
        match self.bg.wait() {
            None => Ok(()),
            Some(e) => Err(Error::Unsupported(format!("background merge failed: {e}"))),
        }
    }

    /// Stops the background merge (a repack at its next check; a plain merge
    /// already running is waited for). Its record stays: the next open or
    /// request restarts it.
    pub fn stop_background_merge(&self) {
        self.bg.stop();
    }
}

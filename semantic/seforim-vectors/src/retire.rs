//! Giving up a vector set's fallback generation (otzaria_search_engine 7.6.1
//! `retirePreviousSemanticGeneration` / `retirePreviousOpenedSemanticGeneration`, the
//! sidecar's `segment_set::retire_previous` and `retire_previous_for_open_generation`).
//!
//! Under the set's lock (waited for up to a second, as Otzaria's `SET_LOCK_WAIT`), the live
//! generation (`CURRENT`) is opened and every block of its segments verified; only then is
//! `PREVIOUS` removed and the garbage (generations and segments no pointer names) collected.
//! A crash at any point leaves `CURRENT` as it was, so the set opens. Nothing is changed by a
//! refusal: `missing` (nothing installed), `corrupt` (the live generation does not open or
//! fails its checksums: the fallback is all the set serves, and it is kept), `busy` (another
//! install or compaction holds the lock), or a cancel before `PREVIOUS` is removed.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{collect_garbage, fail, read_generation, read_pointer, sync_dir, verify_blocks, condemned, Kind, SetLock};
use crate::set::SegmentSet;
use crate::{Error, Result};

/// Otzaria's `SET_LOCK_WAIT`: how long a retire waits for an install or compaction.
const SET_LOCK_WAIT: Duration = Duration::from_secs(1);

/// Otzaria's `SemanticGenerationRetireReport` (JSON at the C ABI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireReport {
    /// The live generation, which opened and stays.
    pub generation: u64,
    /// Whether the fallback generation was given up; `false` when there was none (or, for
    /// [`retire_previous_for_open_generation`], when `CURRENT` is not the opened one).
    pub retired: bool,
    /// The generation given up; None when there was none, or its pointer did not read.
    pub retired_generation: Option<u64>,
    /// What was removed from the set's segments and generations. A file a reader still maps
    /// (Windows) stays for a later install or compaction, and is not counted.
    pub bytes_freed: u64,
}

/// `segment_set::retire_previous`: gives up `PREVIOUS` once `CURRENT` opened and verified.
pub fn retire_previous(dir: &Path, cancel: Option<&AtomicBool>) -> Result<RetireReport> {
    retire(dir, None, cancel)
}

/// `segment_set::retire_previous_for_open_generation`: as [`retire_previous`], only when
/// `CURRENT` is `opened` (the generation a session serves); another `CURRENT` leaves the
/// fallback and reports `retired: false`. The comparison, the verification and the removal
/// share the set's lock.
pub fn retire_previous_for_open_generation(dir: &Path, opened: u64, cancel: Option<&AtomicBool>) -> Result<RetireReport> {
    retire(dir, Some(opened), cancel)
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// The lock, waited for up to [`SET_LOCK_WAIT`] (Otzaria's `waiting_for_set_lock`).
fn take_lock(dir: &Path, cancel: Option<&AtomicBool>) -> Result<SetLock> {
    let started = Instant::now();
    loop {
        match SetLock::take(dir) {
            Err(e) if super::error_kind(&e) == Some(Kind::Busy) && started.elapsed() < SET_LOCK_WAIT => {
                if cancelled(cancel) {
                    return Err(Error::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            other => return other,
        }
    }
}

/// Bytes of every generation directory and segment file of the set.
fn footprint(dir: &Path) -> u64 {
    fn tree(path: &Path) -> u64 {
        let Ok(entries) = fs::read_dir(path) else { return 0 };
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => tree(&e.path()),
                Ok(_) => e.metadata().map_or(0, |m| m.len()),
                Err(_) => 0,
            })
            .sum()
    }
    let gens: u64 = fs::read_dir(dir)
        .map(|it| it.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("gen-")).map(|e| tree(&e.path())).sum())
        .unwrap_or(0);
    gens + tree(&dir.join("segments"))
}

fn retire(dir: &Path, opened: Option<u64>, cancel: Option<&AtomicBool>) -> Result<RetireReport> {
    let missing = || fail(Kind::Missing, format!("no semantic vectors are installed at {}", dir.display()));
    if !dir.is_dir() {
        return Err(missing());
    }
    let _lock = take_lock(dir, cancel)?;
    let current = read_pointer(dir, "CURRENT");
    let previous = read_pointer(dir, "PREVIOUS");
    if matches!((&current, &previous), (Ok(None), Ok(None))) {
        if dir.join("manifest.json").is_file() {
            return Err(fail(Kind::Incompatible, format!("{} holds a version-1 artifact, which this build does not read", dir.display())));
        }
        return Err(missing());
    }
    let live_fails = |why: String| fail(Kind::Corrupt, format!("the live generation does not open ({why}); the one before it is kept"));
    let pointer = match current {
        Ok(Some(p)) => p,
        Ok(None) => return Err(live_fails("there is no CURRENT".into())),
        Err(()) => return Err(live_fails("CURRENT does not read".into())),
    };
    let unchanged = |retired_generation| RetireReport { generation: pointer.generation, retired: false, retired_generation, bytes_freed: 0 };
    if opened.is_some_and(|g| g != pointer.generation) {
        // Not the generation the session serves: nothing to verify, nothing changes.
        return Ok(unchanged(None));
    }
    let document = read_generation(dir, &pointer).ok_or_else(|| live_fails(format!("its set.json, gen {}, does not read", pointer.generation)))?;
    if let Some(s) = document.segments.iter().find(|s| condemned(dir, &s.id, &s.sha256)) {
        return Err(live_fails(format!("segment {} was found damaged", s.id)));
    }
    {
        let set = SegmentSet::open(dir).map_err(|e| live_fails(e.to_string()))?;
        if set.generation() != pointer.generation || set.recovered() {
            return Err(live_fails(format!("generation {} opened instead of {}", set.generation(), pointer.generation)));
        }
        for segment in set.parts().0 {
            verify_blocks(segment.bytes(), cancel).map_err(|e| match e {
                Error::Cancelled => Error::Cancelled,
                e => live_fails(e.to_string()),
            })?;
        }
    }
    let retired_generation = match previous {
        Ok(None) => return Ok(unchanged(None)),
        Ok(Some(p)) => Some(p.generation),
        Err(()) => None,
    };
    if cancelled(cancel) {
        return Err(Error::Cancelled);
    }
    let before = footprint(dir);
    fs::remove_file(dir.join("PREVIOUS"))?;
    sync_dir(dir)?;
    collect_garbage(dir);
    let after = footprint(dir);
    Ok(RetireReport { generation: pointer.generation, retired: true, retired_generation, bytes_freed: before.saturating_sub(after) })
}

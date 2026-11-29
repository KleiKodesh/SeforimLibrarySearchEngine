//! BUILD EXPERIMENTS ONLY (the `buildexp` workflow): environment switches
//! that turn one index-build cost off at a time, to measure its share. All
//! are OFF unless the variable is set; nothing in the engine's defaults or
//! behaviour changes without them. Not for production use: an index built
//! with `SEFORIM_EXP_NO_SORT` or `SEFORIM_EXP_MERGE_SEGMENTS` > 1 is not in
//! catalog order on disk / has no FM sidecar (searches still run, slower).
//!
//! - `SEFORIM_EXP_NORMAL_PRIORITY=1`: the auto writer's threads and the
//!   host's background sections stay at normal OS priority.
//! - `SEFORIM_EXP_NO_SORT=1`: a new index is created without `sort_by_field`.
//! - `SEFORIM_EXP_MERGE_SEGMENTS=N`: `merge_all` stops at N segments
//!   (consecutive groups merged), not 1.
//! - `SEFORIM_EXP_PAR_PREP=1`: lines are buffered and their documents built
//!   on all cores (rayon) before `add_document`, not one by one on the
//!   feeding thread.
//! - `SEFORIM_EXP_ONE_THREAD=1`: the auto writer uses ONE indexing thread
//!   (its budget is the auto rule's for one thread, at most 512 MB), so each
//!   segment holds a contiguous run of catalog positions (the host feeds in
//!   position order) and the segments are disjoint.
//! - `SEFORIM_EXP_MERGE_AS_YOU_GO=1`: no merge policy; after every commit the
//!   writer itself merges runs of 4 ADJACENT segments (by position range) of
//!   the same size level (log base 4 of the docs), in the background at
//!   normal priority, so with disjoint segments every merge takes tantivy's
//!   stacked path; the final merge joins the few that remain.
//! - `SEFORIM_EXP_DISJOINT=1`: both of the above.
//! - `SEFORIM_EXP_NO_IDENTITY_SHORTCUT=1`: tantivy's identity-remap shortcut
//!   (`IndexWriterOptions::skip_identity_remap`, on by default) is turned off.
//!
//! RAM experiments (the `buildexp` workflow's memory columns):
//! - `SEFORIM_EXP_READ_MODE=seq|trim|buffered`: how index files are read
//!   (see [`crate::exp_dir`]): mmap with `MADV_SEQUENTIAL` (unix), mmap with
//!   the pages dropped from the working set every 500 ms, or positional
//!   reads into heap buffers.
//! - `SEFORIM_EXP_RELEASE_HEAP=1`: before the final merge and again before
//!   the FM sidecar, the allocator returns freed memory to the OS (glibc
//!   `malloc_trim(0)` on Linux, `HeapCompact` of the process heap on Windows).
//! - `SEFORIM_EXP_BUDGET_MB=N`: the auto writer's idle budget per thread is
//!   capped at N MB (default cap 512 MB).

use std::sync::OnceLock;

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

pub fn normal_priority() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_NORMAL_PRIORITY"))
}

pub fn no_sort() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_NO_SORT"))
}

pub fn par_prep() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_PAR_PREP"))
}

/// Segments `merge_all` merges down to (1 = the default).
pub fn merge_segments() -> usize {
    static V: OnceLock<usize> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("SEFORIM_EXP_MERGE_SEGMENTS").ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1)
    })
}

pub fn one_thread() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_ONE_THREAD") || flag("SEFORIM_EXP_DISJOINT"))
}

pub fn merge_as_you_go() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_MERGE_AS_YOU_GO") || flag("SEFORIM_EXP_DISJOINT"))
}

pub fn no_identity_shortcut() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| flag("SEFORIM_EXP_NO_IDENTITY_SHORTCUT"))
}

/// `SEFORIM_EXP_READ_MODE` (unset or unknown = None: plain mmap).
pub fn read_mode() -> Option<crate::exp_dir::ReadMode> {
    use crate::exp_dir::ReadMode;
    static V: OnceLock<Option<ReadMode>> = OnceLock::new();
    *V.get_or_init(|| match std::env::var("SEFORIM_EXP_READ_MODE").ok()?.as_str() {
        "seq" => Some(ReadMode::Seq),
        "trim" => Some(ReadMode::Trim),
        "buffered" => Some(ReadMode::Buffered),
        _ => None,
    })
}

/// `SEFORIM_EXP_BUDGET_MB`: the idle budget cap per thread, in bytes.
pub fn budget_cap() -> Option<usize> {
    static V: OnceLock<Option<usize>> = OnceLock::new();
    *V.get_or_init(|| {
        let mb: usize = std::env::var("SEFORIM_EXP_BUDGET_MB").ok()?.parse().ok()?;
        (mb > 0).then(|| mb * 1_000_000)
    })
}

/// `SEFORIM_EXP_RELEASE_HEAP=1`: hands freed heap memory back to the OS
/// (a no-op without the variable). Returns true when it ran.
pub fn release_heap() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    if !*V.get_or_init(|| flag("SEFORIM_EXP_RELEASE_HEAP")) {
        return false;
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(windows)]
    unsafe {
        winapi::um::heapapi::HeapCompact(winapi::um::heapapi::GetProcessHeap(), 0);
    }
    true
}

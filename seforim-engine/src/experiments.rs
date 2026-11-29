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

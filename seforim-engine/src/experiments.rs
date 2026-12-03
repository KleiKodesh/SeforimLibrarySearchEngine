//! BUILD A/B ONLY (the `buildexp` / `memexp` workflows): one environment
//! switch that brings back the full-build behaviour before the disjoint
//! build became the default (2026-11-30), so a workflow can time both in one
//! run. Off unless the variable is set; never for production use.
//!
//! - `SEFORIM_EXP_LEGACY_BUILD=1`: the auto writer uses one indexing thread
//!   per core in the OS background mode with tantivy's default merge policy
//!   and a 512 MB budget cap per thread, no mapping trimmer and no heap
//!   release; the hosts (C# demo) also put their feeding threads in the
//!   background mode and keep the 64 MB SQLite cache with mmap. The commit
//!   interval is the host's argument (`--lines-per-commit 20000`).

use std::sync::OnceLock;

pub fn legacy_build() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var_os("SEFORIM_EXP_LEGACY_BUILD").is_some_and(|v| !v.is_empty() && v != "0")
    })
}

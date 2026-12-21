//! The engine's native library with SeforimSemanticSearch (opt-in, not shipped: see Cargo.toml).
//! Every engine-ffi export, plus the se_sss_* C ABI and combined search (se_sss_combined_*).

pub use engine_ffi::*;

mod sss;
pub use sss::*;

mod combined;
pub use combined::*;

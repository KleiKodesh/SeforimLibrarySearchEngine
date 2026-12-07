//! Otzaria's usage over the engine's PUBLIC API (CLAUDE.md "RUST = CAPABILITIES,
//! HOSTS = USAGE", decision 2). The core (`seforim-engine`) never depends on this
//! crate; `engine-ffi` links it behind its `otzaria` feature (on by default).
//!
//! Stage 2: the chunk-recipe columns (`chunk_key`, `line_hash`, `text_hash`,
//! `line_check`), written through the writer's generic [`seforim_engine::LineHook`].

pub(crate) use seforim_engine as engine;

pub mod chunk_columns;

pub use chunk_columns::{install, line_hashes, set_book_chunk_keys, ChunkColumns};

//! Otzaria's usage over the engine's PUBLIC API (CLAUDE.md "RUST = CAPABILITIES,
//! HOSTS = USAGE", decision 2). The core (`seforim-engine`) never depends on this
//! crate; `engine-ffi` links it behind its `otzaria` feature (on by default).
//!
//! Stage 2: the chunk-recipe columns (`chunk_key`, `line_hash`, `text_hash`,
//! `line_check`), written through the writer's generic [`seforim_engine::LineHook`].
//! Stage 3: Otzaria's text and query helpers ([`text`], moved out of hebrew-fts).
//! Stage 4: the semantic resolver and semantic search over Otzaria's vector set
//! ([`semantic`]: the vector set kept as the index's extension, semantic-only
//! search, the resolver as the core hybrid session's semantic side).

pub(crate) use seforim_engine as engine;

pub mod chunk_columns;
/// Stage 5: Otzaria's hybrid session (fusion, retrieval modes, lexical fallback).
pub mod hybrid;
/// Stage 4: semantic search over Otzaria's vector set.
pub mod semantic;
pub(crate) mod semantic_moves;
pub mod semantic_resolver;
/// Stage 3: Otzaria's text and query helpers (otzaria_search_engine 7.2.0).
pub mod text;

pub use chunk_columns::{install, line_hashes, set_book_chunk_keys, ChunkColumns};

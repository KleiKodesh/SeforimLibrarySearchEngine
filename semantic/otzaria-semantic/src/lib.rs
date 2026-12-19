//! Semantic search over the engine's line index, kept apart from the full-text engine (`semantic/`, to move to
//! its own repo later). Moved out of `otzaria-compat`: the chunk-recipe columns (`chunk_key`, `line_hash`,
//! `text_hash`, `line_check`, written through the writer's generic [`seforim_engine::LineHook`]), semantic
//! search over Otzaria's vector set ([`semantic`]: the set kept as the index's extension, the resolver as the
//! core hybrid session's semantic side), Otzaria's hybrid session ([`hybrid`]) and the passage highlights
//! ([`semantic_highlight`]). Otzaria's text helpers stay in `otzaria-compat`.

pub(crate) use otzaria_compat::text;
pub(crate) use seforim_engine as engine;

pub mod chunk_columns;
/// Otzaria's hybrid session (fusion, retrieval modes, lexical fallback).
pub mod hybrid;
/// Otzaria's `semantic_nearest`: the lines nearest to one or more points.
pub mod nearest;
/// Semantic search over Otzaria's vector set.
pub mod semantic;
pub(crate) mod semantic_moves;
pub mod semantic_resolver;
/// Semantic passage highlights (clauses cut and marked; the host embeds them).
pub mod semantic_highlight;

pub use chunk_columns::{install, line_hashes, set_book_chunk_keys, ChunkColumns};

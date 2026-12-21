//! Otzaria's usage over the engine's PUBLIC API (CLAUDE.md "RUST = CAPABILITIES,
//! HOSTS = USAGE", decision 2). The core (`seforim-engine`) never depends on this
//! crate; `engine-ffi` links it behind its `otzaria` feature (on by default).
//!
//! Stage 3: Otzaria's text and query helpers ([`text`], moved out of the engine's Hebrew text layer).
//! Stages 2, 4 and 5 (chunk columns, semantic search, hybrid session) moved on to
//! `semantic/otzaria-semantic` (2026-12-17), with the passage highlights.



/// Stage 3: Otzaria's text and query helpers (otzaria_search_engine 7.2.0).
pub mod text;

//! Otzaria's text and query helpers (otzaria_search_engine 7.2.0), ported verbatim so
//! their results are byte-identical to the old engine's: query sanitizing,
//! the user-regex plan and its in-book display matcher, and the book `textHash`. Otzaria's
//! display highlight patterns are gone: hosts highlight from the engine's own marks.
#![allow(dead_code, clippy::all)]

mod api;
pub use api::*;

mod fingerprint;
pub use fingerprint::{book_content_fingerprint, BookNoteRow};
pub(crate) mod gap_phrase;
pub(crate) mod hebrew_query;
pub(crate) mod hebrew_tokenizer;
pub(crate) mod highlight_matcher;
pub(crate) mod inline_notes;

pub mod smart_query;
pub mod unicode_alnum;

/// otzaria_search_engine `api::search_engine::MAX_TOKEN_BYTES`.
pub(crate) const MAX_TOKEN_BYTES: usize = 128;

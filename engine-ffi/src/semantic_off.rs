//! Built without the `otzaria` feature: semantic search (otzaria-compat) is
//! not linked. The C ABI keeps its symbols: the vector set calls answer an
//! error, no set is ever open, and a hybrid session runs Otzaria's lexical
//! fallback (no semantic side).

use std::path::Path;

use seforim_engine::semantic::{HybridOptions, HybridSession, SemanticOptions};
use seforim_engine::{CancelToken, Error, LineIndex, Result};

const OFF: &str = "built without the otzaria feature (semantic search)";

/// A host row (as otzaria-compat's), read and dropped.
#[allow(dead_code)]
pub struct HostRow {
    pub line_id: u64,
    pub raw: Vec<u8>,
    pub notes: Vec<seforim_vectors::chunker::BookNote>,
}

pub trait SemanticIndex {
    fn open_vectors(&self, path: &Path) -> Result<()>;
    fn close_vectors(&self) {}
    fn semantic_library_changed(&self) {}
    fn add_semantic_rows(&self, rows: Vec<HostRow>) -> Result<()>;
    fn vector_info(&self) -> Result<Option<()>> {
        Ok(None)
    }
    fn semantic_search(&self, query: &[f32], options: &SemanticOptions, cancel: Option<&CancelToken>) -> Result<()>;
    fn hybrid(&self, query: &str, vector: &[f32], options: HybridOptions) -> Result<HybridSession>;
}

impl SemanticIndex for LineIndex {
    fn open_vectors(&self, path: &Path) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {}", path.display())))
    }
    fn add_semantic_rows(&self, rows: Vec<HostRow>) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {} rows", rows.len())))
    }
    fn semantic_search(&self, query: &[f32], options: &SemanticOptions, _cancel: Option<&CancelToken>) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {} dims, k {}", query.len(), options.k)))
    }
    fn hybrid(&self, query: &str, vector: &[f32], options: HybridOptions) -> Result<HybridSession> {
        self.hybrid_session(query, vector, options, None)
    }
}

pub trait HybridRows {
    fn add_rows(&mut self, rows: Vec<HostRow>) -> Result<()>;
}

impl HybridRows for HybridSession {
    /// No semantic side: nothing asks for rows.
    fn add_rows(&mut self, _rows: Vec<HostRow>) -> Result<()> {
        Ok(())
    }
}

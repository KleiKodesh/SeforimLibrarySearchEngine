//! Built without the `otzaria` feature: semantic search and the hybrid
//! session (otzaria-compat) are not linked. The C ABI keeps its symbols: the
//! vector set calls answer an error, no set is ever open, and
//! `se_hybrid_open` fails (no session can exist; the lexical side alone is
//! the core's generic BM25 window, `LineIndex::bm25_window`, not exported).

use std::path::Path;

use seforim_engine::{CancelToken, Error, LineIndex, Result};

const OFF: &str = "built without the otzaria feature (semantic search)";

/// The options JSON, read and dropped.
pub type SemanticOptions = serde_json::Value;
/// The options JSON, read and dropped.
pub type HybridOptions = serde_json::Value;
/// The options JSON, read and dropped.
pub type NearestOptions = serde_json::Value;

/// A host row (as otzaria-compat's), read and dropped.
#[allow(dead_code)]
pub struct HostRow {
    pub line_id: u64,
    pub raw: Vec<u8>,
    pub notes: Vec<seforim_vectors::chunker::BookNote>,
}

/// No hybrid session can be opened: uninhabited.
pub enum HybridSession {}

pub enum HybridStep {
    Page(serde_json::Value),
    NeedTexts(Vec<u64>),
    NeedRows(Vec<u64>),
}

pub enum HybridWindowStep {
    Window(serde_json::Value),
    NeedTexts(Vec<u64>),
    NeedRows(Vec<u64>),
}

impl HybridSession {
    pub fn page(&mut self, _offset: u32, _limit: u32, _cancel: Option<&CancelToken>) -> Result<HybridStep> {
        match *self {}
    }
    pub fn window(&mut self, _window: u32, _cancel: Option<&CancelToken>) -> Result<HybridWindowStep> {
        match *self {}
    }
    pub fn add_texts(&mut self, _texts: impl IntoIterator<Item = (u64, String)>) {
        match *self {}
    }
    pub fn set_vector(&mut self, _vector: &[f32]) -> Result<()> {
        match *self {}
    }
    pub fn set_lexical_count(&mut self, _on: bool) {
        match *self {}
    }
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
    fn hybrid_cancellable(&self, query: &str, vector: &[f32], options: HybridOptions, cancel: Option<&CancelToken>) -> Result<HybridSession>;
    fn semantic_nearest(&self, points: &[Vec<f32>], options: &NearestOptions, cancel: Option<&CancelToken>) -> Result<()>;
}

impl SemanticIndex for LineIndex {
    fn open_vectors(&self, path: &Path) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {}", path.display())))
    }
    fn add_semantic_rows(&self, rows: Vec<HostRow>) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {} rows", rows.len())))
    }
    fn semantic_search(&self, query: &[f32], _options: &SemanticOptions, _cancel: Option<&CancelToken>) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: {} dims", query.len())))
    }
    fn hybrid_cancellable(&self, query: &str, vector: &[f32], _options: HybridOptions, _cancel: Option<&CancelToken>) -> Result<HybridSession> {
        Err(Error::Unsupported(format!("{OFF}: hybrid search ({} bytes, {} dims)", query.len(), vector.len())))
    }
    fn semantic_nearest(&self, points: &[Vec<f32>], _options: &NearestOptions, _cancel: Option<&CancelToken>) -> Result<()> {
        Err(Error::Unsupported(format!("{OFF}: nearest ({} points)", points.len())))
    }
}

pub trait HybridRows {
    fn add_rows(&mut self, rows: Vec<HostRow>) -> Result<()>;
}

impl HybridRows for HybridSession {
    fn add_rows(&mut self, _rows: Vec<HostRow>) -> Result<()> {
        match *self {}
    }
}

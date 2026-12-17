//! Query to vector for semantic search: one source's ONNX query model, its settings file and its tokenizer.
//!
//! - [`otzaria_query`]: Otzaria's model folder (`model.json`, `tokenizer.json`, the graph), as Otzaria embeds a
//!   query (recipe.rs + onnx_backend.rs): normalization and role prefix of model.json, truncation to
//!   `query_max_tokens`, the first output L2-normalized in f32.
//! - [`pardes_query`]: Pardes's model folder (`pardes-model.json`): `pardes-clean-1`, the query prefix, the named
//!   output; format 2 joins several models through a projection (Pardes's JointEmbeddingProvider.kt).
//!
//! Shared: [`onnx_runner`] (session, inputs by name) and [`query_tokenizer`] (HF `tokenizer.json`). The host
//! supplies the ONNX Runtime library path ([`init_runtime`]); nothing here downloads or links a runtime.

pub mod onnx_runner;
pub mod otzaria_query;
pub mod pardes_query;
pub mod query_tokenizer;

use std::path::Path;

pub use onnx_runner::init_runtime;

/// Any error of this crate, as text for the host.
#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn err<E: std::fmt::Display>(context: &str) -> impl FnOnce(E) -> Error + '_ {
    move |e| Error(format!("{context}: {e}"))
}

/// A query model of any source, opened from its folder.
pub enum QueryModel {
    Otzaria(otzaria_query::OtzariaQueryModel),
    Pardes(pardes_query::PardesQueryModel),
}

impl QueryModel {
    /// Opens a model folder by the settings file it holds: `model.json` (Otzaria; `graph` names the ONNX file,
    /// Otzaria keeps several) or `pardes-model.json` (Pardes). [`init_runtime`] must have run first.
    pub fn open(dir: &Path, graph: Option<&str>) -> Result<Self> {
        if dir.join(pardes_query::MANIFEST_FILE).is_file() {
            return Ok(Self::Pardes(pardes_query::PardesQueryModel::open(dir)?));
        }
        if dir.join(otzaria_query::IDENTITY_FILE).is_file() {
            let graph = graph.ok_or_else(|| Error("an Otzaria model folder needs the name of its ONNX graph".into()))?;
            return Ok(Self::Otzaria(otzaria_query::OtzariaQueryModel::open(dir, graph)?));
        }
        Err(Error(format!("{}: no model.json or {}", dir.display(), pardes_query::MANIFEST_FILE)))
    }

    /// The query's vector, L2-normalized, [`Self::dimension`] long. The last query is cached.
    pub fn embed(&self, query: &str) -> Result<Vec<f32>> {
        match self {
            Self::Otzaria(m) => m.embed(query),
            Self::Pardes(m) => m.embed(query),
        }
    }

    /// The token ids the model gets (empty for a joint Pardes model: each part has its own).
    pub fn query_tokens(&self, query: &str) -> Result<Vec<i64>> {
        match self {
            Self::Otzaria(m) => m.query_tokens(query),
            Self::Pardes(m) => m.query_tokens(query),
        }
    }

    pub fn dimension(&self) -> usize {
        match self {
            Self::Otzaria(m) => m.dimension(),
            Self::Pardes(m) => m.dimension(),
        }
    }
}

/// Otzaria's `l2_normalize` in f32, step for step; a degenerate vector is an error.
pub(crate) fn l2_normalize(v: &mut [f32]) -> Result<()> {
    let mut sum = 0f32;
    for x in v.iter() {
        let sq = x * x;
        sum += sq;
    }
    let norm = sum.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err(Error(format!("the model returned a vector of norm {norm}")));
    }
    let inv = 1.0f32 / norm;
    for x in v.iter_mut() {
        *x *= inv;
    }
    Ok(())
}

/// The cache of the last query: hosts embed the same query again for each page.
#[derive(Default)]
pub(crate) struct LastQuery(std::sync::Mutex<Option<(String, Vec<f32>)>>);

impl LastQuery {
    pub(crate) fn get_or(&self, query: &str, run: impl FnOnce() -> Result<Vec<f32>>) -> Result<Vec<f32>> {
        let mut last = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((q, v)) = last.as_ref() {
            if q == query {
                return Ok(v.clone());
            }
        }
        let v = run()?;
        *last = Some((query.to_string(), v.clone()));
        Ok(v)
    }
}

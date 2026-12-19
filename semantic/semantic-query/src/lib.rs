//! Query to vector for semantic search: one source's ONNX query model, its settings file and its tokenizer.
//!
//! - [`otzaria_query`]: Otzaria's model folder (`model.json`, `tokenizer.json`, the graph), as Otzaria embeds a
//!   query (recipe.rs + onnx_backend.rs): normalization and role prefix of model.json, truncation to
//!   `query_max_tokens`, the first output L2-normalized in f32; and a stored passage (Otzaria's passage role:
//!   passage recipe, `max_tokens`, the FP32 document graph of a role-capped model), one text or a batch.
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

/// What a text is embedded as: a search query, or a stored passage (Otzaria's `semanticEmbed(texts, asPassage)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Query,
    Passage,
}

/// Otzaria's `QueryTokenCounts`: each text's tokens as a query before the cap (0 = no text once normalized),
/// the cap, and the tokens the query recipe adds by itself.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct QueryTokenCounts {
    pub counts: Vec<u32>,
    pub query_max_tokens: u32,
    pub overhead_tokens: u32,
}

const PARDES_QUERIES_ONLY: &str = "a Pardes model folder embeds queries only (Pardes ships its passage vectors)";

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

    /// Each text's vector in `role`, in order (one model run per text: no padding, so a text's vector does not
    /// depend on its batch). Queries go through [`Self::embed`] (and its cache); passages are Otzaria models only.
    pub fn embed_batch(&self, texts: &[&str], role: Role) -> Result<Vec<Vec<f32>>> {
        texts
            .iter()
            .map(|t| match (self, role) {
                (_, Role::Query) => self.embed(t),
                (Self::Otzaria(m), Role::Passage) => m.embed_passage(t),
                (Self::Pardes(_), Role::Passage) => Err(Error(PARDES_QUERIES_ONLY.into())),
            })
            .collect()
    }

    /// Each text's token ids in `role`, in order.
    pub fn tokens_batch(&self, texts: &[&str], role: Role) -> Result<Vec<Vec<i64>>> {
        texts
            .iter()
            .map(|t| match (self, role) {
                (_, Role::Query) => self.query_tokens(t),
                (Self::Otzaria(m), Role::Passage) => m.passage_tokens(t),
                (Self::Pardes(_), Role::Passage) => Err(Error(PARDES_QUERIES_ONLY.into())),
            })
            .collect()
    }

    /// Otzaria's `semanticQueryTokens`: see [`QueryTokenCounts`]. Otzaria models only.
    pub fn query_token_counts(&self, texts: &[&str]) -> Result<QueryTokenCounts> {
        match self {
            Self::Otzaria(m) => m.query_token_counts(texts),
            Self::Pardes(_) => Err(Error("query token counts: Otzaria model folders only".into())),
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

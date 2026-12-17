//! Otzaria's query model (MeivinQueryEmbedder.cs / meivin_embedder.dart): model.json's text normalization and
//! role prefix, truncated to `query_max_tokens`, the first output L2-normalized in f32.

use std::path::Path;

use serde_json::Value;

use crate::onnx_runner::OnnxRunner;
use crate::query_tokenizer::QueryTokenizer;
use crate::{err, l2_normalize, Error, LastQuery, Result};

pub const IDENTITY_FILE: &str = "model.json";

pub struct OtzariaQueryModel {
    runner: OnnxRunner,
    tokenizer: QueryTokenizer,
    text_version: i64,
    normalization_version: i64,
    dimension: usize,
    family_id: String,
    identity_json: String,
    last: LastQuery,
}

impl OtzariaQueryModel {
    pub fn open(dir: &Path, graph: &str) -> Result<Self> {
        let identity_json = std::fs::read_to_string(dir.join(IDENTITY_FILE)).map_err(err(IDENTITY_FILE))?;
        let m: Value = serde_json::from_str(&identity_json).map_err(err(IDENTITY_FILE))?;
        let int = |k: &str| m.get(k).and_then(Value::as_i64);
        let dimension = int("embedding_dim").ok_or_else(|| Error("model.json: no embedding_dim".into()))? as usize;
        let max_tokens = int("query_max_tokens").or_else(|| int("max_tokens")).ok_or_else(|| Error("model.json: no max_tokens".into()))?;
        let text_version = int("embedding_text_version").unwrap_or(1);
        let normalization_version = int("normalization_version").unwrap_or(1);
        if !(1..=3).contains(&text_version) {
            return Err(Error(format!("model.json: embedding_text_version {text_version} is not supported")));
        }
        if !matches!(normalization_version, 1 | 2 | 4) {
            return Err(Error(format!("model.json: normalization_version {normalization_version} is not supported")));
        }
        let tokenizer = QueryTokenizer::open(&dir.join("tokenizer.json"), max_tokens as usize)?;
        let runner = OnnxRunner::open(&dir.join(graph), None)?;
        Ok(Self {
            runner,
            tokenizer,
            text_version,
            normalization_version,
            dimension,
            family_id: m.get("family_id").and_then(Value::as_str).unwrap_or("").to_string(),
            identity_json,
            last: LastQuery::default(),
        })
    }

    /// The text Otzaria feeds the tokenizer: normalized, then the role recipe.
    pub fn query_text(&self, query: &str) -> Result<String> {
        let normalized = match self.normalization_version {
            2 => seforim_vectors::chunker::pardes_clean(query),
            4 => seforim_vectors::chunker::daas_clean(query),
            _ => query.to_string(),
        };
        if normalized.trim().is_empty() {
            return Err(Error("the query holds no text".into()));
        }
        Ok(match self.text_version {
            2 => format!("[QUERY] {}", normalized.trim()),
            3 => format!("query: {normalized}"),
            _ => normalized,
        })
    }

    pub fn query_tokens(&self, query: &str) -> Result<Vec<i64>> {
        self.tokenizer.encode(&self.query_text(query)?)
    }

    pub fn embed(&self, query: &str) -> Result<Vec<f32>> {
        self.last.get_or(query, || {
            let mut v = self.runner.run(&self.query_tokens(query)?)?;
            if v.len() != self.dimension {
                return Err(Error(format!("the model returns {} values, expected {}", v.len(), self.dimension)));
            }
            l2_normalize(&mut v)?;
            Ok(v)
        })
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn family_id(&self) -> &str {
        &self.family_id
    }

    /// model.json's text, which a vector set install must match.
    pub fn identity_json(&self) -> &str {
        &self.identity_json
    }
}

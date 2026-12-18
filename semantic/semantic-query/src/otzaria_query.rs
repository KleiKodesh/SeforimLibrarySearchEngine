//! Otzaria's query model (MeivinQueryEmbedder.cs / meivin_embedder.dart), both roles as otzaria_search_engine
//! embeds them (recipe.rs, official_index.rs):
//!
//! - query: model.json's normalization, then the role recipe (`[QUERY] ` + trimmed for text versions 2 and 4,
//!   `query: ` for 3, as is for 1), truncated to `query_max_tokens` (else `max_tokens`), the first output
//!   L2-normalized in f32. A query with no text once normalized is an error.
//! - passage: the same normalization, then `[PASSAGE] ` + trimmed for text versions 2 and 4 (as is for 1 and 3),
//!   truncated to `max_tokens`. A role-capped model (`query_max_tokens` set) of a text version other than 3
//!   embeds passages with its FP32 document graph `document.fp32.onnx` beside the query graph (Meivin QA491),
//!   opened on first use; otherwise (Daas, version 3) the query graph serves both roles.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::onnx_runner::OnnxRunner;
use crate::query_tokenizer::QueryTokenizer;
use crate::{err, l2_normalize, Error, LastQuery, QueryTokenCounts, Result, Role};

pub const IDENTITY_FILE: &str = "model.json";
/// Otzaria's FP32 passage graph of a role-capped model (official_index.rs FP32_PASSAGE_GRAPH).
pub const PASSAGE_GRAPH: &str = "document.fp32.onnx";
pub const QUERY_PREFIX: &str = "[QUERY] ";
pub const PASSAGE_PREFIX: &str = "[PASSAGE] ";

pub struct OtzariaQueryModel {
    runner: Arc<OnnxRunner>,
    /// The passage graph's path when it is not the query graph; opened on first use.
    passage_graph: Option<PathBuf>,
    passage_runner: Mutex<Option<Arc<OnnxRunner>>>,
    tokenizer: QueryTokenizer,
    passage_tokenizer: QueryTokenizer,
    uncapped_tokenizer: QueryTokenizer,
    query_max_tokens: usize,
    max_tokens: usize,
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
        let max_tokens = int("max_tokens").ok_or_else(|| Error("model.json: no max_tokens".into()))?;
        let role_capped = int("query_max_tokens");
        let query_max_tokens = role_capped.unwrap_or(max_tokens);
        if max_tokens <= 0 || query_max_tokens <= 0 || query_max_tokens > max_tokens {
            return Err(Error(format!("model.json: query_max_tokens {query_max_tokens}, max_tokens {max_tokens}")));
        }
        let text_version = int("embedding_text_version").unwrap_or(1);
        let normalization_version = int("normalization_version").unwrap_or(1);
        if !(1..=4).contains(&text_version) {
            return Err(Error(format!("model.json: embedding_text_version {text_version} is not supported")));
        }
        if !matches!(normalization_version, 1 | 2 | 4) {
            return Err(Error(format!("model.json: normalization_version {normalization_version} is not supported")));
        }
        let tokenizer_path = dir.join("tokenizer.json");
        let tokenizer = QueryTokenizer::open(&tokenizer_path, query_max_tokens as usize)?;
        let passage_tokenizer = QueryTokenizer::open(&tokenizer_path, max_tokens as usize)?;
        let uncapped_tokenizer = QueryTokenizer::open_capped(&tokenizer_path, None)?;
        // Otzaria (embedding.rs `for_text_recipe`): text recipe 3 runs with KleidiAI off on every CPU.
        let runner = Arc::new(OnnxRunner::open(&dir.join(graph), None, true, text_version == 3)?);
        let separate_passage = role_capped.is_some() && text_version != 3 && graph != PASSAGE_GRAPH;
        Ok(Self {
            runner,
            passage_graph: separate_passage.then(|| dir.join(PASSAGE_GRAPH)),
            passage_runner: Mutex::new(None),
            tokenizer,
            passage_tokenizer,
            uncapped_tokenizer,
            query_max_tokens: query_max_tokens as usize,
            max_tokens: max_tokens as usize,
            text_version,
            normalization_version,
            dimension,
            family_id: m.get("family_id").and_then(Value::as_str).unwrap_or("").to_string(),
            identity_json,
            last: LastQuery::default(),
        })
    }

    fn normalize(&self, text: &str) -> String {
        normalize(self.normalization_version, text)
    }

    fn query_recipe(&self, normalized: &str) -> String {
        query_recipe(self.text_version, normalized)
    }

    /// The text Otzaria feeds the tokenizer for a query: normalized, then the role recipe.
    pub fn query_text(&self, query: &str) -> Result<String> {
        let normalized = self.normalize(query);
        if normalized.trim().is_empty() {
            return Err(Error("the query holds no text".into()));
        }
        Ok(self.query_recipe(&normalized))
    }

    /// The text Otzaria feeds the tokenizer for a stored passage (no empty check, as Otzaria).
    pub fn passage_text(&self, text: &str) -> String {
        passage_recipe(self.text_version, &self.normalize(text))
    }

    pub fn query_tokens(&self, query: &str) -> Result<Vec<i64>> {
        self.tokenizer.encode(&self.query_text(query)?)
    }

    pub fn passage_tokens(&self, text: &str) -> Result<Vec<i64>> {
        self.passage_tokenizer.encode(&self.passage_text(text))
    }

    pub fn tokens(&self, text: &str, role: Role) -> Result<Vec<i64>> {
        match role {
            Role::Query => self.query_tokens(text),
            Role::Passage => self.passage_tokens(text),
        }
    }

    fn checked(&self, mut v: Vec<f32>) -> Result<Vec<f32>> {
        if v.len() != self.dimension {
            return Err(Error(format!("the model returns {} values, expected {}", v.len(), self.dimension)));
        }
        l2_normalize(&mut v)?;
        Ok(v)
    }

    pub fn embed(&self, query: &str) -> Result<Vec<f32>> {
        self.last.get_or(query, || self.checked(self.runner.run(&self.query_tokens(query)?)?))
    }

    fn passage_runner(&self) -> Result<Arc<OnnxRunner>> {
        let Some(graph) = &self.passage_graph else {
            return Ok(self.runner.clone());
        };
        let mut slot = self.passage_runner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(r) = slot.as_ref() {
            return Ok(r.clone());
        }
        let r = Arc::new(OnnxRunner::open(graph, None, true, self.text_version == 3)?);
        *slot = Some(r.clone());
        Ok(r)
    }

    /// A stored passage's vector, as Otzaria's `embed_passages` makes it.
    pub fn embed_passage(&self, text: &str) -> Result<Vec<f32>> {
        let ids = self.passage_tokens(text)?;
        self.checked(self.passage_runner()?.run(&ids)?)
    }

    /// Otzaria's `query_token_counts`: each text's tokens as a query before the cap (0 for a text with nothing
    /// once normalized), the cap, and the tokens the recipe adds to an empty query.
    pub fn query_token_counts(&self, texts: &[&str]) -> Result<QueryTokenCounts> {
        let mut counts = Vec::with_capacity(texts.len());
        for t in texts {
            let normalized = self.normalize(t);
            if normalized.trim().is_empty() {
                counts.push(0);
                continue;
            }
            counts.push(self.uncapped_tokenizer.encode(&self.query_recipe(&normalized))?.len() as u32);
        }
        Ok(QueryTokenCounts {
            counts,
            query_max_tokens: self.query_max_tokens as u32,
            overhead_tokens: self.uncapped_tokenizer.encode(&self.query_recipe(""))?.len() as u32,
        })
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn query_max_tokens(&self) -> usize {
        self.query_max_tokens
    }

    pub fn passage_max_tokens(&self) -> usize {
        self.max_tokens
    }

    pub fn family_id(&self) -> &str {
        &self.family_id
    }

    /// model.json's text, which a vector set install must match.
    pub fn identity_json(&self) -> &str {
        &self.identity_json
    }
}

/// Otzaria's `TextNormalizationRecipe::apply` (1 = as is, 2 = pardes-clean-1, 4 = the Daas cleaner).
pub fn normalize(normalization_version: i64, text: &str) -> String {
    match normalization_version {
        2 => seforim_vectors::chunker::pardes_clean(text),
        4 => seforim_vectors::chunker::daas_clean(text),
        _ => text.to_string(),
    }
}

/// Otzaria's `EmbeddingTextRecipe::query_text` on text already normalized.
pub fn query_recipe(text_version: i64, normalized: &str) -> String {
    match text_version {
        2 | 4 => format!("{QUERY_PREFIX}{}", normalized.trim()),
        3 => format!("query: {normalized}"),
        _ => normalized.to_string(),
    }
}

/// Otzaria's `EmbeddingTextRecipe::passage_text` on text already normalized.
pub fn passage_recipe(text_version: i64, normalized: &str) -> String {
    match text_version {
        2 | 4 => format!("{PASSAGE_PREFIX}{}", normalized.trim()),
        _ => normalized.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_one_changes_neither_side() {
        for t in ["abc", " padded ", "[PASSAGE] x"] {
            assert_eq!(query_recipe(1, t), t);
            assert_eq!(passage_recipe(1, t), t);
        }
    }

    #[test]
    fn versions_two_and_four_prefix_each_role_once_after_trimming() {
        for v in [2, 4] {
            assert_eq!(query_recipe(v, "  a b  "), "[QUERY] a b");
            assert_eq!(passage_recipe(v, " a  b\n"), "[PASSAGE] a  b");
            assert!(!passage_recipe(v, "x").contains("[QUERY]"));
        }
        // An empty passage still carries its prefix, as Otzaria embeds it.
        assert_eq!(passage_recipe(2, ""), "[PASSAGE] ");
    }

    #[test]
    fn version_three_prefixes_queries_only_and_trims_neither() {
        assert_eq!(query_recipe(3, " q "), "query:  q ");
        assert_eq!(passage_recipe(3, " p "), " p ");
    }

    #[test]
    fn normalization_runs_before_the_recipe() {
        let raw = "<b>\u{05D0}\u{05B8}</b>";
        let n = normalize(4, raw);
        assert!(!n.contains('<') && !n.contains('\u{05B8}'), "{n:?}");
        assert_eq!(passage_recipe(3, &n), n);
        assert_eq!(normalize(1, raw), raw);
    }
}

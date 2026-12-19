//! Pardes's query model (SemanticQueryEmbedder.cs / JointQueryModel.cs): `pardes-model.json` format 1 (one
//! model: `pardes-clean-1`, the query prefix, the named output) or format 2 (several models joined: each part's
//! vector normalized and times the square root of its weight, side by side, projected, normalized again; a
//! Hebrew-only part left out of a query without a Hebrew letter).

use std::path::Path;

use serde_json::Value;

use crate::onnx_runner::OnnxRunner;
use crate::query_tokenizer::QueryTokenizer;
use crate::{err, Error, LastQuery, Result};

pub const MANIFEST_FILE: &str = "pardes-model.json";
pub const CLEANER_ID: &str = "pardes-clean-1";
const FORMAT_SINGLE: i64 = 1;
const FORMAT_JOINT: i64 = 2;

enum Kind {
    Single { runner: OnnxRunner, tokenizer: QueryTokenizer, prefix: String },
    Joint(Joint),
}

pub struct PardesQueryModel {
    kind: Kind,
    id: String,
    dimension: usize,
    last: LastQuery,
}

struct Joint {
    parts: Vec<PardesQueryModel>,
    scales: Vec<f32>,
    hebrew_only: Vec<bool>,
    projection: Vec<f32>,
    rows: usize,
    columns: usize,
}

fn read_manifest(dir: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).map_err(err(MANIFEST_FILE))?;
    serde_json::from_str(&text).map_err(err(MANIFEST_FILE))
}

/// The manifest's format when this crate reads it; an error names what it does not read.
pub fn check_readable(m: &Value) -> Result<i64> {
    let format = m.get("format").and_then(Value::as_i64).unwrap_or(-1);
    if format != FORMAT_SINGLE && format != FORMAT_JOINT {
        return Err(Error(format!("{MANIFEST_FILE}: format {format}, this engine reads {FORMAT_SINGLE} and {FORMAT_JOINT}")));
    }
    let cleaner = m.get("cleaner").and_then(Value::as_str).unwrap_or("");
    if cleaner != CLEANER_ID {
        return Err(Error(format!("{MANIFEST_FILE}: cleaner {cleaner}, this engine has {CLEANER_ID}")));
    }
    Ok(format)
}

impl PardesQueryModel {
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_part(dir, false)
    }

    fn open_part(dir: &Path, is_part: bool) -> Result<Self> {
        let m = read_manifest(dir)?;
        let format = check_readable(&m)?;
        let s = |k: &str, d: &str| m.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        let id = s("id", "");
        let dimension = m.get("dimension").and_then(Value::as_u64).ok_or_else(|| Error(format!("{MANIFEST_FILE}: no dimension")))? as usize;
        let kind = if format == FORMAT_JOINT {
            if is_part {
                return Err(Error(format!("{}: a part of a joint model is joint itself", dir.display())));
            }
            Kind::Joint(Joint::open(dir, &m, dimension)?)
        } else {
            let max_tokens = m.get("queryMaxTokens").and_then(Value::as_u64).unwrap_or(128) as usize;
            let file = |k: &str| m.get(k).and_then(Value::as_str).map(|f| dir.join(f)).ok_or_else(|| Error(format!("{MANIFEST_FILE}: no {k}")));
            let tokenizer = QueryTokenizer::open(&file("tokenizer")?, max_tokens)?;
            let runner = OnnxRunner::open(&file("onnx")?, Some(&s("output", "sentence_embedding")), false, false)?;
            Kind::Single { runner, tokenizer, prefix: s("queryPrefix", "") }
        };
        Ok(Self { kind, id, dimension, last: LastQuery::default() })
    }

    pub fn query_tokens(&self, query: &str) -> Result<Vec<i64>> {
        match &self.kind {
            Kind::Single { tokenizer, prefix, .. } => tokenizer.encode(&format!("{prefix}{}", seforim_vectors::chunker::pardes_clean(query))),
            Kind::Joint(_) => Ok(Vec::new()),
        }
    }

    /// The query's vector as the model returns it (format 1: Pardes's models normalize in the graph).
    pub fn embed(&self, query: &str) -> Result<Vec<f32>> {
        self.last.get_or(query, || {
            let v = match &self.kind {
                Kind::Single { runner, .. } => runner.run(&self.query_tokens(query)?)?,
                Kind::Joint(j) => j.embed(query)?,
            };
            if v.len() != self.dimension {
                return Err(Error(format!("the model returns {} values, expected {}", v.len(), self.dimension)));
            }
            Ok(v)
        })
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Joint {
    fn open(dir: &Path, m: &Value, dimension: usize) -> Result<Self> {
        let arr = |k: &str| m.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        let names: Vec<String> = arr("parts").iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let scales: Vec<f32> = arr("weights").iter().filter_map(Value::as_f64).map(|w| w.sqrt() as f32).collect();
        let hebrew_only: Vec<bool> = match m.get("hebrewOnly").and_then(Value::as_array) {
            Some(a) => a.iter().map(|v| v.as_bool().unwrap_or(false)).collect(),
            None => vec![false; names.len()],
        };
        if names.len() < 2 || scales.len() != names.len() || hebrew_only.len() != names.len() {
            return Err(Error(format!("{}: {} parts, {} weights, {} hebrewOnly", dir.display(), names.len(), scales.len(), hebrew_only.len())));
        }
        let shape = arr("projectionShape");
        let dim = |i: usize| shape.get(i).and_then(Value::as_u64).map(|v| v as usize).ok_or_else(|| Error("projectionShape".into()));
        let (rows, columns) = (dim(0)?, dim(1)?);
        let file = m.get("projection").and_then(Value::as_str).ok_or_else(|| Error(format!("{MANIFEST_FILE}: no projection")))?;
        let bytes = std::fs::read(dir.join(file)).map_err(err(file))?;
        if rows != dimension || bytes.len() != rows * columns * 4 {
            return Err(Error(format!("{}: a projection of {rows} x {columns} in {} bytes, for {dimension} dimensions", dir.display(), bytes.len())));
        }
        let projection = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let parts = names.iter().map(|n| PardesQueryModel::open_part(&dir.join(n), true)).collect::<Result<Vec<_>>>()?;
        let sum: usize = parts.iter().map(|p| p.dimension).sum();
        if sum != columns {
            return Err(Error(format!("{}: a projection of {columns} columns for parts of {sum} dimensions", dir.display())));
        }
        Ok(Self { parts, scales, hebrew_only, projection, rows, columns })
    }

    fn embed(&self, query: &str) -> Result<Vec<f32>> {
        let hebrew = query.chars().any(|c| ('\u{05D0}'..='\u{05EA}').contains(&c));
        let mut joined = vec![0f32; self.columns];
        let mut offset = 0;
        for (i, part) in self.parts.iter().enumerate() {
            if hebrew || !self.hebrew_only[i] {
                let v = part.embed(query)?;
                let scale = self.scales[i] / norm(&v);
                for (k, x) in v.iter().enumerate() {
                    joined[offset + k] = x * scale;
                }
            }
            offset += part.dimension;
        }
        let mut out = vec![0f32; self.rows];
        for (r, o) in out.iter_mut().enumerate() {
            let row = &self.projection[r * self.columns..(r + 1) * self.columns];
            let mut sum = 0f32;
            for c in 0..self.columns {
                sum += row[c] * joined[c];
            }
            *o = sum;
        }
        let n = norm(&out);
        for o in out.iter_mut() {
            *o /= n;
        }
        Ok(out)
    }
}

fn norm(v: &[f32]) -> f32 {
    let mut sum = 0f32;
    for x in v {
        sum += x * x;
    }
    sum.sqrt().max(1e-12)
}

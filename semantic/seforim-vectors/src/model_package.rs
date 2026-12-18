//! Opening a vector set with its query model as Otzaria's `openSemanticArtifact` checks it:
//! the model identity the host passes (`modelIdentityJson`, the model's `model.json`) must
//! describe the set (every identity field equal, as an install checks it) and the model
//! loaded (the graph's package among `query_packages`, `tokenizer.json`'s SHA-256 the
//! `tokenizer_checksum`, the model's vector length the `embedding_dim`).
//!
//! A package is Otzaria's `otzaria-onnx-package-v1` (its `config/models/*/README.md`): the
//! graph, `tokenizer.json` beside it and every external-data file the graph's tensors
//! name, each as `relpath \t size \t sha256 \n` sorted by relpath bytewise after the line
//! `otzaria-onnx-package-v1`; the checksum is that text's SHA-256. The external-data files
//! are found by walking the graph's protobuf (initializers, sparse initializers, node
//! attributes, subgraphs, functions, training graphs), read in place through a memory map.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::install::{check_expected_model, Kind};
use crate::set::SegmentSet;
use crate::{Error, Result};

const MANIFEST_VERSION: &str = "otzaria-onnx-package-v1";
const TOKENIZER: &str = "tokenizer.json";
const MAX_DEPTH: usize = 64;

/// One file of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFile {
    pub relpath: String,
    pub size: u64,
    pub sha256: String,
}

/// A query package: its files (sorted as the manifest lists them), manifest and checksum.
#[derive(Debug, Clone)]
pub struct Package {
    pub files: Vec<PackageFile>,
    pub manifest: String,
    pub checksum: String,
}

fn mismatch(field: &str, msg: impl std::fmt::Display) -> Error {
    Error::Format(format!("vector install [{}]: model identity mismatch ({field}): {msg}", Kind::Incompatible.tag()))
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::Format(format!("vector install [{}]: {}", Kind::Invalid.tag(), msg.into()))
}

fn file_entry(root: &Path, relpath: &str) -> Result<PackageFile> {
    let mut f = File::open(root.join(relpath)).map_err(|e| invalid(format!("{relpath}: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok(PackageFile { relpath: relpath.to_string(), size, sha256: hex(&hasher.finalize()) })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The package of the ONNX graph at `graph`, its checksum as Otzaria computes it.
pub fn package_checksum(graph: &Path) -> Result<Package> {
    let root = graph.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = graph.file_name().and_then(|n| n.to_str()).ok_or_else(|| invalid(format!("{}: not a graph file name", graph.display())))?;
    let file = File::open(graph).map_err(|e| invalid(format!("{}: {e}", graph.display())))?;
    // SAFETY: read-only map of a model file nobody writes while it is open.
    let map = unsafe { memmap2::Mmap::map(&file)? };
    let mut external = BTreeSet::new();
    walk(&map, Msg::Model, 0, &mut external).map_err(|e| invalid(format!("{name}: {e}")))?;
    drop(map);
    let mut relpaths: BTreeSet<String> = external;
    relpaths.insert(name.to_string());
    relpaths.insert(TOKENIZER.to_string());
    let files = relpaths.iter().map(|r| file_entry(root, r)).collect::<Result<Vec<_>>>()?;
    let mut manifest = format!("{MANIFEST_VERSION}\n");
    for f in &files {
        manifest.push_str(&format!("{}\t{}\t{}\n", f.relpath, f.size, f.sha256));
    }
    let checksum = hex(&Sha256::digest(manifest.as_bytes()));
    Ok(Package { files, manifest, checksum })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Msg {
    Model,
    Graph,
    Node,
    Attribute,
    Tensor,
    SparseTensor,
    TrainingInfo,
    Function,
    Entry,
}

/// The message fields that hold messages walked for external data.
fn child(msg: Msg, field: u64) -> Option<Msg> {
    use Msg::*;
    Some(match (msg, field) {
        (Model, 7) => Graph,
        (Model, 20) => TrainingInfo,
        (Model, 25) => Function,
        (Graph, 1) => Node,
        (Graph, 5) => Tensor,
        (Graph, 15) => SparseTensor,
        (Node, 5) => Attribute,
        (Attribute, 5) | (Attribute, 10) => Tensor,
        (Attribute, 6) | (Attribute, 11) => Graph,
        (Attribute, 22) | (Attribute, 23) => SparseTensor,
        (Tensor, 13) => Entry,
        (SparseTensor, 1) | (SparseTensor, 2) => Tensor,
        (TrainingInfo, 1) | (TrainingInfo, 2) => Graph,
        (Function, 5) => Node,
        _ => return None,
    })
}

fn varint(b: &[u8], at: &mut usize) -> std::result::Result<u64, String> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*at).ok_or("a varint runs past the end")?;
        *at += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("a varint longer than ten bytes".into())
}

/// Walks one message; a tensor whose `data_location` is EXTERNAL adds its `location`.
fn walk(b: &[u8], msg: Msg, depth: usize, out: &mut BTreeSet<String>) -> std::result::Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("messages nested too deep".into());
    }
    let (mut external, mut location) = (false, None::<String>);
    let mut at = 0;
    while at < b.len() {
        let tag = varint(b, &mut at)?;
        let (field, wire) = (tag >> 3, tag & 7);
        match wire {
            0 => {
                let v = varint(b, &mut at)?;
                if msg == Msg::Tensor && field == 14 {
                    external = v == 1;
                }
            }
            1 => at = at.checked_add(8).filter(|&e| e <= b.len()).ok_or("a fixed64 runs past the end")?,
            5 => at = at.checked_add(4).filter(|&e| e <= b.len()).ok_or("a fixed32 runs past the end")?,
            2 => {
                let len = varint(b, &mut at)? as usize;
                let end = at.checked_add(len).filter(|&e| e <= b.len()).ok_or("a field runs past the end")?;
                let body = &b[at..end];
                at = end;
                if let Some(sub) = child(msg, field) {
                    if sub == Msg::Entry {
                        let (k, v) = entry_pair(body)?;
                        if k == "location" {
                            location = Some(v);
                        }
                    } else {
                        walk(body, sub, depth + 1, out)?;
                    }
                }
            }
            w => return Err(format!("wire type {w} is not ONNX")),
        }
    }
    if external {
        let loc = location.ok_or("an external tensor names no location")?;
        out.insert(safe_relpath(&loc)?);
    }
    Ok(())
}

fn entry_pair(b: &[u8]) -> std::result::Result<(String, String), String> {
    let (mut k, mut v) = (String::new(), String::new());
    let mut at = 0;
    while at < b.len() {
        let tag = varint(b, &mut at)?;
        match tag & 7 {
            2 => {
                let len = varint(b, &mut at)? as usize;
                let end = at.checked_add(len).filter(|&e| e <= b.len()).ok_or("an entry runs past the end")?;
                let s = String::from_utf8(b[at..end].to_vec()).map_err(|_| "an external-data entry is not UTF-8")?;
                match tag >> 3 {
                    1 => k = s,
                    2 => v = s,
                    _ => {}
                }
                at = end;
            }
            0 => {
                varint(b, &mut at)?;
            }
            w => return Err(format!("wire type {w} in an external-data entry")),
        }
    }
    Ok((k, v))
}

/// A location relative to the graph's folder, `/`-separated, never leaving it.
fn safe_relpath(loc: &str) -> std::result::Result<String, String> {
    let p = Path::new(loc);
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str().ok_or("a location that is not UTF-8")?.to_string()),
            Component::CurDir => {}
            _ => return Err(format!("external data {loc} leaves the graph's folder")),
        }
    }
    if parts.is_empty() {
        return Err("an empty external-data location".into());
    }
    Ok(parts.join("/"))
}

/// Otzaria's `openSemanticArtifact` identity check: the set at `set` (a set directory),
/// the model identity `model_json`, the graph the query model loaded and that model's
/// vector length. Ok, or an `incompatible` error naming the field
/// (`query_packages`, `tokenizer_checksum`, `embedding_dim`, or an identity field).
pub fn check_artifact(set: &SegmentSet, model_json: &str, graph: &Path, dims: usize) -> Result<()> {
    let identity = set.identity().ok_or_else(|| invalid("a single .oxv has no identity to check: open the set directory"))?;
    let expected: Value = serde_json::from_str(model_json).map_err(|e| invalid(format!("model.json: {e}")))?;
    let package = package_checksum(graph)?;
    let tokenizer = package.files.iter().find(|f| f.relpath == TOKENIZER).map(|f| f.sha256.clone()).unwrap_or_default();
    match expected.get("tokenizer_checksum").and_then(Value::as_str) {
        Some(t) if t.eq_ignore_ascii_case(&tokenizer) => {}
        _ => return Err(mismatch("tokenizer_checksum", format!("model.json {}, tokenizer.json {tokenizer}", show(expected.get("tokenizer_checksum"))))),
    }
    match expected.get("embedding_dim").and_then(Value::as_u64) {
        Some(d) if d as usize == dims => {}
        _ => return Err(mismatch("embedding_dim", format!("model.json {}, the model {dims}", show(expected.get("embedding_dim"))))),
    }
    if dims != set.dims() {
        return Err(mismatch("embedding_dim", format!("the model {dims}, the set {}", set.dims())));
    }
    let listed = expected.get("query_packages").and_then(Value::as_array).is_some_and(|a| a.iter().any(|p| p.get("checksum").and_then(Value::as_str).is_some_and(|c| c.eq_ignore_ascii_case(&package.checksum))));
    if !listed {
        return Err(mismatch("query_packages", format!("the graph's package {} is not one of model.json's", package.checksum)));
    }
    // The recipe the query model runs is the model.json beside the graph: it must be the one passed.
    let root = graph.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let beside = match std::fs::read_to_string(root.join("model.json")) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(invalid(format!("model.json beside the graph: {e}"))),
    };
    if let Some(text) = beside {
        let beside: Value = serde_json::from_str(&text).map_err(|e| invalid(format!("model.json beside the graph: {e}")))?;
        for key in RECIPE_FIELDS {
            if beside.get(key) != expected.get(key) {
                return Err(mismatch(key, format!("the model's folder {}, the identity {}", show(beside.get(key)), show(expected.get(key)))));
            }
        }
    }
    check_expected_model(identity, model_json, Some(&package.checksum))
}

/// The model.json fields the query model's recipe reads.
const RECIPE_FIELDS: [&str; 7] =
    ["family_id", "tokenizer_checksum", "embedding_dim", "max_tokens", "query_max_tokens", "embedding_text_version", "normalization_version"];

fn show(v: Option<&Value>) -> String {
    v.map_or("none".into(), Value::to_string)
}

/// Test writer: a set directory at `dir` of one base segment (`dims` wide, three slots of
/// book `id:1`), generation 1, its set.json identity `identity`.
#[doc(hidden)]
pub fn write_test_artifact_set(dir: &Path, dims: usize, identity: &Value) -> Result<()> {
    use crate::oxv::{write_segment, TestBook, TestCodec, TestSegment, TestSlot};
    std::fs::create_dir_all(dir)?;
    let axis = |a: usize| (0..dims).map(|i| if i == a % dims { 1.0 } else { 0.0 }).collect::<Vec<f32>>();
    let slots = (0..3u64).map(|k| TestSlot { key: k + 1, hint: k as u32, window: 0, vector: axis(k as usize) }).collect();
    let seg = TestSegment {
        dims,
        codec: TestCodec::I8Vec,
        delta: false,
        from: 0,
        to: 1,
        tag: "test".into(),
        books: vec![TestBook { name: "id:1".into(), slots, ..Default::default() }],
        occurrences: vec![],
        tombstones: vec![],
    };
    let oxv = dir.join("base.oxv.tmp");
    write_segment(&oxv, &seg)?;
    crate::set::write_test_set(dir, 1, &[(&oxv, vec![], None)])?;
    std::fs::remove_file(&oxv)?;
    set_test_identity(dir, identity)
}

/// Test writer: replaces the identity in the set.json CURRENT names, and CURRENT's hash.
#[doc(hidden)]
pub fn set_test_identity(dir: &Path, identity: &Value) -> Result<()> {
    let bad = |e: serde_json::Error| Error::Invalid(e.to_string());
    let mut pointer: Value = serde_json::from_slice(&std::fs::read(dir.join("CURRENT"))?).map_err(bad)?;
    let set_file = dir.join(pointer["set"].as_str().unwrap_or_default());
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&set_file)?).map_err(bad)?;
    doc["identity"] = identity.clone();
    let bytes = serde_json::to_vec_pretty(&doc).map_err(bad)?;
    std::fs::write(&set_file, &bytes)?;
    pointer["set_sha256"] = hex(&Sha256::digest(&bytes)).into();
    std::fs::write(dir.join("CURRENT"), serde_json::to_vec(&pointer).map_err(bad)?)?;
    Ok(())
}

#[cfg(test)]
#[path = "model_package_tests.rs"]
mod tests;

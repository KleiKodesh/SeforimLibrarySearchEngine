use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{check_artifact, package_checksum, set_test_identity, write_test_artifact_set};
use crate::install::{error_kind, Kind};
use crate::set::SegmentSet;

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn field(n: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(n << 3 | 2, &mut out);
    varint(body.len() as u64, &mut out);
    out.extend_from_slice(body);
    out
}

fn number(n: u64, v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    varint(n << 3, &mut out);
    varint(v, &mut out);
    out
}

fn entry(k: &str, v: &str) -> Vec<u8> {
    [field(1, k.as_bytes()), field(2, v.as_bytes())].concat()
}

/// A TensorProto stored outside the graph at `location`.
fn external_tensor(location: &str) -> Vec<u8> {
    [field(8, b"w"), number(2, 1), field(13, &entry("location", location)), field(13, &entry("offset", "0")), number(14, 1)].concat()
}

/// A graph: one external initializer, one inline one, and a node whose attribute holds a
/// subgraph with another external tensor.
fn graph_bytes() -> Vec<u8> {
    let inline = [field(8, b"b"), number(2, 1), field(9, &[0, 0, 128, 63])].concat();
    let sub = field(5, &external_tensor("sub/attr.bin"));
    let attribute = [field(1, b"then_branch"), field(6, &sub)].concat();
    let node = [field(4, b"If"), field(5, &attribute)].concat();
    let graph = [field(1, &node), field(5, &external_tensor("weights.bin")), field(5, &inline)].concat();
    [number(1, 9), field(2, b"test"), field(7, &graph)].concat()
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// A package folder: graph, tokenizer, the two external files and an unrelated README.
fn package(dir: &Path) -> std::path::PathBuf {
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("g.onnx"), graph_bytes()).unwrap();
    fs::write(dir.join("tokenizer.json"), b"{\"tok\":1}").unwrap();
    fs::write(dir.join("weights.bin"), b"0123").unwrap();
    fs::write(dir.join("sub/attr.bin"), b"ab").unwrap();
    fs::write(dir.join("README.md"), b"not part of it").unwrap();
    dir.join("g.onnx")
}

#[test]
fn the_package_checksum_is_otzarias_manifest_over_the_graph_tokenizer_and_external_data() {
    let tmp = tempfile::tempdir().unwrap();
    let g = package(tmp.path());
    let p = package_checksum(&g).unwrap();
    let names: Vec<&str> = p.files.iter().map(|f| f.relpath.as_str()).collect();
    assert_eq!(names, ["g.onnx", "sub/attr.bin", "tokenizer.json", "weights.bin"]);
    // The manifest written out by hand, as Otzaria's README defines it.
    let line = |n: &str, b: &[u8]| format!("{n}\t{}\t{}\n", b.len(), sha(b));
    let manifest = format!(
        "otzaria-onnx-package-v1\n{}{}{}{}",
        line("g.onnx", &graph_bytes()),
        line("sub/attr.bin", b"ab"),
        line("tokenizer.json", b"{\"tok\":1}"),
        line("weights.bin", b"0123")
    );
    assert_eq!(p.manifest, manifest);
    assert_eq!(p.checksum, sha(manifest.as_bytes()));
    // A missing external file, a location leaving the folder, bytes that are not ONNX: refused.
    fs::remove_file(tmp.path().join("weights.bin")).unwrap();
    assert!(package_checksum(&g).is_err());
    let bad = tmp.path().join("bad.onnx");
    fs::write(&bad, field(7, &field(5, &external_tensor("../x.bin")))).unwrap();
    assert!(package_checksum(&bad).unwrap_err().to_string().contains("leaves"));
    fs::write(&bad, [0x0f, 1, 2]).unwrap();
    assert!(package_checksum(&bad).is_err());
}

fn model_json(package: &str, tokenizer: &str, dims: usize) -> Value {
    json!({"family_id": "f", "tokenizer_checksum": tokenizer, "embedding_dim": dims, "pooling": "in-graph", "max_tokens": 256,
        "query_max_tokens": 64, "embedding_text_version": 2, "normalization_version": 1, "chunking_identity": 7,
        "query_packages": [{"checksum": package, "quantization": "int8"}, {"checksum": "other", "quantization": "fp32"}]})
}

fn identity(model: &Value) -> Value {
    json!({"text": {"line_text_version": 1, "key_version": 1}, "model": model,
        "store": {"backend_id": "otzaria-oxv", "store_format_version": 3, "vector_precision": "i8-sym-vec"}})
}

fn incompatible(r: crate::Result<()>, field: &str) {
    let e = r.unwrap_err();
    assert_eq!(error_kind(&e), Some(Kind::Incompatible), "{e}");
    assert!(e.to_string().contains(field), "{field}: {e}");
}

#[test]
fn an_artifact_opens_only_with_the_identity_of_its_set_and_its_model() {
    let tmp = tempfile::tempdir().unwrap();
    let g = package(&tmp.path().join("model"));
    let pkg = package_checksum(&g).unwrap().checksum;
    let tok = sha(b"{\"tok\":1}");
    let model = model_json(&pkg, &tok, 4);
    fs::write(tmp.path().join("model/model.json"), model.to_string()).unwrap();
    let dir = tmp.path().join("vectors");
    write_test_artifact_set(&dir, 4, &identity(&model)).unwrap();
    let set = SegmentSet::open(&dir).unwrap();
    let text = model.to_string();
    check_artifact(&set, &text, &g, 4).unwrap();

    // The model's vector length: not model.json's, not the set's.
    incompatible(check_artifact(&set, &text, &g, 8), "embedding_dim");
    // Another tokenizer.json than model.json names.
    let mut m = model.clone();
    m["tokenizer_checksum"] = "0".repeat(64).into();
    incompatible(check_artifact(&set, &m.to_string(), &g, 4), "tokenizer_checksum");
    // The graph is not one of model.json's packages.
    let mut m = model.clone();
    m["query_packages"] = json!([{"checksum": "other", "quantization": "fp32"}]);
    incompatible(check_artifact(&set, &m.to_string(), &g, 4), "query_packages");
    // model.json differs from the model folder's (the recipe the model runs).
    let mut m = model.clone();
    m["max_tokens"] = 512.into();
    incompatible(check_artifact(&set, &m.to_string(), &g, 4), "max_tokens");

    // The set is of another family, or does not list the loaded package.
    let mut other = model.clone();
    other["family_id"] = "g".into();
    set_test_identity(&dir, &identity(&other)).unwrap();
    incompatible(check_artifact(&SegmentSet::open(&dir).unwrap(), &text, &g, 4), "model.family_id");
    let mut other = model.clone();
    other["query_packages"] = json!([{"checksum": "other", "quantization": "fp32"}]);
    set_test_identity(&dir, &identity(&other)).unwrap();
    incompatible(check_artifact(&SegmentSet::open(&dir).unwrap(), &text, &g, 4), "model.query_packages");
    // A set built with another chunking.
    let mut other = model.clone();
    other["chunking_identity"] = 8.into();
    set_test_identity(&dir, &identity(&other)).unwrap();
    incompatible(check_artifact(&SegmentSet::open(&dir).unwrap(), &text, &g, 4), "model.chunking_identity");

    // A single .oxv carries no identity; a model.json that is not JSON is bad input.
    set_test_identity(&dir, &identity(&model)).unwrap();
    let set = SegmentSet::open(&dir).unwrap();
    let e = check_artifact(&set, "{", &g, 4).unwrap_err();
    assert_eq!(error_kind(&e), Some(Kind::Invalid));
    let oxv = fs::read_dir(dir.join("segments")).unwrap().next().unwrap().unwrap().path();
    let e = check_artifact(&SegmentSet::open(&oxv).unwrap(), &text, &g, 4).unwrap_err();
    assert_eq!(error_kind(&e), Some(Kind::Invalid));
}

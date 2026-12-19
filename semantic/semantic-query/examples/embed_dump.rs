//! Writes each query's token ids and vector, one JSON object per line, for parity checks against the C# embedders
//! and the published references.
//!
//! cargo run -p semantic-query --example embed_dump -- <onnxruntime library> <model folder> <graph or -> <queries.txt> [out.jsonl] [query|passage]
//!
//! Role `passage` embeds each line as a stored passage (Otzaria's passage recipe and graph); the default is query.

use std::io::Write;
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: embed_dump <onnxruntime library> <model folder> <graph or -> <queries.txt> [out.jsonl] [query|passage]");
        std::process::exit(2);
    }
    semantic_query::init_runtime(Path::new(&a[1])).expect("runtime");
    let graph = (a[3] != "-").then_some(a[3].as_str());
    let model = semantic_query::QueryModel::open(Path::new(&a[2]), graph).expect("model");
    let text = std::fs::read_to_string(&a[4]).expect("queries");
    let mut out: Box<dyn Write> = match a.get(5).filter(|p| p.as_str() != "-") {
        Some(p) => Box::new(std::fs::File::create(p).expect("out")),
        None => Box::new(std::io::stdout()),
    };
    let role = match a.get(6).map(String::as_str) {
        None | Some("query") => semantic_query::Role::Query,
        Some("passage") => semantic_query::Role::Passage,
        Some(r) => panic!("role {r}: query or passage"),
    };
    for q in text.lines().map(str::trim).filter(|q| !q.is_empty()) {
        let ids = model.tokens_batch(&[q], role).expect("tokens").remove(0);
        let v = model.embed_batch(&[q], role).expect("embed").remove(0);
        writeln!(out, "{}", serde_json::json!({ "query": q, "ids": ids, "vector": v })).unwrap();
    }
}

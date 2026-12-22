//! Otzaria 7.6.2's combined search on a fixture (README.md): builds its lexical index and its
//! semantic sidecar (deterministic test embedding) from `fixture.json` (`[[book, text], ...]`, each
//! book's lines in order), runs each query of `queries.json` (`["...", ...]`) lexical-only
//! (`lexical`: exact words; `fuzzy`: fuzzy words, distance 1), with no grouping and with
//! identical-text grouping, and prints one JSON object:
//! `{"<query>": {"<mode>/<grouping>": [{"book", "line", "score", "lexical", "semantic",
//! "merged_count"}, ...]}}` (the first 20 lines).
//!
//! Usage: otzaria-hybrid-reference <fixture.json> <queries.json>

use search_engine::api::search_engine::{
    SearchEngine, SemanticBookInput, SemanticBookLineInput, SemanticCancellationToken, SemanticConfigInput,
    SemanticGroupingMode, SemanticLexicalMode, SemanticRetrievalMode,
};
use serde_json::{json, Value};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fixture: Vec<(u64, String)> = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let queries: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&args[2]).unwrap()).unwrap();
    let root = tempfile::TempDir::new().unwrap();
    let index_dir = root.path().join("tantivy");
    std::fs::create_dir_all(&index_dir).unwrap();
    let mut engine = SearchEngine::new(index_dir.to_str().unwrap());
    // each book's lines: (line index, text)
    let mut books: std::collections::BTreeMap<u64, Vec<String>> = Default::default();
    for (book, text) in &fixture {
        books.entry(*book).or_default().push(text.clone());
    }
    for (book, lines) in &books {
        for (line, text) in lines.iter().enumerate() {
            engine
                .add_document(
                    line as u32,
                    &format!("book {book}"),
                    &format!("{book}:{line}"),
                    "/fixture",
                    text,
                    line as u64,
                    false,
                    &format!("id:{book}"),
                    // ten lines a section
                    Some((line / 10) as u32),
                    None,
                )
                .unwrap();
        }
    }
    engine.commit().unwrap();
    let model = root.path().join("model");
    otzaria_semantic_search::semantic::embedding::mock::write_stub_onnx_package(&model);
    let status = engine
        .configure_semantic(SemanticConfigInput {
            root_dir: root.path().join("semantic").to_string_lossy().into_owned(),
            model_path: model.join("model.onnx").to_string_lossy().into_owned(),
            model_id: "test-mock".into(),
            embedding_dim: 64,
            pooling: "in-graph".into(),
            max_tokens: 512,
            model_quantization: "int8".into(),
            embedding_text_version: 1,
            onnx_runtime_path: None,
        })
        .unwrap();
    assert!(status.enabled, "the sidecar is not configured");
    // The sidecar's line ids are the lexical index's: read them back by the book key and the
    // line's segment.
    let ids = line_ids(&engine, &books);
    let summary = engine
        .semantic_index_books(
            books
                .iter()
                .map(|(book, lines)| SemanticBookInput {
                    source_book_key: format!("id:{book}"),
                    title: format!("book {book}"),
                    content_fingerprint: *book,
                    is_pdf: false,
                    topics: "/fixture".into(),
                    extra_facets: Vec::new(),
                    lines: lines
                        .iter()
                        .enumerate()
                        .map(|(line, text)| SemanticBookLineInput {
                            line_id: ids[&(*book, line as u64)],
                            section_id: (line / 10) as u64,
                            text: text.clone(),
                            line_hash: 0,
                            reference: format!("{book}:{line}"),
                            segment: line as u64,
                        })
                        .collect(),
                })
                .collect(),
        )
        .unwrap();
    assert!(summary.enabled && summary.books_indexed as usize == books.len(), "the sidecar indexed {} of {} books", summary.books_indexed, books.len());
    let mut out = serde_json::Map::new();
    for q in &queries {
        let mut runs = serde_json::Map::new();
        for (mode, lexical, distance) in [("lexical", SemanticLexicalMode::Exact, 0), ("fuzzy", SemanticLexicalMode::Fuzzy, 1)] {
            for (gname, grouping) in [("none", None), ("identical_text", Some(SemanticGroupingMode::IdenticalText))] {
                let r = engine
                    .search_semantic(
                        q.clone(),
                        Vec::new(),
                        20,
                        0,
                        lexical,
                        distance,
                        SemanticRetrievalMode::LexicalOnly,
                        grouping,
                        false,
                        false,
                        None,
                        &SemanticCancellationToken::new(),
                        None,
                    )
                    .unwrap();
                let hits: Vec<Value> = r
                    .results
                    .iter()
                    .map(|h| {
                        json!({
                            "book": h.file_path.trim_start_matches("id:").parse::<u64>().unwrap_or(0),
                            "line": h.segment,
                            "score": h.fused_score,
                            "lexical": h.lexical_score,
                            "semantic": h.semantic_score,
                            "merged_count": h.merged_count,
                        })
                    })
                    .collect();
                runs.insert(format!("{mode}/{gname}"), Value::Array(hits));
            }
        }
        out.insert(q.clone(), Value::Object(runs));
    }
    println!("{}", Value::Object(out));
}

/// Each line's id in the lexical index, by (book, line index): Otzaria numbers books from 1 in
/// the order it first sees them (the high half) and adds the line's ordinal + 1. Each id is read
/// back to check it.
fn line_ids(
    engine: &SearchEngine,
    books: &std::collections::BTreeMap<u64, Vec<String>>,
) -> std::collections::HashMap<(u64, u64), u64> {
    let mut ids = std::collections::HashMap::new();
    for (number, (book, lines)) in books.iter().enumerate() {
        for line in 0..lines.len() as u64 {
            let id = ((number as u64 + 1) << 32) + line + 1;
            let doc = engine.get_document_by_id(id).unwrap().unwrap_or_else(|| panic!("no line {id}"));
            assert_eq!((doc.file_path.as_str(), doc.segment), (format!("id:{book}").as_str(), line), "line {id}");
            ids.insert((*book, line), id);
        }
    }
    ids
}

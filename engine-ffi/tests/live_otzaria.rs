//! Live: Otzaria's real library, vector set and query model straight through the
//! C ABI from Rust (se_index_open, se_semantic_artifact_check, se_query_*,
//! se_vectors_*, se_semantic_search, se_hybrid_*), the same searches the Dart
//! leg of semantic-live.yml ran through Otzaria's API. The Dart leg writes a
//! replay (`otzaria_demo semantic-live --replay`): every query with its vector,
//! options and hits, plus every host row and line text the engine asked for
//! (the engine never opens SQLite; this test answers from the replay). Checks:
//! the C ABI embeds every query to Dart's vector, gives Dart's semantic and
//! hybrid hits, and library lines find themselves (Otzaria's own passage
//! vectors are the reference) in at least 80 % of semantic and hybrid searches.
//! SEFORIM_TEST_ORT = onnxruntime library, SEFORIM_TEST_OTZARIA_INDEX = the
//! engine index, SEFORIM_TEST_OTZARIA_VECTORS = the installed set folder,
//! SEFORIM_TEST_OTZARIA_GRAPH = the query graph, SEFORIM_TEST_OTZARIA_IDENTITY
//! = model.json, SEFORIM_TEST_OTZARIA_REPLAY = the replay. Skipped when unset.
//! Prints counts only.

use seforim_search_native::*;
use serde_json::Value;
use std::ffi::{c_char, CStr};
use std::path::Path;

unsafe fn read(p: *mut c_char) -> Value {
    assert!(!p.is_null(), "C ABI call failed: {}", last_error());
    let v = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
    se_string_free(p);
    v
}

unsafe fn last_error() -> String {
    let p = se_last_error();
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect()
}

/// One host row batch as the engine's row calls take it.
struct Batch {
    ids: Vec<u64>,
    content: Vec<u8>,
    offsets: Vec<u64>,
    notes: String,
}

/// One recorded host row: its raw content and its own notes (without `row`).
struct Row {
    raw: Vec<u8>,
    notes: Vec<Value>,
}

/// The replay's rows by line id (the Dart leg records each row once).
fn rows_by_id(replay: &Value) -> std::collections::HashMap<u64, Row> {
    let mut out = std::collections::HashMap::new();
    for b in replay["rows"].as_array().unwrap() {
        let ids: Vec<u64> = b["ids"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        let mut rows: Vec<Row> = b["raw"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| Row { raw: unhex(r.as_str().unwrap()), notes: Vec::new() })
            .collect();
        for n in b["notes"].as_array().unwrap() {
            let mut n = n.clone();
            let i = n.as_object_mut().unwrap().remove("row").unwrap().as_u64().unwrap() as usize;
            rows[i].notes.push(n);
        }
        out.extend(ids.into_iter().zip(rows));
    }
    out
}

/// The batch of exactly the rows a `need_rows` answer names, as the Dart host answers it (the
/// engine keeps a bounded set of host rows: giving more than asked would let them go); a row the
/// replay lacks fails the test.
fn needed(rows: &std::collections::HashMap<u64, Row>, need: &Value) -> Batch {
    let (mut ids, mut content, mut offsets, mut notes) = (Vec::new(), Vec::new(), vec![0u64], Vec::new());
    for x in need.as_array().unwrap() {
        let id = x.as_u64().unwrap();
        let r = rows.get(&id).unwrap_or_else(|| panic!("the engine asked for row {id}, which the Dart leg was never asked for"));
        for n in &r.notes {
            let mut n = n.clone();
            n.as_object_mut().unwrap().insert("row".into(), Value::from(ids.len()));
            notes.push(n);
        }
        ids.push(id);
        content.extend_from_slice(&r.raw);
        offsets.push(content.len() as u64);
    }
    Batch { ids, content, offsets, notes: Value::Array(notes).to_string() }
}

#[test]
fn otzaria_live_through_the_c_abi() {
    let var = |k: &str| std::env::var(k).ok();
    let (Some(ort), Some(index_dir), Some(vectors), Some(graph), Some(identity), Some(replay)) = (
        var("SEFORIM_TEST_ORT"),
        var("SEFORIM_TEST_OTZARIA_INDEX"),
        var("SEFORIM_TEST_OTZARIA_VECTORS"),
        var("SEFORIM_TEST_OTZARIA_GRAPH"),
        var("SEFORIM_TEST_OTZARIA_IDENTITY"),
        var("SEFORIM_TEST_OTZARIA_REPLAY"),
    ) else {
        eprintln!("skipped: SEFORIM_TEST_ORT / SEFORIM_TEST_OTZARIA_{{INDEX,VECTORS,GRAPH,IDENTITY,REPLAY}} unset");
        return;
    };
    let mut replay: Value = serde_json::from_slice(&std::fs::read(&replay).unwrap()).unwrap();
    let rows = rows_by_id(&replay);
    // The decoded rows are kept; the replay's hex copy of them (about the file's size) goes.
    replay["rows"].take();
    let texts = replay["texts"].as_object().unwrap();
    let queries = replay["queries"].as_array().unwrap();
    assert!(!queries.is_empty(), "the replay has no queries");
    let identity = std::fs::read_to_string(&identity).unwrap();
    let graph_path = Path::new(&graph);
    let model_dir = graph_path.parent().unwrap().to_str().unwrap().to_string();
    let graph_name = graph_path.file_name().unwrap().to_str().unwrap().to_string();

    unsafe {
        assert_eq!(se_query_runtime_init(ort.as_ptr(), ort.len()), 0, "{}", last_error());
        let model = se_query_model_open(model_dir.as_ptr(), model_dir.len(), graph_name.as_ptr(), graph_name.len());
        assert!(!model.is_null(), "query model did not open: {}", last_error());
        let dims = se_query_model_dims(model) as usize;
        assert_eq!(
            se_semantic_artifact_check(vectors.as_ptr(), vectors.len(), identity.as_ptr(), identity.len(), graph.as_ptr(), graph.len(), dims as u64),
            0,
            "artifact check: {}",
            last_error()
        );
        let index = se_index_open(index_dir.as_ptr(), index_dir.len());
        assert!(!index.is_null(), "index did not open: {}", last_error());
        let info = read(se_vectors_open(index, vectors.as_ptr(), vectors.len()));
        println!("set open: dims {}, slots {}", info["dims"], info["slots_live"]);
        // rows are given when the engine asks for them, as the Dart host gives them (the engine keeps
        // a bounded set of host rows: all of them up front would not stay)

        let (mut vec_same, mut sem_same, mut hyb_same, mut hyb_total) = (0, 0, 0, 0);
        let (mut lines, mut own_sem, mut own_hyb, mut own_hyb_total) = (0, 0, 0, 0);
        let mut worst = 0f32;
        let mut out = vec![0f32; dims];
        let started = std::time::Instant::now();
        for q in queries {
            let text = q["text"].as_str().unwrap();
            let dart: Vec<f32> = q["vector"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect();
            assert_eq!(se_query_embed(model, text.as_ptr(), text.len(), out.as_mut_ptr(), dims) as usize, dims, "{}", last_error());
            let diff = out.iter().zip(&dart).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            worst = worst.max(diff);
            if diff <= 1e-5 {
                vec_same += 1;
            }

            // Semantic: Dart's options, the C ABI's own vector.
            let opts = q["semantic"]["options"].to_string();
            // A test guard, as the resolver's MAX_FAILED_REPEATS (16): the Dart host's loop has no bound,
            // so an engine that kept asking would hang the leg instead of failing it.
            let mut asks = 0;
            let r = loop {
                let r = read(se_semantic_search(index, out.as_ptr(), dims, opts.as_ptr(), opts.len(), std::ptr::null()));
                let Some(need) = r.get("need_rows") else { break r };
                asks += 1;
                assert!(asks <= 16, "semantic search keeps asking for rows");
                let b = needed(&rows, need);
                let rc = se_vectors_add_rows(index, b.ids.as_ptr(), b.ids.len(), b.content.as_ptr(), b.content.len(), b.offsets.as_ptr(), b.notes.as_ptr(), b.notes.len());
                assert_eq!(rc, 0, "se_vectors_add_rows: {}", last_error());
            };
            let got: Vec<i64> = r["hits"].as_array().unwrap().iter().map(|h| h["line_id"].as_i64().unwrap()).collect();
            if got == ids(&q["semantic"]["ids"]) {
                sem_same += 1;
            }
            let own: Option<Vec<i64>> = q.get("own").map(ids);
            if let Some(own) = &own {
                lines += 1;
                if got.iter().take(10).any(|id| own.contains(id)) {
                    own_sem += 1;
                }
            }

            // Hybrid: one page of 10 per session the Dart leg opened, rows and texts from the replay.
            for h in q["hybrid"].as_array().unwrap() {
                hyb_total += 1;
                let opts = h["options"].to_string();
                let s = se_hybrid_open(index, text.as_ptr(), text.len(), out.as_ptr(), dims, opts.as_ptr(), opts.len(), std::ptr::null());
                assert!(!s.is_null(), "se_hybrid_open: {}", last_error());
                let mut asks = 0;
                let page = loop {
                    let step = read(se_hybrid_page(s, 0, 10, std::ptr::null()));
                    if let Some(need) = step.get("need_rows") {
                        asks += 1;
                        assert!(asks <= 16, "hybrid page keeps asking for rows");
                        let b = needed(&rows, need);
                        let rc = se_hybrid_add_rows(s, b.ids.as_ptr(), b.ids.len(), b.content.as_ptr(), b.content.len(), b.offsets.as_ptr(), b.notes.as_ptr(), b.notes.len());
                        assert_eq!(rc, 0, "se_hybrid_add_rows: {}", last_error());
                        continue;
                    }
                    let Some(need) = step.get("need_texts") else { break step };
                    let need: Vec<u64> = need.as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
                    let (mut content, mut offsets) = (Vec::new(), vec![0u64]);
                    for id in &need {
                        // As the Dart host: a text it was not asked for is an empty line.
                        if let Some(t) = texts.get(&id.to_string()) {
                            content.extend(unhex(t.as_str().unwrap()));
                        }
                        offsets.push(content.len() as u64);
                    }
                    assert_eq!(se_hybrid_add_texts(s, need.as_ptr(), need.len(), content.as_ptr(), content.len(), offsets.as_ptr()), 0, "{}", last_error());
                };
                se_hybrid_close(s);
                let got: Vec<i64> = page["hits"].as_array().unwrap().iter().map(|f| f["line_id"].as_i64().unwrap()).collect();
                if got == ids(&h["ids"]) {
                    hyb_same += 1;
                }
                if let Some(own) = &own {
                    own_hyb_total += 1;
                    if got.iter().any(|id| own.contains(id)) {
                        own_hyb += 1;
                    }
                }
            }
        }
        let n = queries.len();
        println!(
            "otzaria C ABI: {vec_same}/{n} query vectors as Dart's (largest difference {worst:e}); semantic hits as Dart's \
             {sem_same}/{n}, hybrid pages as Dart's {hyb_same}/{hyb_total}; own line: semantic top 10 {own_sem}/{lines}, \
             hybrid {own_hyb}/{own_hyb_total}; {:.0} ms/query",
            started.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
        se_vectors_close(index);
        se_index_close(index);
        se_query_model_close(model);
        assert_eq!(vec_same, n, "query vectors differ from Dart's");
        assert_eq!(sem_same, n, "semantic hits differ from Dart's");
        assert_eq!(hyb_same, hyb_total, "hybrid pages differ from Dart's");
        assert!(lines > 0, "the replay has no library lines");
        assert!(own_sem * 10 >= lines * 8, "lines do not find themselves (semantic): {own_sem}/{lines}");
        assert!(own_hyb * 10 >= own_hyb_total * 8, "lines do not find themselves (hybrid): {own_hyb}/{own_hyb_total}");
    }
}

//! Writes golden-762.json: otzaria_search_engine 7.6.2's own output for the display
//! helpers on inputs.json + inputs-762.json. Build it inside a checkout of
//! Otzaria/otzaria_search_engine at tag 7.6.2 (e5b040a): copy this file to
//! `rust/examples/golden_762.rs`, then from `rust/`:
//!   cargo run --release --example golden_762 -- <dev/otzaria-text> <out.json>
//! It only calls 7.6.2's public API; nothing of it is copied into this repo.
use std::collections::HashMap;

use search_engine::api::search_engine::*;
use serde_json::{json, Value};

fn matches(ms: Vec<HighlightMatch>) -> Value {
    Value::Array(
        ms.into_iter()
            .map(|m| {
                json!([
                    m.start,
                    m.end,
                    m.word_ranges.iter().map(|r| json!([r.start, r.end])).collect::<Vec<_>>()
                ])
            })
            .collect(),
    )
}

fn mode(v: &Value) -> Option<WordMatchMode> {
    match v.as_str()? {
        "all" => Some(WordMatchMode::All),
        "anyWord" => Some(WordMatchMode::AnyWord),
        "mostWords" => Some(WordMatchMode::MostWords),
        "atLeast" => Some(WordMatchMode::AtLeast),
        other => panic!("mode {other}"),
    }
}

fn pattern(p: Option<HighlightPattern>, texts: &[String], extra: &Value) -> Value {
    let Some(p) = p else { return Value::Null };
    let m = p.matcher.as_ref().unwrap();
    let b = p.word_boundary_eligible.clone();
    let none: Vec<bool> = Vec::new();
    let bold: Vec<String> = serde_json::from_value(extra["bold"].clone()).unwrap();
    let pdf: Vec<String> = serde_json::from_value(extra["pdf"].clone()).unwrap();
    let modes = extra["pdfModes"].as_array().unwrap();
    let ranges = extra["sourceRanges"].as_array().unwrap();
    json!({
        "combined": p.combined_pattern,
        "words": p.word_patterns,
        "eligible": p.word_boundary_eligible,
        "crossLine": m.allows_cross_line(),
        "find": texts.iter().map(|t| matches(m.find_matches(t.clone(), b.clone()))).collect::<Vec<_>>(),
        "findNoBounds": texts.iter().map(|t| matches(m.find_matches(t.clone(), none.clone()))).collect::<Vec<_>>(),
        "findWords": texts.iter().map(|t| matches(m.find_word_matches(t.clone(), b.clone()))).collect::<Vec<_>>(),
        "bold": bold.iter().map(|t| matches(m.find_matches_in_bold(t.clone(), b.clone(), None))).collect::<Vec<_>>(),
        "boldNoBounds": bold.iter().map(|t| matches(m.find_matches_in_bold(t.clone(), none.clone(), None))).collect::<Vec<_>>(),
        "boldWords": bold.iter().map(|t| matches(m.find_word_matches_in_bold(t.clone(), b.clone(), None))).collect::<Vec<_>>(),
        "boldRanges": ranges.iter().map(|c| {
            let t = bold[c["text"].as_u64().unwrap() as usize].clone();
            let r: Vec<HighlightRange> = c["ranges"].as_array().unwrap().iter()
                .map(|r| HighlightRange { start: r[0].as_u64().unwrap() as u32, end: r[1].as_u64().unwrap() as u32 })
                .collect();
            let r2: Vec<HighlightRange> = r.iter().map(|x| HighlightRange { start: x.start, end: x.end }).collect();
            json!([
                matches(m.find_matches_in_bold(t.clone(), b.clone(), Some(r))),
                matches(m.find_word_matches_in_bold(t, b.clone(), Some(r2))),
            ])
        }).collect::<Vec<_>>(),
        "pdf": pdf.iter().map(|t| modes.iter().map(|md| {
            matches(m.find_pdf_word_matches(t.clone(), b.clone(), mode(&md[0]), md[1].as_u64().map(|c| c as u32)))
        }).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "pdfNoBounds": pdf.iter().map(|t| matches(m.find_pdf_word_matches(t.clone(), none.clone(), None, None))).collect::<Vec<_>>(),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = &args[1];
    let input: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/inputs.json")).unwrap()).unwrap();
    let extra: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/inputs-762.json")).unwrap()).unwrap();
    let texts: Vec<String> = serde_json::from_value(input["texts"].clone()).unwrap();
    let queries: Vec<String> = serde_json::from_value(input["queries"].clone()).unwrap();
    let mut out_queries = Vec::new();
    for q in &queries {
        out_queries.push(json!({
            "smartExact": pattern(generate_smart_highlight_pattern(q.clone(), SemanticLexicalMode::Exact), &texts, &extra),
            "smartFuzzy": pattern(generate_smart_highlight_pattern(q.clone(), SemanticLexicalMode::Fuzzy), &texts, &extra),
        }));
    }
    let mut out_highlight = Vec::new();
    for c in input["highlight"].as_array().unwrap() {
        let spacing: HashMap<String, String> = serde_json::from_value(c["customSpacing"].clone()).unwrap();
        let alts: HashMap<String, Vec<String>> = serde_json::from_value(c["alternativeWords"].clone()).unwrap();
        let alts = alts.into_iter().map(|(k, v)| (k.parse::<u32>().unwrap(), v)).collect();
        let options: HashMap<String, HashMap<String, bool>> = serde_json::from_value(c["searchOptions"].clone()).unwrap();
        let p = generate_highlight_pattern(
            c["query"].as_str().unwrap().to_string(),
            c["distance"].as_u64().unwrap() as u32,
            spacing,
            alts,
            options,
            Some(c["anyOrder"].as_bool().unwrap()),
        );
        out_highlight.push(pattern(p, &texts, &extra));
    }
    let out = json!({ "queries": out_queries, "highlight": out_highlight });
    std::fs::write(&args[2], serde_json::to_string_pretty(&out).unwrap()).unwrap();
}

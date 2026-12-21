//! Autocomplete on a real index, driven by dev/full-library-runs/inline_suggest_quality.py
//! (which holds the library and feeds the texts).
//!
//! ```text
//! inline_suggest <index-dir>      one JSON request per stdin line, one JSON answer per stdout line
//!   {"tokens": "text"}              -> ["word", ...]            the line's words as the index has them
//!   {"open": {CompletionOptions}}   -> {"ms"}                   a new session
//!   {"text": "typed so far"}        -> {"ms", "step"}           set_text + next
//!   {"texts": [[id, "text" or null], ...]}  -> {"ms", "step"}           add_texts + next
//! ```

use std::io::{BufRead, Write};
use std::time::Instant;

use seforim_engine::{CompletionOptions, LineIndex};
use serde_json::{json, Value};

fn main() {
    let dir = std::env::args().nth(1).expect("index dir");
    let index = LineIndex::open(std::path::Path::new(&dir)).expect("open");
    let mut session = index.completion(CompletionOptions::default());
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let mut request: Value = serde_json::from_str(&line.expect("stdin")).expect("request json");
        let start = Instant::now();
        let mut answer = json!({});
        if let Some(text) = request["tokens"].as_str() {
            let mut words = Vec::new();
            seforim_engine::tokenizer::html_tokenizer::scan(text, |w, _| words.push(w.to_string()));
            answer = json!(words);
        } else {
            if !request["open"].is_null() {
                session = index.completion(serde_json::from_value(request["open"].take()).expect("options"));
            } else {
                if let Some(text) = request["text"].as_str() {
                    session.set_text(text);
                } else {
                    let texts: Vec<(u64, Option<String>)> = serde_json::from_value(request["texts"].take()).expect("texts");
                    session.add_texts(texts);
                }
                answer["step"] = serde_json::to_value(session.next(&index, None).expect("next")).unwrap();
            }
            answer["ms"] = json!(start.elapsed().as_secs_f64() * 1000.0);
        }
        writeln!(out, "{answer}").unwrap();
        out.flush().unwrap();
    }
}

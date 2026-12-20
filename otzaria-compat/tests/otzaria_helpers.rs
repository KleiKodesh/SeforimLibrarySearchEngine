//! Golden tests: the Otzaria helpers (`otzaria_compat::text`) against the output of
//! otzaria_search_engine 7.2.0 on the same inputs. `fixtures/otzaria_helpers/golden.json`
//! was written by calling the old engine's Dart API (`sanitizeQuery`, `parseUserRegex`,
//! `prepareUserRegexMatcher`; its highlight-pattern entries are no longer read: hosts
//! highlight from the engine's marks)
//! with `inputs.json` (the Hebrew is written there as `\u` escapes).

use hebrew_fts::user_regex::{self, UserRegexKind};
use otzaria_compat::text::{self as otzaria, HighlightMatch};
use serde_json::{json, Value};

fn load(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/otzaria_helpers/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn matches(ms: Vec<HighlightMatch>) -> Value {
    Value::Array(
        ms.into_iter()
            .map(|m| {
                json!([
                    m.start,
                    m.end,
                    m.word_ranges
                        .iter()
                        .map(|r| json!([r.start, r.end]))
                        .collect::<Vec<_>>()
                ])
            })
            .collect(),
    )
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

/// Compares one golden item, naming the failing case by index (no text printed).
fn check(what: &str, index: usize, ours: &Value, golden: &Value, failures: &mut Vec<String>) {
    if ours != golden {
        failures.push(format!("{what}[{index}]"));
    }
}

#[test]
fn query_helpers_equal_the_old_engine() {
    let input = load("inputs.json");
    let golden = load("golden.json");
    let mut failures = Vec::new();
    for (i, q) in strings(&input["queries"]).iter().enumerate() {
        let g = &golden["queries"][i];
        check(
            "sanitize",
            i,
            &json!(otzaria::sanitize_query(q)),
            &g["sanitize"],
            &mut failures,
        );
    }
    assert!(
        failures.is_empty(),
        "differ from the old engine: {failures:?}"
    );
}

#[test]
fn user_regex_plan_and_matcher_equal_the_old_engine() {
    let input = load("inputs.json");
    let golden = load("golden.json");
    let texts = strings(&input["texts"]);
    let mut failures = Vec::new();
    for (i, raw) in strings(&input["regex"]).iter().enumerate() {
        let g = &golden["regex"][i];
        // the test plays the app: it strips the query's `/.../` (app syntax)
        let pattern = raw.trim().strip_prefix('/').and_then(|r| r.strip_suffix('/')).expect("a wrapped query");
        let plan = user_regex::plan(pattern);
        let kind = match plan.kind {
            UserRegexKind::Invalid => "invalid",
            UserRegexKind::SingleWord => "singleWord",
            UserRegexKind::WordSequence => "wordSequence",
            UserRegexKind::CrossSpace => "crossSpace",
        };
        check("regexKind", i, &json!(kind), &g["kind"], &mut failures);
        check(
            "regexPattern",
            i,
            &json!(plan.pattern),
            &g["pattern"],
            &mut failures,
        );
        check(
            "regexWords",
            i,
            &json!(plan.words),
            &g["words"],
            &mut failures,
        );
        let found = match otzaria::UserRegexMatcher::prepare(pattern) {
            None => Value::Null,
            Some(m) => Value::Array(texts.iter().map(|t| matches(m.find_matches(t))).collect()),
        };
        check("regexFind", i, &found, &g["find"], &mut failures);
    }
    assert!(
        failures.is_empty(),
        "differ from the old engine: {failures:?}"
    );
}

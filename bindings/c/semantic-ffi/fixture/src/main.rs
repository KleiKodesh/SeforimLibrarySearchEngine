//! `sss-fixture <dir>`: installs the submodule's test library (its `tests/support` fixture,
//! served by its stand-in GitHub, mock embedding) into `<dir>/vectors` through the API's own
//! update, then prints `{"vectors_dir", "library_version", "lines": [[book_id, text]...]}`.
//! The C# and Dart binding tests open that set through `se_sss_*` (a `sss-test-support`
//! build of the native library).

#[allow(dead_code, unused_imports)]
#[path = "../../../../../engine/SeforimSemanticSearch/crates/api/tests/support/github.rs"]
mod github;
#[allow(dead_code, unused_imports)]
#[path = "../../../../../engine/SeforimSemanticSearch/crates/api/tests/support/fixture.rs"]
mod fixture;

use seforim_semantic::{Engine, ReleaseSource, UpdateRequest};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("usage: sss-fixture <dir>"));
    let _ = std::fs::remove_dir_all(&dir);
    let fixture = fixture::write(&dir.join("fixture"));
    let vectors = dir.join("vectors");
    let request = UpdateRequest {
        client: Some(fixture.github.client()),
        ..UpdateRequest::new(
            &vectors,
            fixture::LIBRARY_VERSION,
            github::CATALOG_URL,
            ReleaseSource {
                api_base: github::API_BASE.into(),
                web_base: Some(github::WEB_BASE.into()),
                cached_releases: None,
            },
        )
    };
    let outcome = Engine::check_for_updates(request).wait().expect("install the fixture");
    assert!(outcome.updated, "the fixture was not installed");
    let lines: Vec<(u64, String)> = fixture::library(fixture::LIBRARY_VERSION);
    println!(
        "{}",
        serde_json::json!({
            "vectors_dir": vectors,
            "library_version": fixture::LIBRARY_VERSION,
            "lines": lines,
        })
    );
}

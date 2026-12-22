//! `semantic-test-library <dir> [--serve]`: installs the submodule's test library (its
//! `tests/support` fixture, served by its stand-in GitHub, mock embedding) into `<dir>/vectors`
//! through the API's own update, publishes v31 (a base and a delta from v30), writes a mirror
//! folder of everything published (Otzaria's `otzaria-mirror-api.json`) at `<dir>/mirror`, then
//! prints `{"vectors_dir", "library_version", "lines": [[book_id, text]...], "model_dir",
//! "mirror_dir", "catalog_url", "api_base", "web_base", "port"}`. With `--serve` it keeps the
//! stand-in answering on `port` until killed: a host sends `https://<host>/<path>` to
//! `http://127.0.0.1:<port>/<host>/<path>`. The C# and Dart binding tests use the set, the
//! mirror and the stand-in through `se_sss_*` (a `semantic-test` build of the native library).
//! The fixture's book 1 holds a Divine Name: tests use books 2 and 3 only.

#[allow(dead_code, unused_imports)]
#[path = "../../engine/SeforimSemanticSearch/crates/api/tests/support/github.rs"]
mod github;
#[allow(dead_code, unused_imports)]
#[path = "../../engine/SeforimSemanticSearch/crates/api/tests/support/fixture.rs"]
mod fixture;

use seforim_semantic::http::Method;
use seforim_semantic::{Engine, HttpRequest, ReleaseSource, UpdateRequest};
use serde_json::json;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Everything the stand-in publishes, as a mirror folder at `dir`: the release list, every
/// release asset, the model's files and the catalogue (half the files with their SHA-256).
fn write_mirror(fixture: &fixture::Fixture, dir: &Path) {
    let client = fixture.github.client();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("files")).unwrap();
    let releases_json = fixture.github.releases_json();
    std::fs::write(dir.join("releases.json"), &releases_json).unwrap();
    let releases: serde_json::Value = serde_json::from_str(&releases_json).unwrap();
    let mut urls: Vec<String> = releases
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["assets"].as_array().unwrap().iter().map(|a| a["browser_download_url"].as_str().unwrap().to_string()))
        .collect();
    for name in ["model.onnx", "tokenizer.json", "model.json", "LICENSE"] {
        urls.push(format!("{}/{name}", fixture::MODEL_BASE));
    }
    urls.push(github::CATALOG_URL.to_string());
    let mut files = serde_json::Map::new();
    for (i, url) in urls.iter().enumerate() {
        let request = HttpRequest { method: Method::Get, url: url.clone(), headers: Vec::new(), follow_redirects: true, timeout: None };
        let mut response = client.send(&request).unwrap();
        assert_eq!(response.status, 200, "{url}");
        let mut bytes = Vec::new();
        response.body.read_to_end(&mut bytes).unwrap();
        let path = format!("files/{i}.bin");
        std::fs::write(dir.join(&path), &bytes).unwrap();
        let mut entry = json!({"path": path, "size": bytes.len()});
        if i % 2 == 0 {
            entry["sha256"] = github::sha256_hex(&bytes).into();
        }
        files.insert(url.clone(), entry);
    }
    let index = json!({
        "formatVersion": 1,
        "repositories": {"Otzaria/otzaria-semantic-search": {"releases": "releases.json"}},
        "files": files,
    });
    std::fs::write(dir.join("otzaria-mirror-api.json"), index.to_string()).unwrap();
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("usage: semantic-test-library <dir> [--serve]"));
    let serve = std::env::args().nth(2).as_deref() == Some("--serve");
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
    fixture.publish_base(fixture::LIBRARY_VERSION + 1);
    fixture.publish_delta(fixture::LIBRARY_VERSION, fixture::LIBRARY_VERSION + 1);
    let mirror = dir.join("mirror");
    write_mirror(&fixture, &mirror);
    let lines: Vec<(u64, String)> = fixture::library(fixture::LIBRARY_VERSION);
    let mut out = std::io::stdout();
    writeln!(
        out,
        "{}",
        json!({
            "vectors_dir": vectors,
            "library_version": fixture::LIBRARY_VERSION,
            "lines": lines,
            "model_dir": fixture.model_path.parent().unwrap(),
            "mirror_dir": mirror,
            "catalog_url": github::CATALOG_URL,
            "api_base": github::API_BASE,
            "web_base": github::WEB_BASE,
            "port": fixture.github.port(),
        })
    )
    .unwrap();
    out.flush().unwrap();
    if serve {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
}

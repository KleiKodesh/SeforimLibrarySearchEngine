//! SeforimSemanticSearch through the C ABI (se_sss_*), in both wire formats: updates whose
//! requests the host sends (here forwarded to a local stand-in GitHub server), check-only
//! updates, updates from a mirror folder, a set's format (the keyed set and Otzaria's earlier
//! segment set), and the query model run with no set. Needs the `semantic-test` feature:
//! `cargo test -p engine-tests --no-default-features --features semantic-test --test sss_ffi`.
//! The fixture's book 1 holds a Divine Name: nothing here reads or asserts its text.

#[allow(dead_code, unused_imports)]
#[path = "../../../engine/SeforimSemanticSearch/crates/api/tests/support/github.rs"]
mod github;
#[allow(dead_code, unused_imports)]
#[path = "../../../engine/SeforimSemanticSearch/crates/api/tests/support/fixture.rs"]
mod fixture;

use seforim_engine::ffi::*;
use seforim_semantic::http::Method;
use seforim_semantic::{HttpClient, HttpRequest};
use serde_json::{json, Value};
use std::ffi::{c_char, CStr};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};

fn enc(msgpack: bool, v: &Value) -> Vec<u8> {
    if msgpack { rmp_serde::to_vec_named(v).unwrap() } else { serde_json::to_vec(v).unwrap() }
}

fn last_error() -> Value {
    let p = se_sss_last_error();
    assert!(!p.is_null(), "no se_sss error: {:?}", unsafe { CStr::from_ptr(se_last_error()) });
    serde_json::from_str(unsafe { CStr::from_ptr(p) }.to_str().unwrap()).unwrap()
}

/// A result in the wire format, freed; `Err` with the error JSON on a null pointer.
unsafe fn take(msgpack: bool, p: *mut c_char) -> Result<Value, Value> {
    if p.is_null() {
        return Err(last_error());
    }
    if !msgpack {
        let v = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
        se_string_free(p);
        return Ok(v);
    }
    let b = p as *const u8;
    let n = u64::from_le_bytes(std::slice::from_raw_parts(b, 8).try_into().unwrap()) as usize;
    let v: Value = rmp_serde::from_slice(std::slice::from_raw_parts(b.add(8), n)).unwrap();
    se_msgpack_free(p);
    Ok(v)
}

fn path_call(msgpack: bool, dir: &Path, f: unsafe extern "C" fn(*const u8, usize) -> *mut c_char) -> Result<Value, Value> {
    let s = dir.to_string_lossy();
    unsafe { take(msgpack, f(s.as_ptr(), s.len())) }
}

struct Env {
    fixture: fixture::Fixture,
    base: PathBuf,
}

/// The update request the fixture answers, for `version` into `vectors`.
fn request(vectors: &Path, version: u32, extra: Value) -> Value {
    let mut r = json!({
        "vectors_dir": vectors,
        "library_version": version,
        "catalog_url": github::CATALOG_URL,
        "api_base": github::API_BASE,
        "web_base": github::WEB_BASE,
        "network_retry_delays_ms": [],
        "busy_retry_delay_ms": -1,
    });
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

/// Serves `update`'s requests through `client` (the host's HTTP stack: here the stand-in's
/// TCP client), as a host does, until the update ends; then its result. `fail` answers every
/// request with a transport error instead.
unsafe fn run(msgpack: bool, update: *mut SssUpdate, client: &dyn HttpClient, fail: bool) -> Result<Value, Value> {
    assert!(!update.is_null(), "{}", last_error());
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        assert!(Instant::now() < deadline, "the update did not end");
        // An update with no host_http (a mirror) needs no host: wait for it.
        let Ok(next) = take(msgpack, se_sss_http_next(update, 20)) else { break };
        if next.is_null() {
            let progress = take(msgpack, se_sss_update_progress(update)).unwrap();
            if progress["state"] != "running" {
                break;
            }
            continue;
        }
        let id = next["id"].as_u64().unwrap();
        if fail {
            let e = "no route to the host";
            assert_eq!(se_sss_http_end(update, id, e.as_ptr(), e.len()), 0);
            continue;
        }
        let headers: Vec<(String, String)> = serde_json::from_value(next["headers"].clone()).unwrap();
        let sent = HttpRequest {
            method: if next["method"] == "HEAD" { Method::Head } else { Method::Get },
            url: next["url"].as_str().unwrap().to_string(),
            headers,
            follow_redirects: next["follow_redirects"].as_bool().unwrap(),
            timeout: next["timeout_ms"].as_u64().map(Duration::from_millis),
        };
        let mut response = match client.send(&sent) {
            Ok(r) => r,
            Err(e) => {
                let e = e.to_string();
                se_sss_http_end(update, id, e.as_ptr(), e.len());
                continue;
            }
        };
        let head = enc(msgpack, &serde_json::to_value(&response.headers).unwrap());
        if se_sss_http_head(update, id, response.status, head.as_ptr(), head.len()) != 0 {
            continue;
        }
        let mut buf = vec![0u8; 50_000];
        let mut gone = false;
        loop {
            let n = response.body.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            let code = loop {
                match se_sss_http_body(update, id, buf.as_ptr(), n, 1000) {
                    2 => continue,
                    code => break code,
                }
            };
            assert!(code >= 0, "{}", last_error());
            if code == 1 {
                gone = true;
                break;
            }
        }
        if !gone {
            se_sss_http_end(update, id, ptr::null(), 0);
        }
    }
    let result = take(msgpack, se_sss_update_wait(update));
    se_sss_update_free(update);
    result
}

unsafe fn start(msgpack: bool, r: &Value) -> *mut SssUpdate {
    let bytes = enc(msgpack, r);
    se_sss_update_start(bytes.as_ptr(), bytes.len())
}

/// Otzaria's earlier format: the fixture's v30 lines built as a segment-set release and
/// installed at `vectors`.
fn install_old_format(env: &Env, vectors: &Path) {
    use otzaria_semantic_search::cancellation::CancellationToken;
    use otzaria_semantic_search::distribution::builder::{build, BuildRequest};
    use otzaria_semantic_search::distribution::corpus::JsonlCorpus;
    use otzaria_semantic_search::semantic::segment_set::{install_package, InstallExpectation, InstallSource};
    let out = vectors.with_file_name("old-format-build");
    std::fs::create_dir_all(&out).unwrap();
    let identity = out.join("corpus-identity.json");
    std::fs::write(
        &identity,
        json!({"text": otzaria_semantic_search::semantic::versioning::TextIdentity::with_line_text_version(4), "library_version": 30,
               "library_release_tag": fixture::library_tag(30), "document_id_scheme_version": 1})
        .to_string(),
    )
    .unwrap();
    let lines: String = fixture::library(30)
        .iter()
        .enumerate()
        .map(|(i, (book, text))| {
            json!({"line_id": i as u64 + 1, "semantic_text": null, "semantic_notes": [],
                   "source_book_key": format!("id:{book}"), "title": format!("book {book}"), "reference": "",
                   "section_id": 1, "segment": 0, "is_pdf": false, "line_hash": 0, "content_hash": book,
                   "facets": [], "text": text})
            .to_string()
                + "\n"
        })
        .collect();
    let lines_path = out.join("corpus-lines.jsonl");
    std::fs::write(&lines_path, lines).unwrap();
    let package = out.join("package");
    let report = build(
        BuildRequest {
            output_path: package.clone(),
            model_path: env.fixture.model_path.clone(),
            model: fixture::model_identity(&env.fixture.model_path),
            chunking: fixture::chunking(),
            created_at: "2026-12-01T00:00:00Z".to_string(),
            batch_size: 2,
            codec: Default::default(),
            allow_non_semantic_backend: true,
        },
        &JsonlCorpus::load(&identity, &lines_path).unwrap(),
    )
    .unwrap();
    install_package(
        vectors,
        &InstallSource {
            segment: &package.join("segment.oxv"),
            manifest_json: &std::fs::read_to_string(package.join("release.json")).unwrap(),
        },
        &InstallExpectation { identity: report.manifest.identity.clone(), published_manifest_sha256: Some(report.manifest_sha256) },
        &CancellationToken::new(),
    )
    .unwrap();
}

/// A mirror folder (Otzaria's `otzaria-mirror-api.json`) holding what the stand-in serves:
/// the release list, every release asset, the model's files and the catalogue.
fn write_mirror(env: &Env, dir: &Path) {
    let client = env.fixture.github.client();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("files")).unwrap();
    std::fs::write(dir.join("releases.json"), env.fixture.github.releases_json()).unwrap();
    let releases: Value = serde_json::from_str(&env.fixture.github.releases_json()).unwrap();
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
        let mut response = client.send(&HttpRequest {
            method: Method::Get,
            url: url.clone(),
            headers: Vec::new(),
            follow_redirects: true,
            timeout: None,
        })
        .unwrap();
        assert_eq!(response.status, 200, "{url}");
        let mut bytes = Vec::new();
        response.body.read_to_end(&mut bytes).unwrap();
        let path = format!("files/{i}.bin");
        std::fs::write(dir.join(&path), &bytes).unwrap();
        // Half the files without a digest: the mirror's asset digests come from the index.
        let mut entry = json!({"path": path, "size": bytes.len()});
        if i % 2 == 0 {
            entry["sha256"] = github::sha256_hex(&bytes).into();
        }
        files.insert(url.clone(), entry);
    }
    std::fs::write(
        dir.join("otzaria-mirror-api.json"),
        json!({"formatVersion": 1,
               "repositories": {"Otzaria/otzaria-semantic-search": {"releases": "releases.json"}},
               "files": files})
        .to_string(),
    )
    .unwrap();
}

fn scenario(env: &Env, msgpack: bool) {
    assert_eq!(se_set_wire_format(if msgpack { SE_WIRE_MSGPACK } else { SE_WIRE_JSON }), 0);
    let base = env.base.join(if msgpack { "msgpack" } else { "json" });
    let _ = std::fs::remove_dir_all(&base);
    let host = env.fixture.github.client();
    let github = &env.fixture.github;
    unsafe {
        // Nothing installed.
        let vectors = base.join("vectors");
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_format).unwrap(), Value::Null);
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_info).unwrap(), Value::Null);

        // Check only: the plan, nothing downloaded or installed.
        let check = run(msgpack, start(msgpack, &request(&vectors, 30, json!({"host_http": true, "check_only": true}))), host.as_ref(), false).unwrap();
        assert_eq!(check["updated"], false, "{check}");
        assert_eq!(check["from"], Value::Null);
        let plan = &check["plan"];
        assert_eq!(plan["releases"].as_array().unwrap().len(), 1, "{check}");
        assert_eq!(plan["releases"][0]["release_tag"], fixture::release_tag(30));
        assert_eq!(plan["releases"][0]["from"], Value::Null);
        assert!(plan["model_bytes"].as_u64().unwrap() > 0);
        assert!(plan["bytes"].as_u64().unwrap() > plan["model_bytes"].as_u64().unwrap());
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_format).unwrap(), Value::Null);
        let models = vectors.join("models");
        assert!(std::fs::read_dir(&models).map_or(true, |d| d.flatten().all(|e| e.file_name().to_string_lossy().starts_with('.'))));

        // The update through the host's HTTP.
        github.clear_log();
        let outcome = run(msgpack, start(msgpack, &request(&vectors, 30, json!({"host_http": true}))), host.as_ref(), false).unwrap();
        assert_eq!(outcome["updated"], true, "{outcome}");
        assert_eq!(outcome["to"], 30);
        assert_eq!(outcome["downloaded_bytes"], check["plan"]["bytes"]);
        assert_eq!(outcome["plan"], Value::Null);
        assert!(!github.log().is_empty());
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_format).unwrap(), "keyed");
        let info = path_call(msgpack, &vectors, se_sss_vectors_info).unwrap();
        assert_eq!(info["format"], "keyed");
        assert_eq!(info["library_version"], 30);
        assert_eq!(info["models_installed"], json!(["int8"]));

        // Up to date: a check needs nothing.
        let up = run(msgpack, start(msgpack, &request(&vectors, 30, json!({"host_http": true, "check_only": true}))), host.as_ref(), false).unwrap();
        assert_eq!(up["updated"], false, "{up}");
        assert_eq!(up["plan"], Value::Null);
        assert_eq!(up["from"], 30);

        // v31 published as a delta: a check plans it, the set stays at v30.
        let delta = run(msgpack, start(msgpack, &request(&vectors, 31, json!({"host_http": true, "check_only": true}))), host.as_ref(), false).unwrap();
        let plan = &delta["plan"];
        assert_eq!(plan["releases"][0]["release_tag"], fixture::delta_tag(31), "{delta}");
        assert_eq!(plan["releases"][0]["from"], 30);
        assert_eq!(plan["releases"][0]["to"], 31);
        assert_eq!(plan["model_bytes"], 0);
        assert_eq!(plan["bytes"], plan["releases"][0]["bytes"]);
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_info).unwrap()["library_version"], 30);

        // A host whose every call fails: the update fails, nothing changes.
        let failed = run(msgpack, start(msgpack, &request(&vectors, 31, json!({"host_http": true}))), host.as_ref(), true).unwrap_err();
        assert!(failed["kind"] == "network" || failed["kind"] == "update", "{failed}");
        assert_eq!(path_call(msgpack, &vectors, se_sss_vectors_info).unwrap()["library_version"], 30);

        // Cancelled while its request waits for the host.
        let waiting = start(msgpack, &request(&vectors, 31, json!({"host_http": true})));
        assert!(!take(msgpack, se_sss_http_next(waiting, 5000)).unwrap().is_null());
        se_sss_update_cancel(waiting);
        assert_eq!(take(msgpack, se_sss_update_wait(waiting)).unwrap_err()["kind"], "cancelled");
        assert_eq!(se_sss_http_head(waiting, 0, 200, ptr::null(), 0), 1, "a dropped request is gone");
        se_sss_update_free(waiting);

        // Requests are refused without host_http; local_source needs it; mirror_dir excludes it.
        let own = start(msgpack, &request(&base.join("other"), 30, json!({"catalog_url": "https://127.0.0.1:9/c.json"})));
        assert!(take(msgpack, se_sss_http_next(own, 0)).is_err());
        se_sss_update_free(own);
        assert!(start(msgpack, &request(&vectors, 30, json!({"local_source": true}))).is_null());
        assert!(start(msgpack, &request(&vectors, 30, json!({"host_http": true, "mirror_dir": base}))).is_null());

        // The host's local source: no page probe on GitHub's pages.
        let local = base.join("local");
        github.clear_log();
        let outcome = run(msgpack, start(msgpack, &request(&local, 31, json!({"host_http": true, "local_source": true}))), host.as_ref(), false).unwrap();
        assert_eq!(outcome["to"], 31, "{outcome}");
        assert!(github.log().iter().all(|l| !l.starts_with("HEAD ")), "{:?}", github.log());

        // From a mirror folder: the network untouched; check-only first.
        let mirror = base.join("mirror");
        write_mirror(env, &mirror);
        let from_mirror = base.join("from-mirror");
        github.clear_log();
        let planned = run(msgpack, start(msgpack, &request(&from_mirror, 31, json!({"mirror_dir": mirror, "check_only": true}))), host.as_ref(), false).unwrap();
        assert_eq!(planned["plan"]["releases"][0]["release_tag"], fixture::release_tag(31), "{planned}");
        let outcome = run(msgpack, start(msgpack, &request(&from_mirror, 31, json!({"mirror_dir": mirror}))), host.as_ref(), false).unwrap();
        assert_eq!(outcome["updated"], true, "{outcome}");
        assert_eq!(outcome["to"], 31);
        assert!(github.log().is_empty(), "the mirror update went to the network: {:?}", github.log());
        assert_eq!(path_call(msgpack, &from_mirror, se_sss_vectors_info).unwrap()["library_version"], 31);
        // A mirror whose file was cut short fails, as Otzaria's does.
        let cut = base.join("mirror-cut");
        write_mirror(env, &cut);
        let index: Value = serde_json::from_str(&std::fs::read_to_string(cut.join("otzaria-mirror-api.json")).unwrap()).unwrap();
        let base_31 = format!("/releases/download/{}/", fixture::release_tag(31));
        let segment = index["files"].as_object().unwrap().iter().filter(|(u, _)| u.contains(&base_31)).max_by_key(|(_, f)| f["size"].as_u64()).unwrap().1["path"].as_str().unwrap().to_string();
        std::fs::write(cut.join(segment), b"short").unwrap();
        assert!(run(msgpack, start(msgpack, &request(&base.join("from-cut"), 31, json!({"mirror_dir": cut}))), host.as_ref(), false).is_err());
        assert!(start(msgpack, &request(&vectors, 31, json!({"mirror_dir": base.join("none")}))).is_null());
        assert_eq!(last_error()["kind"], "not_found");

        // Otzaria's earlier format reads as such, not as a damaged set.
        let old = base.join("old");
        install_old_format(env, &old);
        assert_eq!(path_call(msgpack, &old, se_sss_vectors_format).unwrap(), "oxv");
        let info = path_call(msgpack, &old, se_sss_vectors_info).unwrap();
        assert_eq!(info["format"], "oxv", "{info}");
        assert_eq!(info["library_version"], 30);
        assert_eq!(info["models_installed"], json!([]));
        // Something unreadable is "unknown", and vectors_info says why.
        let broken = base.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("CURRENT"), "not a pointer").unwrap();
        assert_eq!(path_call(msgpack, &broken, se_sss_vectors_format).unwrap(), "unknown");
        assert!(path_call(msgpack, &broken, se_sss_vectors_info).is_err());

        // The query model with no set: the catalogue's download and the installed copy.
        let check = |r: Value| {
            let bytes = enc(msgpack, &r);
            take(msgpack, se_sss_model_check(bytes.as_ptr(), bytes.len(), ptr::null()))
        };
        let model_dir = env.fixture.model_path.parent().unwrap().to_path_buf();
        let ran = check(json!({"model_dir": model_dir, "text": "עד סוף האשמורה הראשונה"})).unwrap();
        assert_eq!(ran["family_id"], fixture::FAMILY, "{ran}");
        assert_eq!(ran["embedding_dim"], 64);
        assert_eq!(ran["quantization"], "int8");
        assert!((ran["norm"].as_f64().unwrap() - 1.0).abs() < 1e-3, "{ran}");
        let installed = std::fs::read_dir(vectors.join("models")).unwrap().flatten().find(|e| !e.file_name().to_string_lossy().starts_with('.')).unwrap().path();
        assert_eq!(check(json!({"model_dir": installed})).unwrap()["checksum"], ran["checksum"]);
        assert_eq!(check(json!({"model_dir": base.join("no-model")})).unwrap_err()["kind"], "model_missing");
        assert_eq!(check(json!({"model_dir": model_dir, "graph": "LICENSE"})).unwrap_err()["kind"], "model_missing");
        let cancel = se_sss_cancel_new();
        se_sss_cancel(cancel);
        let bytes = enc(msgpack, &json!({"model_dir": model_dir}));
        assert_eq!(take(msgpack, se_sss_model_check(bytes.as_ptr(), bytes.len(), cancel)).unwrap_err()["kind"], "cancelled");
        se_sss_cancel_free(cancel);
    }
}

#[test]
fn semantic_through_the_c_abi_in_both_wire_formats() {
    let base = std::env::temp_dir().join(format!("se_sss_ffi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let fixture = fixture::write(&base.join("fixture"));
    fixture.publish_base(fixture::LIBRARY_VERSION + 1);
    fixture.publish_delta(fixture::LIBRARY_VERSION, fixture::LIBRARY_VERSION + 1);
    let env = Env { fixture, base: base.clone() };
    scenario(&env, false);
    scenario(&env, true);
    assert_eq!(se_set_wire_format(SE_WIRE_JSON), 0);
    let _ = std::fs::remove_dir_all(&base);
}

//! The C ABI (ffi.rs): a `terms` request (untagged alternatives + flattened word flags) read in
//! MessagePack exactly as `in_value` reads it on the MessagePack wire (the
//! wire switch itself is process-wide, so it is not flipped here).

use seforim_engine::ffi::QueryProbe;
use seforim_engine::SearchOptions;

#[test]
fn terms_request_round_trips_through_messagepack() {
    let json = r#"{"terms":[{"text":"ab","wildcard":"ab*","gap_to_next":1},{"text":"cd","alternatives":["ef",{"text":"gh","fuzzy_distance":1}]},{"text":"x","exclude":true,"ftslib_grammar":{"prefixes":true,"suffixes":false}}]}"#;
    let options: SearchOptions = serde_json::from_str(json).unwrap();
    let bytes = rmp_serde::to_vec_named(&options).unwrap();
    let probe: QueryProbe = rmp_serde::from_slice(&bytes).unwrap();
    assert!(probe.terms);
    let back: SearchOptions = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(format!("{:?}", back.terms), format!("{:?}", options.terms));
    assert_eq!(format!("{:?}", back.to_request(false).unwrap()), format!("{:?}", options.to_request(false).unwrap()));
    // the JSON wire picks the options form too
    let probe: QueryProbe = serde_json::from_str(json).unwrap();
    assert!(probe.terms);
}

/// A panic caught at the C boundary names its reason and where it happened.
#[test]
fn a_caught_panic_names_its_reason_and_location() {
    use std::ffi::CStr;
    let out = seforim_engine::ffi::guard(-1, || -> Result<i32, String> { panic!("boom {}", 7) });
    assert_eq!(out, -1);
    let text = unsafe { CStr::from_ptr(seforim_engine::ffi::se_last_error()) }.to_string_lossy().into_owned();
    assert!(text.starts_with("internal panic in seforim engine: boom 7 (at "), "{text}");
    assert!(text.contains("ffi.rs:"), "{text}");
    // a panic carried over from another thread: its reason
    let out = seforim_engine::ffi::guard(-1, || -> Result<i32, String> {
        let r = std::thread::spawn(|| panic!("worker {}", 3)).join();
        std::panic::resume_unwind(r.unwrap_err())
    });
    assert_eq!(out, -1);
    let text = unsafe { CStr::from_ptr(seforim_engine::ffi::se_last_error()) }.to_string_lossy().into_owned();
    assert_eq!(text, "internal panic in seforim engine: worker 3");
    // the next call clears it
    assert_eq!(seforim_engine::ffi::guard(0, || Ok(1)), 1);
    assert!(unsafe { CStr::from_ptr(seforim_engine::ffi::se_last_error()) }.is_empty());
}

/// `se_last_error_kind`: read from the engine error's type, not its text; 0
/// after a call that succeeded; 1 (other) for an error that is not the
/// engine's (a panic, a bad argument).
#[test]
fn last_error_kind_comes_from_the_error() {
    use seforim_engine::ffi::*;
    use seforim_engine::{Error, ErrorKind};
    let kind = |e: Error| {
        assert_eq!(guard(-1, || -> Result<i32, String> { Err(err_for_tests(e)) }), -1);
        se_last_error_kind()
    };
    assert_eq!(kind(Error::Busy("busy: held".into())), ErrorKind::Busy as u32);
    assert_eq!(kind(Error::NeedsRebuild("old layout".into())), ErrorKind::NeedsRebuild as u32);
    assert_eq!(kind(Error::StaleResume), ErrorKind::StaleResume as u32);
    assert_eq!(kind(Error::Cancelled), ErrorKind::Cancelled as u32);
    assert_eq!(se_last_error_cancelled(), 1);
    assert_eq!((kind(Error::SavedMatcher("old bytes".into())), ErrorKind::SavedMatcher as u32), (8, 8));
    let io = |k: std::io::ErrorKind| kind(Error::Io(std::io::Error::from(k)));
    assert_eq!(io(std::io::ErrorKind::PermissionDenied), ErrorKind::Passing as u32);
    assert_eq!(io(std::io::ErrorKind::NotFound), ErrorKind::Damaged as u32);
    assert_eq!(kind(Error::Unsupported("no".into())), ErrorKind::Other as u32);
    // text that only looks like a rebuild error is not one
    assert_eq!(guard(-1, || -> Result<i32, String> { Err("index needs rebuild: no".into()) }), -1);
    assert_eq!(se_last_error_kind(), ErrorKind::Other as u32);
    assert_eq!(guard(0, || Ok(1)), 1);
    assert_eq!(se_last_error_kind(), 0);
}

/// The search thread limit: unset (0) always holds; once the pool runs,
/// only its own count does.
#[test]
fn search_thread_limit() {
    use seforim_engine::ffi::se_set_search_threads;
    use seforim_engine::search::searcher::pool::search_pool;
    assert_eq!(se_set_search_threads(0), 0);
    let threads = search_pool().current_num_threads();
    assert_eq!(se_set_search_threads(threads as u32), 0);
    assert_eq!(se_set_search_threads(0), 0);
    if threads > 1 {
        assert_eq!(se_set_search_threads(1), -1);
        assert_eq!(se_set_search_threads(0), 0);
    }
    assert_eq!(seforim_engine::ffi::se_index_format(), seforim_engine::INDEX_FORMAT);
}

/// A closed search is freed off the caller's thread (`se_search_close`); closing its index
/// waits for that, so the index files are released and the folder can be removed at once.
#[test]
fn closed_searches_are_freed_before_their_index_closes() {
    use seforim_engine::ffi::*;
    use std::ffi::CStr;
    let dir = std::env::temp_dir().join(format!("se_ffi_freed_{}", std::process::id()));
    let path = dir.join("lib").to_string_lossy().into_owned();
    unsafe {
        let schema = seforim_engine::index::schema::sample_line_spec(true, false).to_json();
        let opts = format!(r#"{{"schema":{schema}}}"#);
        let index = se_index_create(path.as_ptr(), path.len(), opts.as_ptr(), opts.len());
        assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let w = se_writer_open(index, 30_000_000, 1);
        for i in 0..200u64 {
            let text = format!("alpha beta{i} gamma{}", i % 7);
            assert_eq!(se_writer_add(w, i, i, 1 + i % 3, text.as_ptr(), text.len()), 0);
        }
        assert_eq!(se_writer_commit(w, std::ptr::null(), 0), 0);
        se_writer_close(w);
        let q = serde_json::to_vec(&serde_json::json!({"terms": ftslib_query_syntax::terms("alpha beta*")})).unwrap();
        for round in 0..20 {
            // streamed (closed after the first page, as the hosts do) and whole
            let s = if round % 2 == 0 {
                let s = se_search_stream(index, q.as_ptr(), q.len(), std::ptr::null());
                assert!(!s.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
                assert!(se_search_stream_pull(s, 10, -1) >= 0);
                s
            } else {
                se_search(index, q.as_ptr(), q.len())
            };
            assert!(!s.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            assert!(se_search_hit_count(s) >= 10);
            se_search_close(s);
        }
        se_search_close(std::ptr::null_mut());
        se_index_close(index);
    }
    std::fs::remove_dir_all(&dir).expect("every closed search released the index files");
}

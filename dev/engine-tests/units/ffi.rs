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

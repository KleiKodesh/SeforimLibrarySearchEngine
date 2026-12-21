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

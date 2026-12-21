//! The tests of `seforim_engine::util_base64`, over the public API.

use seforim_engine::util_base64::*;

#[test]
fn round_trip() {
    for len in 0..20 {
        let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
        assert_eq!(decode(&encode(&bytes)).unwrap(), bytes);
    }
    assert_eq!(encode(b"Man"), "TWFu");
    assert_eq!(encode(b"Ma"), "TWE=");
    assert!(decode("a b").is_err());
}

//! The documents index through the C ABI, JSON wire format.

mod common;

#[test]
fn docs_json_through_c_abi() {
    common::docs_round_trip(false);
}

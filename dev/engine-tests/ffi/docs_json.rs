//! The documents index through the C ABI, JSON wire format.

mod common;

#[test]
fn docs_json_through_c_abi() {
    common::docs_round_trip(false);
}

/// Read-only opens, reload if changed and the update lock (ABI 70), JSON wire format.
#[test]
fn locks_json_through_c_abi() {
    common::lock_round_trip(false);
}

/// The no-merge open, the waiting close and the index format (ABI 83), JSON wire format.
#[test]
fn lifecycle_json_through_c_abi() {
    common::lifecycle_round_trip(false);
}

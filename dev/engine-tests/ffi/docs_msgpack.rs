//! The documents index through the C ABI, MessagePack wire format.

mod common;

#[test]
fn docs_msgpack_through_c_abi() {
    common::docs_round_trip(true);
}

/// Read-only opens, reload if changed and the update lock (ABI 70), MessagePack wire format.
#[test]
fn locks_msgpack_through_c_abi() {
    common::lock_round_trip(true);
}

/// The no-merge open, the waiting close and the index format (ABI 83), MessagePack.
#[test]
fn lifecycle_msgpack_through_c_abi() {
    common::lifecycle_round_trip(true);
}

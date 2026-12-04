//! The documents index through the C ABI, MessagePack wire format.

mod common;

#[test]
fn docs_msgpack_through_c_abi() {
    common::docs_round_trip(true);
}

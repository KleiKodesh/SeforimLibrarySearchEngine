//! The MessagePack wire format (ABI 39) end to end through the C ABI.

mod common;

#[test]
fn messagepack_round_trip_through_c_abi() {
    common::round_trip(true);
}

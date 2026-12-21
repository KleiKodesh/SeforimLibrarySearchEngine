//! The JSON wire format (the default) end to end through the C ABI: the same round
//! trip as `msgpack_wire.rs`.

mod common;

#[test]
fn json_round_trip_through_c_abi() {
    common::round_trip(false);
}

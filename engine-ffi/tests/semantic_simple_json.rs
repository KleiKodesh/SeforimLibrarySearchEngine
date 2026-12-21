//! The simple semantic C ABI in JSON (the wire format is process-wide: one format per binary).
#![cfg(feature = "otzaria")]
mod sem_common;

#[test]
fn simple_semantic_abi_json() {
    sem_common::run_all(false);
}

//! The tests of `seforim_engine::search_worker_pools`, over the public API.

#[test]
fn indexing_pool_workers_run_in_background_mode() {
    let all = seforim_engine::search_worker_pools::indexing_pool()
        .broadcast(|_| tantivy::indexer::thread_priority::is_background());
    assert!(all.into_iter().all(|b| b));
}

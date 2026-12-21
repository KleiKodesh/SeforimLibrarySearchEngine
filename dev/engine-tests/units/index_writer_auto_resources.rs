//! The tests of `seforim_engine::index_writer_auto_resources`, over the public API.

use seforim_engine::index_writer_auto_resources::*;

#[test]
fn budgets_stay_in_range() {
    let threads = auto_threads();
    assert!(threads >= 1);
    let idle = idle_budget_per_thread(threads);
    assert!((MIN_BUDGET_PER_THREAD..=MAX_BUDGET_PER_THREAD).contains(&idle));
    let active = active_budget_per_thread(threads);
    assert!((MIN_BUDGET_PER_THREAD..=ACTIVE_BUDGET_PER_THREAD).contains(&active));
}

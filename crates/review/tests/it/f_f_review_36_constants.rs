//! ACCEPTANCE:

use wefton_review::review::ledger_query::{
    default_page_limit, first_page_deadline_ms, hot_retention_months, max_page_limit,
    small_sample_threshold,
};

#[test]
fn ledger_default_page_limit_fixed() {
    assert_eq!(default_page_limit(), 100u32);
}

#[test]
fn ledger_max_page_limit_fixed() {
    assert_eq!(max_page_limit(), 1000u32);
}

#[test]
fn ledger_small_sample_threshold_fixed() {
    assert_eq!(small_sample_threshold(), 20u64);
}

#[test]
fn ledger_first_page_deadline_fixed() {
    assert_eq!(first_page_deadline_ms(), 5000u64);
}

#[test]
fn ledger_hot_retention_fixed() {
    assert_eq!(hot_retention_months(), 24u32);
}

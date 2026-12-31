#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod acceptance;
mod api_route;
pub mod audit_filename_guard;
pub mod dg_rcpt;
pub mod f_f_usage_242_batch;
pub mod f_f_usage_242_receipts;
pub mod f_f_usage_89_acceptance;
pub mod nohuman_reset_gates;
pub mod quota_summary_saved;
pub mod receipt_open;
pub mod todo_usage_1_a_bounds;
pub mod todo_usage_1_b_acceptance;
pub mod todo_usage_rules_1_deferred;
pub mod u_budget_reset_hook;
pub mod u_budget_ts_form;
pub mod u_c4_usage_a_budget;
pub mod u_c4_usage_a_pool_sources;
pub mod u_c4_usage_a_pool_sources_b;
pub mod u_c4_usage_a_resources;
pub mod u_c4_usage_c_read_inventory;
pub mod u_c4_usage_c_read_state;
pub mod u_c4_usage_d_health;
pub mod u_c4_usage_e_collection_schedule;
pub mod u_c5_usage_ledger_lock_input_guard;
pub mod u_c_usage_ledger_identity;
pub mod u_c_usage_ledger_identity_b;
pub mod u_guse_actor_gates;
pub mod usage_health_bound_acceptance;

#[allow(dead_code)]
#[path = "common/budget_fakes.rs"]
mod budget_fakes;
#[allow(dead_code)]
#[path = "common/read_state_fakes.rs"]
mod read_state_fakes;

#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod acceptance_gateway;
pub mod acceptance_tuning_cost;
pub mod acceptance_tuning_cost_b;
pub mod acceptance_tuning_draw;
pub mod acceptance_tuning_estimate;
pub mod acceptance_tuning_explore;
pub mod acceptance_tuning_explore_b;
pub mod acceptance_tuning_rank;
pub mod acceptance_tuning_reviewer;
pub mod acceptance_tuning_reviewer_b;
pub mod acceptance_tuning_support;
pub mod u_c4_models_a_model_policy;
pub mod u_m1_tier_registry;
pub mod u_m1_tiers;
pub mod u_m2a_policy_resolve;
pub mod u_m2b_prices_route;
pub mod u_n01_manual_choice_matrix;
pub mod u_n01_manual_choice_provenance;
pub mod u_n01_manual_choice_retained;
pub mod u_n01_manual_choice_source;
pub mod u_n01_manual_choice_source_b;
pub mod u_n01_manual_choice_structural;
pub mod u_n01_manual_choice_wire;
pub mod u_n01_manual_policy_envelope;
pub mod u_n01_manual_policy_retained;
pub mod u_r5_worker_tuning;
pub mod u_r7_policy_lists;

#[path = "u_n01_manual_choice_common/mod.rs"]
mod u_n01_manual_choice_common;

struct CaseName(&'static str);

impl Drop for CaseName {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case: {}", self.0);
        }
    }
}

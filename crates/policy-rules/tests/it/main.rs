#![allow(missing_docs)]

pub mod acceptance;
pub mod acceptance_b;
pub mod acceptance_data_dir_state;
pub mod acceptance_fingerprints;
pub mod acceptance_limits;
pub mod acceptance_presets;
pub mod acceptance_project_native;
pub mod acceptance_rbac_grant_gates;
pub mod c4_retention_resolution;
pub mod dg_floor;
pub mod lead_gate;
pub mod lead_guard;
pub mod limits_weekly_step;
pub mod p18_budgetfuse_acceptance;
pub mod role_dispatch_grants;
pub mod role_profiles;
pub mod ts_r0_tokensave_settings_acceptance;
pub mod u_c4_policy_a_retention_limits;
pub mod u_r1_routing_limits;
pub mod u_r1_routing_limits_b;

struct CaseName(&'static str);

impl Drop for CaseName {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case: {}", self.0);
        }
    }
}

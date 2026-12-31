#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

mod d_turnpoll_ff_acceptance;
pub mod dg_wtfresh;
pub mod int_f_session_rules_50_refusal;
pub mod opt_o20_pack_layer_bytes_acceptance;
#[cfg(feature = "test-runtime")]
pub mod prepared_dispatch;
pub mod qrl_rate_ff;
pub mod r8_run_host;
pub mod rootfail_holds;
pub mod spec_pm01_l1_acceptance;
pub mod spec_pm09_pack_acceptance;
pub mod sr_pm14_acceptance;
pub mod sr_pm_02_acceptance;
pub mod sr_wf_failover_acceptance;
pub mod turn_admission;
pub mod turn_cause;
pub mod turn_dispatch;
pub mod turn_dispatch_gated;
mod turn_dispatch_waits;
pub mod u_c4_sessions_a_continuity;
pub mod u_c4_sessions_a_instructions;
pub mod u_c4_sessions_a_turn_progress;
pub mod u_c4_sessions_b_session_command;
pub mod u_c4_sessions_b_session_command_b;
pub mod u_c4_sessions_c_flag_values;
pub mod u_c4_sessions_c_job_supervisor;
pub mod u_c4_sessions_c_job_supervisor_b;
pub mod u_c4_sessions_c_notice_builder;
pub mod u_c4_sessions_c_recovery_identity;
pub mod u_c4_sessions_c_recovery_provider;
pub mod u_c4_sessions_d_run_reads;
pub mod u_loopguard_turns;
pub mod u_pm1_procproof;
pub mod u_pm1_runrec;
pub mod u_role_dispatch_host;

#[path = "common/continuity_scope.rs"]
mod continuity_scope;
#[path = "job_supervisor/fixtures.rs"]
mod job_supervisor_fixtures;
mod model_send_sites;

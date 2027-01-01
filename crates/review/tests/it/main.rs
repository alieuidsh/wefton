#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod acceptance;
pub mod acp_g13_review_copy_acceptance;
pub mod brk_hostgitfix_p1;
pub mod copytruth;
#[cfg(target_os = "linux")]
pub mod credname_acceptance;
pub mod dg_packets;
pub mod dg_rvcopy;
pub mod dg_rvro;
#[cfg(target_os = "linux")]
pub mod diskfull_modes;
pub mod f_f_review_139_feedback;
pub mod f_f_review_36_constants;
pub mod gitbytes_acceptance;
pub mod harness;
pub mod r13b_review_record;
pub mod review_copy_fakes;
pub mod review_handoff_tests;
pub mod run_ledger;
pub mod rvc_big;
pub mod rvc_exact;
pub mod self_opt_cause_classifier_acceptance;
pub mod u_c4_review_a_verify_checks;
pub mod u_c4_review_a_verify_exec;
pub mod u_c4_review_a_verify_exec_artifact;
pub mod u_c4_review_a_verify_exec_b;
pub mod u_c4_review_a_verify_exec_budget;
pub mod u_c4_review_a_verify_exec_capture;
pub mod u_c4_review_b_review_copy;
pub mod u_c4_review_b_review_copy_b;
pub mod u_c4_review_b_review_copy_c;
pub mod u_c4_review_b_review_copy_fswalk;
pub mod u_c4_review_b_review_history;
pub mod u_c4_review_b_review_isolation;
pub mod u_c4_review_c_review_assign;
pub mod u_c4_review_d_feedback;
pub mod u_c4_review_d_ledger;
pub mod u_c4_review_e_fix_loop;
pub mod u_c4_review_e_packet;
pub mod u_c4_review_e_publish;
pub mod u_c_review_check_stubs;
pub mod u_c_review_patch_stubs;
pub mod u_n01_check_invoke;
pub mod u_n01_r12_sandbox_checks;
pub mod u_pm1_assign;
pub mod u_pm1_repair;
pub mod u_pm1_runner_partial;
pub mod u_role_reviewer_rights;
pub mod winfix_symlink_acceptance;

#[path = "r13b_support/agents.rs"]
mod r13b_agents;
#[path = "r13b_support/history.rs"]
mod r13b_history;
#[path = "r13b_support/sessions.rs"]
mod r13b_sessions;

mod plain_git;
pub mod winfix_pathnorm_acceptance;

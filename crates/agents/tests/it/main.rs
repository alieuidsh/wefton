#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

pub mod acceptance;
pub mod ea_runner_guard;
pub mod f_f_agents_122_refusals;
pub mod host_svc_01_leadership_r2;
pub mod isoa_spawn;
pub mod leader_seat_holder_release;
pub mod leader_wake_write_flag;
pub mod r5_begin_ask;
pub mod retry_break;
pub mod ru3_papercuts_c_leader_retire;
pub mod runner_diskfull_turns;
pub mod runner_interrupted_turns;
pub mod runner_process_record;
pub mod runner_recovery;
pub mod runner_svc_classifier_guard;
pub mod runner_working_tree;
pub mod rust_orphan_pidonly_acceptance;
pub mod spawn_model_redaction;
pub mod spawn_table;
pub mod start_drop_gap;
pub mod suspend_turn_ways;
pub mod task_message_epoch;
pub mod turn_count;
pub mod u_c4_agents_a_agent_dispatch;
pub mod u_c4_agents_a_agent_predicates;
pub mod u_c4_agents_a_agent_registry;
pub mod u_c4_agents_a_agent_registry_b;
pub mod u_c4_agents_a_agent_registry_epoch;
pub mod u_c4_agents_a_lease_store;
pub mod u_c4_agents_a_lease_store_b;
pub mod u_c4_agents_b_guidance;
pub mod u_c4_agents_b_guidance_b;
pub mod u_c4_agents_b_runner_svc;
pub mod u_c4_agents_b_runner_svc_authz;
pub mod u_c4_agents_b_runner_svc_b;
pub mod u_c4_agents_b_runner_svc_liveness;
pub mod u_c4_agents_b_runner_svc_reconcile;
pub mod u_c4_agents_b_runner_svc_stall_proof;
pub mod u_c4_agents_c_eval_plan;
pub mod u_c4_agents_c_eval_score;
pub mod u_c4_agents_c_paired_eval;
pub mod u_c4_agents_c_prompt_ab;
pub mod u_c4_agents_d_runtime_caps;
pub mod u_c4_agents_d_runtime_dispatch_diag;
pub mod u_c4_agents_e_orch_insights;
pub mod u_c4_agents_e_orch_stats;
pub mod u_c4_agents_e_stats_insights;
pub mod u_c4_agents_e_stats_insights_b;
pub mod u_c_support_agents_dispatch;
pub mod u_loopguard_sweep;
pub mod u_n01_retire_agent;
pub mod u_p05_blocked_attention;
pub mod u_pm1_runrec;

#[path = "stats_insights/fixtures.rs"]
mod stats_insights_fixtures;

#[path = "common/dispatch_rig.rs"]
pub(crate) mod dispatch_rig;

struct CaseName(&'static str);

impl Drop for CaseName {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("case {}", self.0);
        }
    }
}

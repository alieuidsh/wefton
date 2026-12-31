#![allow(missing_docs)]

#[path = "../../../../tools/test-support/case_on_panic.rs"]
mod case_on_panic;

pub mod bounded_matrix;
#[cfg(target_os = "linux")]
pub mod brk_hostgitfix_p1;
mod deep_tree;
pub mod ea_events;
pub mod ea_git_run_output;
pub mod ea_group;
pub mod ea_probe;
pub mod ea_runner_host;
pub mod ea_runner_native;
pub mod ea_tree;
pub mod file_owner;
pub mod flake_probescope_clock_native;
pub mod gitbytes_acceptance;
pub mod host_svc_r3_cross_process_close;
#[cfg(target_os = "linux")]
pub mod hostgitb_r4;
#[cfg(target_os = "linux")]
pub mod hostgitb_r5;
#[cfg(target_os = "linux")]
pub mod hostgitb_ways;
#[cfg(target_os = "linux")]
pub mod hostgitfix_malicious_repo;
pub mod lifecycle_contract;
pub mod p03_child_diagnostics;
pub mod pdeathsig_thread;
pub mod procleak_invariant;
pub mod reap_group;
#[cfg(target_os = "linux")]
mod spinhost_orphans;
pub mod u_c5_git_owned_b1a;
pub mod u_c5_proc_cancel_observer;
pub mod u_c5_process_a_core_no_console;
pub mod u_c5_process_a_process_identity;
pub mod u_c5_process_a_worktree_git;
pub mod u_c5_process_a_worktree_git_b;
pub mod u_c5_process_a_worktree_git_c;
pub mod u_c5_process_a_worktree_git_hooks;
pub mod u_c5_process_b_launch_wrap;
pub mod u_c5_process_b_runtime_launch;
pub mod u_c_stubs_runner_host;
pub mod u_git_run_stubs;
pub mod u_removal_retry;
pub mod w2spawn_ff_acceptance;
pub mod win_git_load;
pub mod win_job_spawn;
pub mod win_rt_spawn_owned_acceptance;
pub mod win_spawn_inherit;
pub mod winsw_stdin_acceptance;
pub mod wrt01_restricted_launch_acceptance;

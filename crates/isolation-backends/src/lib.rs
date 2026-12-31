pub mod backend_registry;
#[cfg(target_os = "linux")]
pub mod bwrap_launch;
mod check_cleanup_linux;
pub mod check_launch_linux;
mod check_supervision;
mod check_tree_close_linux;
pub mod code_index_mount;
#[cfg(target_os = "linux")]
pub(crate) mod content_seen;
pub mod desktop_launch;
pub mod file_digest;
pub mod home_openings;
pub mod home_view;
pub mod init_native;
pub mod launch_record;
pub mod launch_table;
pub mod linux_bubblewrap;
pub mod linux_compare;
pub mod linux_exec;
pub mod linux_probe;
mod linux_retained;
#[cfg(target_os = "linux")]
pub mod linux_rust_toolchain;
pub mod mxc_mode;
pub mod mxc_mode_child;
#[cfg(target_os = "windows")]
pub mod mxc_mode_controls;
pub mod mxc_mode_judge;
#[cfg(target_os = "windows")]
pub mod mxc_mode_win;
pub mod network_allowlist;
#[cfg(target_os = "linux")]
pub mod project_view;
#[cfg(target_os = "linux")]
pub mod resource_mount;
pub mod run_lease_sync;
#[cfg(target_os = "linux")]
pub mod sandbox_canary;
pub mod sealed_command;
#[cfg(target_os = "linux")]
pub mod sealed_filter;
#[cfg(target_os = "linux")]
pub mod seat_marks;
pub mod secret_env_launch;
pub mod self_executable;
pub mod space_disk;
pub mod tool_server;
#[cfg(target_os = "linux")]
mod usage_probe;
pub mod win_agent_token;
pub mod win_egress;
pub mod win_launch;
pub mod win_launch_env;
// No unit test sees the home of the account that runs it.
#[cfg(test)]
wefton_testkit::made_up_home!();

#[cfg(test)]
mod win_launch_fault_tests;
pub mod win_measure;
#[cfg(all(target_os = "windows", test))]
pub mod win_mxc_env_probe;
#[cfg(all(target_os = "windows", test))]
pub mod win_mxc_live_tests;
pub mod win_mxc_os;
pub mod win_mxc_plan;
pub mod win_mxc_retained;
pub mod win_network;
pub mod win_paths;
pub mod win_probe;
pub mod win_probe_launch;
#[cfg(target_os = "windows")]
pub mod win_probe_os;
pub mod win_profile;
#[cfg(target_os = "windows")]
pub mod win_red_list;
#[cfg(target_os = "windows")]
pub mod win_restricted_oneshot;
pub mod win_rt_acl;
pub mod win_sandbox_posture;
#[cfg(target_os = "windows")]
pub mod win_tls_roots;
#[cfg(target_os = "windows")]
pub mod win_usage_query;
pub mod worker_cli_mount;
pub mod wsl;

fn wall_now() -> std::time::SystemTime {
    std::time::SystemTime::now()
}

pub mod runtime_owner_common;

pub mod runtime_profile;

pub mod user_red_list;

pub mod user_red_list_safety;

pub mod runtime_executable;

#[cfg(test)]
mod runtime_executable_tests;
#[cfg(all(test, target_os = "linux"))]
mod test_scratch;

#[cfg(target_os = "linux")]
pub mod runtime_authorization;
#[cfg(all(test, target_os = "linux"))]
mod runtime_authorization_tests;

#[cfg(target_os = "linux")]
pub mod codex_renew;
#[cfg(target_os = "linux")]
pub mod login_holder;
#[cfg(target_os = "linux")]
pub mod reviewed_sandbox;
#[cfg(all(test, target_os = "linux"))]
mod reviewed_sandbox_tests;

#[cfg(target_os = "linux")]
pub mod runtime_prepared;
#[cfg(all(test, target_os = "linux"))]
mod runtime_prepared_tests;

#[cfg(target_os = "linux")]
pub mod launch_prepare;
#[cfg(all(test, target_os = "linux"))]
mod launch_prepare_tests;

#[cfg(target_os = "linux")]
pub mod host_inventory;
#[cfg(target_os = "linux")]
mod host_red_list;
#[cfg(target_os = "linux")]
pub use host_red_list::projection_allowed;
pub mod red_list_rules;

/// Single-source sandbox red-list catalogue shared by Linux launch masks and code-index exclusions.
pub const HOST_RED_LIST_CATALOGUE: &str = red_list_rules::CATALOGUE;

/// The lock the sign-in command keeps while a runtime is being signed in to.
pub fn sign_in_lock_name(runtime: &str) -> String {
    format!("login-{runtime}.lock")
}

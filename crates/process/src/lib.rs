#[allow(missing_docs)]
pub mod bounded;
pub mod cgroup_oom;
pub mod clock;
pub mod core_limit;
pub mod core_no_console;
pub mod die_with_parent;
pub mod file_owner;
pub mod git_drivers;
#[cfg(windows)]
pub(crate) mod git_windows;
#[cfg(target_os = "linux")]
pub(crate) mod group_look;
pub mod host_git;
pub mod in_use;
pub mod kill_tree;
pub mod launch_wrap;
#[cfg(target_os = "linux")]
pub mod left_over;
pub mod lifecycle_events;
pub mod linux_stdio;
pub mod pid_signal;
pub mod proc_ref;
pub mod process_activity;
pub mod process_group;
pub mod process_identity;
pub mod reap;
#[cfg(all(test, target_os = "linux"))]
mod reap_reuse_tests;
#[cfg(any(target_os = "linux", windows))]
pub mod ref_transaction_process;
mod runner_host;
pub mod space_disk;
pub mod space_observe;
pub mod start_identity;
pub mod test_guard;
pub use runner_host::{NativeRunnerHost, native_runner_host};
#[cfg(target_os = "linux")]
pub mod runner_unit;
pub mod runtime_launch;
pub mod runtime_probe;
#[cfg(target_os = "linux")]
pub mod scope_holder;
#[cfg(target_os = "linux")]
pub mod scope_unit;
#[cfg(target_os = "linux")]
pub mod sealed_filter;
pub mod tree_removal;
pub mod tree_supervision;
pub mod win_process;
pub mod worktree_git;

fn wall_now() -> std::time::SystemTime {
    std::time::SystemTime::now()
}

pub mod owner_process;

#[cfg(target_os = "linux")]
pub mod linux_peer;

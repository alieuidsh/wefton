#![cfg_attr(
    test,
    allow(
        clippy::duplicate_mod,
        reason = "Repeated modules retain their test registrations and fixture scopes"
    )
)]

// No unit test sees the home of the account that runs it.
#[cfg(test)]
wefton_testkit::made_up_home!();

#[cfg(test)]
extern crate self as wefton;

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
#[path = "../tests/it/support/lock_clock.rs"]
mod lock_clock;

#[allow(dead_code)]
pub mod app_entry;
#[cfg(test)]
#[path = "../tests/it/app_entry_tests.rs"]
mod app_entry_tests;
#[cfg(all(test, target_os = "linux"))]
mod person_login_table_tests;

/// Test-binary-only defaults: the whole lib test process runs with the
/// fixed test environment pinned (same defaults as the `it` binary carries
/// in its harness): the file-creation mask, the language, the time zone,
/// and the auto-start switch. Unit tests never need an in-process
/// auto-start; without this, an in-process command entry would install the
/// queued-work hook and a later in-process message send in any test would
/// fire it. Home and the XDG folders stay ambient: tests re-execute this
/// binary with a chosen home, and a process pin would clobber it.
/// `cfg(test)` keeps this out of the shipped library and every binary
/// built on it.
#[cfg(all(test, target_os = "linux"))]
mod test_process_defaults {
    // SAFETY: placing a plain function pointer in the platform init array is
    // the documented way to run code before main; the target only calls
    // setenv/umask with valid arguments and needs no runtime.
    #[allow(unsafe_code)]
    #[used]
    #[unsafe(link_section = ".init_array")]
    static PIN: unsafe extern "C" fn() = pin;

    #[allow(unsafe_code)]
    unsafe extern "C" fn pin() {
        // SAFETY: runs single-threaded before main, with valid
        // NUL-terminated arguments; the Rust runtime is not needed.
        unsafe {
            libc::umask(0o022);
            libc::setenv(c"WEFTON_RUNNER_AUTO_START".as_ptr(), c"0".as_ptr(), 1);
            // Absent only: a deliberate ambient language still wins, and
            // the product then never reads the host locale.
            libc::setenv(c"WEFTON_LANG".as_ptr(), c"en".as_ptr(), 0);
            libc::setenv(c"TZ".as_ptr(), c"UTC".as_ptr(), 1);
        }
    }

    #[test]
    fn lib_test_process_defaults_are_pinned() {
        assert_eq!(
            std::env::var("WEFTON_RUNNER_AUTO_START").as_deref(),
            Ok("0"),
            "the lib test process must default the auto-start override to off"
        );
        assert_eq!(std::env::var("TZ").as_deref(), Ok("UTC"));
        // No unit test in this binary mutates this name, so it still
        // holds what the pin set before main.
        assert!(
            !std::env::var("WEFTON_LANG")
                .as_deref()
                .unwrap_or_default()
                .is_empty(),
            "a language stays pinned"
        );
    }
}

#[cfg(all(feature = "test-runtime", not(debug_assertions)))]
compile_error!(
    "the test-runtime feature is for test builds only; release builds must not enable it"
);

pub mod agent_facade;
pub mod agent_output;
#[cfg(target_os = "linux")]
mod api_route_command;
pub mod browser_bin;
#[cfg(target_os = "linux")]
pub mod browser_cdp;
pub mod browser_embedded;
#[cfg(target_os = "linux")]
pub mod browser_session;
pub mod build_identity;
pub mod channel_permission;
#[cfg(target_os = "linux")]
mod check_summary;
pub mod close_sequence;
pub mod code_index_command;
pub mod code_index_triggers;
pub mod commands;
pub mod context_command;
pub mod context_defaults;
pub mod context_l2;
pub mod data_mark;
pub mod docs_query_client;
pub mod doctor_parts;
pub mod guide_hint;
pub mod home_openings;
#[cfg(unix)]
pub mod home_proposals;
pub(crate) mod leader_queue;
pub mod library_command;
pub mod library_parts;
#[cfg(not(windows))]
mod login_command;
#[cfg(target_os = "linux")]
mod mcp_server_command;
pub mod n01_commands;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
mod n01_session_command;
pub(crate) mod next_commands;
pub use next_commands::command_at_data_dir;
pub(crate) mod optimizer;
pub mod project_main;
pub mod project_memory_command;
pub mod red_list_command;
pub mod refusal_shape;
pub mod runner_ensure;
#[cfg(target_os = "linux")]
mod runner_left_over;
pub mod sandbox_command;
pub mod sandbox_probe_command;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
mod session_mcp;
pub mod space_fs;
pub mod space_inventory;
#[cfg(target_os = "linux")]
pub mod storage_words;
pub mod store_lease;
pub mod task_close;
pub(crate) mod task_drop_stop;
pub(crate) mod task_handover_carry;
pub(crate) mod task_reply_file;
pub mod turn_commands;
#[cfg(target_os = "linux")]
pub mod turn_supervisor;
pub mod turn_token;
#[cfg(not(windows))]
mod uninstall_command;
#[cfg(target_os = "linux")]
mod update_command;
pub mod web_fetch;
pub mod win_check;
#[cfg(windows)]
mod win_sandbox_command;
#[cfg(windows)]
pub mod win_sandbox_prove;
#[cfg(windows)]
mod windows_candidate_repo;
#[cfg(windows)]
mod windows_report_git;
#[cfg(windows)]
mod windows_writer;
#[cfg(target_os = "linux")]
mod worker_copy;
pub mod worker_serve;

#[doc(hidden)]
pub mod test_seams;

#[cfg(any(target_os = "linux", windows))]
pub use commands::maintenance::maintenance_command;

#[cfg(any(target_os = "linux", windows))]
pub mod review_packets_step;

#[cfg(any(target_os = "linux", windows))]
pub mod maintenance_storage_step;

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
use commands::runner::runner_board;
#[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
use commands::runner::runner_board_ext;
#[cfg(all(target_os = "linux", feature = "stall-zero-b"))]
use commands::runner::runner_watchdog;

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub use commands::runner::runner_command;

#[cfg(any(target_os = "linux", windows))]
pub use commands::runtime_hold::runtime_hold_command;

#[cfg(any(target_os = "linux", windows))]
pub use commands::usage::usage_command;

#[cfg(any(target_os = "linux", windows))]
pub use commands::message::message_command;

#[cfg(any(target_os = "linux", windows))]
pub use commands::wait::wait_command;

#[cfg(any(target_os = "linux", windows))]
pub use commands::task::worker_cli_wire;

#[allow(missing_docs)]
pub fn installed_command_handlers(
    backup: wefton_cli::command_registry::OutputHandler,
    task: wefton_cli::command_registry::OutputHandler,
) -> Vec<(&'static str, wefton_cli::command_registry::OutputHandler)> {
    #[cfg(windows)]
    wefton_review::review_copy::archive_copy::install_windows_candidate_opener(
        windows_candidate_repo::open,
    );
    #[cfg(windows)]
    let _ = wefton_messages::task_lifecycle::set_native_report_git(std::sync::Arc::new(
        windows_report_git::Collector,
    ));
    commands::installed(backup, task)
}

#[cfg(any(target_os = "linux", windows))]
pub fn n01_service_factories() -> wefton_cli::compose::ServiceFactories {
    app_entry::n01_compose::factories(app_entry::execution_inputs::create)
}

#[cfg(target_os = "linux")]
pub use app_entry::execution_inputs::{HarnessTransportOverride, HarnessTransports};

#[cfg(target_os = "linux")]
pub fn n01_service_factories_with_harness_transports(
    make: HarnessTransportOverride,
) -> wefton_cli::compose::ServiceFactories {
    n01_service_factories_with_harness_usage(make, app_entry::n01_compose::usage)
}

/// Tests with scripted usage executables must supply their own usage owner.
/// Overriding the turn transport alone retains installed-source verification.
#[cfg(target_os = "linux")]
pub fn n01_service_factories_with_harness_usage(
    make: HarnessTransportOverride,
    usage_owner: wefton_cli::compose::ServiceConstructor,
) -> wefton_cli::compose::ServiceFactories {
    app_entry::n01_compose::factories_with_boxed(
        app_entry::execution_inputs::execution_factory_with_harness_transports(make),
        usage_owner,
    )
}

#[cfg(target_os = "linux")]
pub fn n01_service_factories_with_check_override(
    make: Option<HarnessTransportOverride>,
    backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    probe: wefton_contracts::platform_records::BackendProbeResult,
) -> wefton_cli::compose::ServiceFactories {
    app_entry::n01_compose::factories_with_boxed(
        app_entry::execution_inputs::execution_factory_with_check_override(make, backend, probe),
        app_entry::n01_compose::usage,
    )
}

#[cfg(target_os = "linux")]
pub fn host_check_environment_with_override(
    data_dir: &std::path::Path,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    probe: wefton_contracts::platform_records::BackendProbeResult,
) -> std::sync::Arc<dyn wefton_review::check_plan::CheckEnvironmentPort> {
    std::sync::Arc::new(app_entry::n01_check_profile::HostCheckEnvironment {
        data_dir: data_dir.to_path_buf(),
        state,
        process: std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        backend,
        verification_probe: Some(probe),
        clock: std::sync::Arc::new(wefton_process::clock::NativeClock),
        git_run: std::sync::Arc::new(wefton_process::worktree_git::GitRunAdapter),
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn public_entry_constructs_factories_without_opening_services() {
    let _factories = n01_service_factories();
}

#[cfg(test)]
#[test]
fn n01_commands_reads_no_test_env() {
    let source = concat!(
        include_str!("n01_commands.rs"),
        include_str!("commands/agent_linux.rs"),
        include_str!("commands/leader_linux.rs"),
        include_str!("commands/project_linux.rs"),
        include_str!("commands/project_open.rs"),
        include_str!("commands/setup_linux.rs"),
        include_str!("commands/skill_linux.rs"),
        include_str!("commands/status_linux.rs"),
        include_str!("commands/usage_linux.rs"),
        include_str!("usage_command.rs"),
        include_str!("commands/usage_windows.rs"),
    );
    let session = include_str!("n01_session_command.rs");
    let review = include_str!("n01_commands_review.rs");
    assert!(
        !source.contains("WEFTON_TEST_")
            && !session.contains("WEFTON_TEST_")
            && !review.contains("WEFTON_TEST_"),
        "installed commands must not read any test env var; test hooks live behind the test-runtime feature"
    );
}

#[cfg(all(test, target_os = "linux"))]
mod runner_turn_tests;

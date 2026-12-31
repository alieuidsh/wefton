#[path = "app_entry/constructors.rs"]
mod constructors;

pub(crate) use constructors::registered_constructors;

#[path = "app_entry/principal.rs"]
pub(crate) mod principal;

#[path = "app_entry/login_table.rs"]
pub(crate) mod login_table;

#[path = "app_entry/probe_inputs.rs"]
pub(crate) mod probe_inputs;

#[allow(dead_code)]
#[path = "app_entry/selected_launch.rs"]
pub(crate) mod selected_launch;

#[cfg(target_os = "linux")]
pub(crate) mod acp_discovery;
#[cfg(target_os = "linux")]
mod acp_plan;
pub(crate) mod client_notice;
#[cfg(target_os = "linux")]
pub(crate) mod community_login;
#[path = "app_entry/early_exit_log.rs"]
pub(crate) mod early_exit_log;
#[allow(dead_code)]
#[path = "app_entry/host_admission.rs"]
pub mod host_admission;
#[allow(dead_code)]
#[path = "app_entry/host_pin.rs"]
pub(crate) mod host_pin;
#[allow(dead_code)]
#[path = "app_entry/host_probe.rs"]
pub(crate) mod host_probe;
#[allow(dead_code)]
#[path = "app_entry/runtime_evidence.rs"]
pub(crate) mod runtime_evidence;
#[allow(dead_code)]
#[path = "app_entry/runtime_fetch.rs"]
pub mod runtime_fetch;
pub mod runtime_reporting;
pub use runtime_factories::drain_acp_rejections;
#[allow(dead_code)]
#[path = "app_entry/runtime_isolated.rs"]
pub mod runtime_isolated;
#[allow(dead_code)]
#[path = "app_entry/runtime_launch.rs"]
pub(crate) mod runtime_launch;
#[allow(dead_code)]
pub use wefton_contracts::runtime_roles;
#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/installed_start_table_tests.rs"]
mod installed_start_table_tests;
#[cfg(target_os = "linux")]
#[path = "app_entry/runtime_snapshot.rs"]
pub(crate) mod runtime_snapshot;
#[allow(dead_code)]
#[path = "app_entry/runtime_staged.rs"]
pub(crate) mod runtime_staged;
#[cfg(test)]
#[allow(dead_code)]
#[path = "app_entry/runtime_test_support.rs"]
pub(crate) mod runtime_test_support;
// The `setup fetch` production handler: public so the row's integration tests
// drive the installed path with fixture table rows (data, like the engine's
// fetch_from_table); the installed entries on both platforms call it.
#[path = "app_entry/runtime_install.rs"]
pub(crate) mod runtime_install;
#[path = "app_entry/runtime_settle.rs"]
pub(crate) mod runtime_settle;
#[path = "app_entry/runtime_updates.rs"]
pub(crate) mod runtime_updates;
#[path = "app_entry/setup_attempts.rs"]
pub(crate) mod setup_attempts;
#[path = "app_entry/setup_fetch.rs"]
pub mod setup_fetch;
#[path = "app_entry/setup_fetch_ports.rs"]
pub(crate) mod setup_fetch_ports;

#[allow(dead_code)]
#[path = "app_entry/startup_probe.rs"]
pub mod startup_probe;

#[allow(dead_code)]
#[path = "app_entry/state_inputs.rs"]
pub(crate) mod state_inputs;

#[allow(dead_code)]
#[path = "app_entry/scoped_probe_inputs.rs"]
pub mod scoped_probe_inputs;

#[allow(dead_code)]
#[path = "app_entry/n01_compose.rs"]
pub(crate) mod n01_compose;

#[allow(dead_code)]
#[path = "app_entry/n01_agent.rs"]
pub(crate) mod n01_agent;

#[path = "app_entry/spawn_sender.rs"]
mod spawn_sender;

#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/sandbox_mark_tests.rs"]
mod sandbox_mark_tests;

#[allow(dead_code)]
#[path = "app_entry/n01_ask.rs"]
pub(crate) mod n01_ask;

#[path = "app_entry/live_efforts.rs"]
pub(crate) mod live_efforts;

#[path = "app_entry/dispatch_choice.rs"]
pub(crate) mod dispatch_choice;

#[path = "app_entry/flag_pairs.rs"]
pub(crate) mod flag_pairs;

#[path = "app_entry/spawn_preflight.rs"]
pub(crate) mod spawn_preflight;

#[allow(dead_code)]
#[path = "app_entry/n01_lead.rs"]
pub(crate) mod n01_lead;
pub use n01_lead::keep_acting_leader;

#[allow(dead_code)]
#[path = "app_entry/session_dispatch.rs"]
pub(crate) mod session_dispatch;

#[allow(dead_code)]
#[path = "app_entry/current_policy.rs"]
pub mod current_policy;
#[cfg(target_os = "linux")]
pub(crate) mod seat_network;
#[cfg(target_os = "linux")]
pub(crate) mod setup_files;

#[allow(dead_code)]
#[path = "app_entry/gateway_host.rs"]
pub mod gateway_host;
#[cfg(target_os = "linux")]
#[path = "app_entry/turn_relay.rs"]
pub mod turn_relay;

#[allow(dead_code)]
#[path = "app_entry/version_issuer.rs"]
pub mod version_issuer;

#[allow(dead_code)]
#[path = "app_entry/launch_probe.rs"]
pub(crate) mod launch_probe;

#[allow(dead_code)]
#[path = "app_entry/retained_plan.rs"]
pub mod retained_plan;

#[path = "app_entry/install_exclusion.rs"]
pub(crate) mod install_exclusion;

#[path = "app_entry/brief_guard.rs"]
pub(crate) mod brief_guard;
#[path = "app_entry/l1_staging.rs"]
pub(crate) mod l1_staging;
#[allow(dead_code)]
#[path = "app_entry/n01_sessions.rs"]
pub mod n01_sessions;
#[path = "app_entry/seat_folders.rs"]
pub(crate) mod seat_folders;
#[cfg(target_os = "linux")]
#[path = "app_entry/skill_command.rs"]
pub(crate) mod skill_command;

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[allow(clippy::duplicate_mod)]
#[path = "store_lease.rs"]
pub(crate) mod store_lease;

#[cfg(any(target_os = "linux", windows))]
#[allow(dead_code)]
#[path = "app_entry/n01_process.rs"]
pub(crate) mod n01_process;
#[cfg(any(target_os = "linux", windows))]
#[path = "app_entry/native_runtime_router.rs"]
pub(crate) mod native_runtime_router;
#[cfg(any(target_os = "linux", windows))]
#[path = "app_entry/runtime_factories.rs"]
pub(crate) mod runtime_factories;

#[cfg(any(target_os = "linux", windows))]
#[allow(dead_code)]
#[path = "app_entry/execution_inputs.rs"]
pub(crate) mod execution_inputs;

#[path = "app_entry/check_detect.rs"]
pub(crate) mod check_detect;
#[path = "app_entry/host_resource_provider.rs"]
pub(crate) mod host_resource_provider;
#[path = "app_entry/list_look.rs"]
pub mod list_look;
#[allow(dead_code)]
#[path = "app_entry/n01_project.rs"]
pub(crate) mod n01_project;
#[allow(dead_code)]
#[path = "app_entry/n01_project_defaults.rs"]
pub(crate) mod n01_project_defaults;
#[path = "app_entry/n01_status.rs"]
pub(crate) mod n01_status;
pub(crate) mod paid_models;
#[path = "app_entry/readiness.rs"]
pub(crate) mod readiness;
pub use readiness::refusal_screen;
#[path = "app_entry/status_storage.rs"]
pub(crate) mod status_storage;
#[path = "app_entry/win_candidate.rs"]
pub mod win_candidate;

#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/lnx_d47_muse_admission_tests.rs"]
mod lnx_d47_muse_admission_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/lnx_d47_muse_launch_b1_tests.rs"]
mod lnx_d47_muse_launch_b1_tests;
#[path = "app_entry/meaning_detect.rs"]
pub(crate) mod meaning_detect;
#[cfg(target_os = "linux")]
mod memory_notice;
#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/n01_ask_tests.rs"]
mod n01_ask_tests;
#[cfg(target_os = "linux")]
mod n01_check_books;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "app_entry/n01_check_image.rs"]
mod n01_check_image;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "app_entry/n01_check_owner.rs"]
mod n01_check_owner;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "app_entry/n01_check_owner_cargo_tests.rs"]
mod n01_check_owner_cargo_tests;
#[allow(dead_code)]
#[path = "app_entry/n01_check_profile.rs"]
pub(crate) mod n01_check_profile;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use n01_check_profile::check_image_probe_argv;
#[allow(dead_code)]
#[path = "app_entry/n01_checks.rs"]
pub(crate) mod n01_checks;

#[cfg(target_os = "linux")]
pub(crate) mod n01_check_return;
#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/n01_lead_tests.rs"]
mod n01_lead_tests;
#[path = "app_entry/n01_login.rs"]
pub(crate) mod n01_login;
#[cfg(target_os = "linux")]
pub use n01_login::{LoginProbeExtra, login_probe_argv_with};
#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/n01_project_e2e.rs"]
mod n01_project_e2e;
#[path = "app_entry/n01_session.rs"]
pub(crate) mod n01_session;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod seat_refresh;
#[cfg(target_os = "linux")]
pub fn seat_refresh_stand(
    data: &std::path::Path,
    project: &str,
    agent: &str,
    task: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use crate::n01_commands::shared::inputs_of;
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.into(),
        data_source: "explicit".into(),
        actor: None,
        project: Some(project.into()),
        json_output: false,
        platform: "linux".into(),
    };
    crate::n01_session_command::with_services_no_bootstrap(&context, None, |set, _| {
        let (state, execution) = inputs_of(set)?;
        seat_refresh::stand(
            state.state.project_store(project)?,
            &state.state,
            &execution.clock,
            project,
            agent,
            task,
        )
    })
}
#[allow(dead_code)]
pub(crate) mod sign_in_check;
/// Task assignments put a seat where the new task starts.
#[cfg(any(target_os = "linux", windows))]
pub fn install_seat_stand() {
    wefton_messages::task_lifecycle::install_landing_check(crate::close_sequence::check_landing);
    wefton_messages::task_lifecycle::install_seat_stand(
        seat_refresh::stand,
        seat_refresh::stand_locked,
    );
}
#[cfg(target_os = "linux")]
pub(crate) mod toolchain_notice;

#[allow(dead_code)]
#[path = "app_entry/n01_setup.rs"]
pub(crate) mod n01_setup;

#[cfg(any(test, target_os = "linux"))]
#[path = "app_entry/setup_api_key.rs"]
pub(crate) mod setup_api_key;

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "app_entry/n01_setup_ports.rs"]
pub(crate) mod n01_setup_ports;

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "app_entry/n01_setup_sandbox.rs"]
pub(crate) mod n01_setup_sandbox;

#[allow(dead_code)]
#[path = "app_entry/setup_flow.rs"]
pub(crate) mod setup_flow;

#[path = "app_entry/model_sync_repair.rs"]
pub(crate) mod model_sync_repair;

#[cfg(target_os = "linux")]
#[path = "app_entry/platform_check.rs"]
pub(crate) mod platform_check;

#[allow(dead_code)]
#[path = "app_entry/setup_one_answer.rs"]
pub(crate) mod setup_one_answer;
#[path = "app_entry/setup_sandbox_init.rs"]
pub(crate) mod setup_sandbox_init;

#[cfg(all(test, target_os = "linux"))]
#[path = "app_entry/role_rights_real_tests.rs"]
mod role_rights_real_tests;

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
#[path = "app_entry/grant_adapter.rs"]
mod grant_adapter;

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
#[path = "app_entry/resource_broker.rs"]
mod resource_broker;

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
#[path = "app_entry/resource_command.rs"]
pub(crate) mod resource_command;

#[cfg(target_os = "linux")]
#[path = "app_entry/tool_servers.rs"]
pub mod tool_servers;

#[cfg(target_os = "linux")]
#[path = "app_entry/worker_cli.rs"]
pub mod worker_cli;

#[cfg(windows)]
#[path = "app_entry/win_worker_cli.rs"]
pub mod win_worker_cli;

#[allow(dead_code)]
#[path = "app_entry/tier2_runtime.rs"]
pub mod tier2_runtime;

#[cfg(target_os = "linux")]
#[path = "app_entry/host_service_ipc.rs"]
pub mod host_service_ipc;

#[path = "app_entry/host_service_cli.rs"]
pub mod host_service_cli;

/// For `setup` and `doctor` with a refused data folder: their report, when `error` is that
/// refusal and `argv` is one of them.
#[cfg(unix)]
pub fn refused_folder_report(
    argv: &[String],
    error: &wefton_foundation::core_error::WeftonError,
) -> Option<String> {
    let mut words = argv.iter();
    let command = loop {
        match words.next()?.as_str() {
            "--data-dir" => {
                words.next();
            }
            word if word.starts_with("--") => {}
            word => break word,
        }
    };
    if !matches!(command, "setup" | "doctor") {
        return None;
    }
    let (fault, path) = crate::context_command::unsafe_data_dir(error)?;
    if readiness::terminal(argv.iter().any(|arg| arg == "--json")) {
        return Some(refused_folder_terminal(fault, path));
    }
    Some(
        platform_check::refused_folder(std::path::Path::new(path), fault, &error.message)
            .to_string(),
    )
}

/// Terminal rendering of a refused data folder: the repair carries the
/// real folder, recomputed from the path by the same faults `setup`
/// and `doctor` print, never an uncopyable `<data dir>` placeholder.
#[cfg(unix)]
pub(crate) fn refused_folder_terminal(fault: &str, path: &str) -> String {
    let answer = readiness::decide(readiness::Need::Platform(fault.to_owned()), None)
        .with_dir(Some(std::path::Path::new(path)));
    #[cfg(target_os = "linux")]
    {
        let dir = std::path::Path::new(path);
        let drives = wefton_isolation_backends::wsl::host_windows_drives();
        let faults = platform_check::data_dir_faults(dir, &drives);
        answer.screen_with_detail(&faults, &wefton_cli::ui_text::lang())
    }
    #[cfg(not(target_os = "linux"))]
    {
        answer.screen(&wefton_cli::ui_text::lang())
    }
}

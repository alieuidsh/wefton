use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{
    ServiceGraph, ServiceGraphProfile, ServiceHandles, service_graph_with_profile, service_handles,
};
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemPort, LeaseOptions, LocalFolderGuard,
};

use super::imp::{Flags, failure, force_full_m15, io_failure, record_m15_count, usage};
use super::{human_status_missing_dir, missing_data_dir_display};

enum Reader {
    Status,
    SkillRoute,
    LimitsShow,
}

fn classify(argv: &[String]) -> Option<Reader> {
    match argv.first().map(String::as_str) {
        Some("status") => Some(Reader::Status),
        Some("skill") if argv.get(1).map(String::as_str) == Some("route") => {
            Some(Reader::SkillRoute)
        }
        Some("project")
            if argv.get(1).map(String::as_str) == Some("limits")
                && argv.get(2).map(String::as_str) == Some("show") =>
        {
            Some(Reader::LimitsShow)
        }
        _ => None,
    }
}

pub(crate) fn try_fast(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Option<Result<ExitCode, WeftonError>> {
    let reader = classify(argv)?;
    if force_full_m15() {
        return None;
    }
    match reader {
        Reader::Status => try_status(argv, context, out),
        Reader::SkillRoute => try_skill(argv, context, out),
        Reader::LimitsShow => try_limits_show(argv, context, out),
    }
}

struct FastState {
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    agents: Arc<wefton_agents::agent_registry::AgentRegistry>,
    plugins: wefton_plugins::registry::PluginRegistry,
    projects: wefton_projects::project_store::ProjectStore,
    _graph: ServiceGraph,
    _handles: Arc<ServiceHandles>,
}

enum Decline {
    Bootstrap,
    Open,
    Read,
}

impl Decline {
    fn record(self) {
        match self {
            Decline::Bootstrap => record_m15_count("declined bootstrap"),
            Decline::Open => record_m15_count("declined open"),
            Decline::Read => record_m15_count("declined read"),
        }
    }
}

fn open_fast(context: &GlobalContext, project: Option<&str>) -> Result<FastState, Decline> {
    let root = &context.data_dir;
    if !bootstrap_dirs_pinned(root, project) {
        return Err(Decline::Bootstrap);
    }
    open_state(root).map_err(|_| Decline::Open)
}

fn bootstrap_dirs_pinned(root: &std::path::Path, project: Option<&str>) -> bool {
    let mut relatives = vec![
        std::path::PathBuf::from("locks"),
        std::path::PathBuf::from("budget"),
    ];
    if let Some(id) = project
        && wefton_foundation::core_ids::validate_id(id).is_ok()
    {
        relatives.push(std::path::PathBuf::from("projects"));
        let scope = std::path::Path::new("projects").join(id);
        relatives.push(scope.join("locks"));
        relatives.push(scope);
    }
    let guard = std::sync::Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    if guard.assert_local_folder(root).is_err() {
        return false;
    }
    let Ok(filesystem) = wefton_host_state::fs_boundary::host_filesystem_adapter(root) else {
        return false;
    };
    let Ok(pinned) = filesystem.checked_path(root, false) else {
        return false;
    };
    if pinned.check().is_err() || pinned.check_parents().is_err() {
        return false;
    }
    let Some(identity) = pinned.identity() else {
        return false;
    };
    if identity.kind != EntryKind::Directory {
        return false;
    }
    let Ok(boundary) = filesystem.acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: identity,
    }) else {
        return false;
    };
    let mut ok = true;
    for relative in &relatives {
        match boundary.stat(relative) {
            Ok(Some(identity)) if identity.kind == EntryKind::Directory => {}
            _ => {
                ok = false;
                break;
            }
        }
        match boundary.lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        ) {
            Ok(leased) => {
                if leased.check().is_err() || leased.close().is_err() {
                    ok = false;
                    break;
                }
            }
            Err(_) => {
                ok = false;
                break;
            }
        }
    }
    ok && boundary.close().is_ok() && pinned.close().is_ok()
}

fn open_state(root: &std::path::Path) -> Result<FastState, WeftonError> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports};
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(root)?;
    let filesystem = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
        root,
    )?);
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![])?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = open_audit_log(AuditLogOptions {
        file: root.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let state = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        Box::new(credentials),
    ));
    let relay = wefton_storage::st_obligation_relay::prepare_command(&state)?;
    crate::red_list_command::recover(state.as_ref(), root);
    for pending in &relay.failed {
        wefton_foundation::eprintln_clean!(
            "audit relay pending in {}: {:?} ({})",
            pending.scope,
            pending.keys,
            wefton_storage::st_obligation_relay::relay_diagnostic(
                &pending.reason,
                pending.sqlite.as_ref()
            )
        );
    }
    for unreadable in &relay.unreadable {
        wefton_foundation::eprintln_clean!(
            "audit relay could not read project {}: {}",
            unreadable.project_id,
            wefton_storage::st_obligation_relay::relay_diagnostic(
                &unreadable.reason,
                unreadable.sqlite.as_ref()
            )
        );
    }
    let ports: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        ports.clone(),
        clock.clone(),
    ));
    let plugins = wefton_plugins::registry::plugin_registry(ports.clone());
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01)?;
    let handles = Arc::new(service_handles(&graph));
    let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    // The read helper's sync environment: base names only. Its children
    // are git, which needs none of the person's XDG folders.
    let parent =
        wefton_contracts::child_env::allowlisted_env(&parent, &Default::default(), &[], &[])?;
    let projects = wefton_projects::project_store::project_store(
        ports,
        agents.clone(),
        clock,
        Arc::new(wefton_process::worktree_git::StatusExclusionAdapter),
        (handles.clone(), handles.clone()),
        (handles.clone(), Arc::new(RefusingBackend)),
        (
            Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            (
                Arc::new(crate::app_entry::n01_project::FsPathProbe {
                    filesystem: filesystem.clone(),
                }),
                parent,
                "linux".to_owned(),
                Arc::new(wefton_process::worktree_git::GitRunAdapter),
            ),
        ),
    );
    Ok(FastState {
        state,
        agents,
        plugins,
        projects,
        _graph: graph,
        _handles: handles,
    })
}

struct RefusingBackend;

fn backend_refusal() -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        "the fast read path cannot launch backends",
        "fast_read_no_backend",
    )
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for RefusingBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(backend_refusal())
    }

    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(backend_refusal())
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        use wefton_contracts::platform_records::{
            BackendLaunchResult, PlatformError, PlatformErrorClass,
        };
        BackendLaunchResult::Refused(Box::new(PlatformError {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            class: PlatformErrorClass::Unsupported,
            reason_code: "fast_read_no_backend".into(),
            retryable: false,
            phase: "fast-read".into(),
            deadline_exceeded: false,
            owned_identity: None,
            message_key: "fast_read_no_backend".into(),
            message_args: Default::default(),
            remedy_key: "none".into(),
        }))
    }

    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(backend_refusal())
    }

    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(backend_refusal())
    }
}

fn check_data_dir(context: &GlobalContext) -> Result<(), WeftonError> {
    let root = &context.data_dir;
    if root.as_os_str().is_empty() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    if !root.is_dir() {
        return Err(failure(
            ErrorCode::NotFound,
            wefton_cli::ui_text::pick(
                "the data directory does not exist; run `wefton setup` first",
                "資料目錄不存在；請先執行 `wefton setup`",
            ),
            "data_dir_missing",
        ));
    }
    Ok(())
}

fn try_status(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Option<Result<ExitCode, WeftonError>> {
    let flags = match Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::STATUS,
    ) {
        Ok(flags) => flags,
        Err(error) => return Some(Err(error)),
    };
    if !flags.words.is_empty() || (flags.has("json") && flags.has("human")) {
        return Some(Err(usage("status takes no arguments")));
    }
    let version = match status_version_string() {
        Ok(version) => version,
        Err(error) => return Some(Err(error)),
    };
    if !context.data_dir.is_dir() {
        let report = format!(
            "{{\"data_dir_missing\":true,\"version\":{version},\"runtime_list\":{runtime_list}}}",
            runtime_list = crate::app_entry::runtime_fetch::list_status(&context.data_dir)
        );

        return Some(write_status_report(&report, &flags, context, out));
    }
    let fast = match open_fast(context, None) {
        Ok(fast) => fast,
        Err(decline) => {
            decline.record();
            return None;
        }
    };
    let report = match fast_status_report(&fast, context, &version) {
        Ok(report) => report,
        Err(_) => {
            Decline::Read.record();
            return None;
        }
    };

    record_m15_count("fast 2 store+audit");
    Some(write_status_report(&report, &flags, context, out))
}

fn status_version_string() -> Result<String, WeftonError> {
    let info = crate::build_identity::version_info(&[])?;
    wefton_cli::cli_version_status::render_version(
        &info,
        true,
        wefton_cli::cli_output::Language::En,
    )
}

fn fast_status_report(
    fast: &FastState,
    context: &GlobalContext,
    version: &str,
) -> Result<String, WeftonError> {
    let projects = fast.projects.projects()?;
    let bindings = super::imp::status_bindings(&projects, |id| fast.agents.bindings(id))?;
    let quota = {
        let ports: Arc<dyn wefton_state_ports::store::StatePorts> = fast.state.clone();
        let summary = wefton_usage::quota_summary::saved_quota(ports, &bindings);
        if summary.is_empty() {
            "unknown".to_owned()
        } else {
            summary
        }
    };
    let report = crate::app_entry::n01_status::status_with_quota(
        &context.data_dir,
        &fast.projects,
        &fast.plugins,
        &quota,
        &crate::app_entry::host_resource_provider::provider(context.data_dir.clone()),
    )?;
    let report = crate::app_entry::runtime_reporting::annotate(
        report,
        crate::app_entry::runtime_reporting::inventory(fast.state.as_ref())?,
    )?;
    let ids: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
    let waiting = crate::app_entry::n01_status::leader_waiting_json(fast.state.as_ref(), &ids);
    let report = crate::app_entry::n01_status::inject_leader_waiting(&report, &waiting);
    let queue = crate::leader_queue::status_json(fast.state.clone(), &ids, context);
    let report = crate::leader_queue::inject_status(&report, &queue);
    let report =
        crate::app_entry::n01_status::inject_task_tiers(&report, fast.state.as_ref(), &ids);
    let report =
        crate::leader_queue::inject_runner_waiting(&report, fast.state.as_ref(), &ids, context);
    #[cfg(target_os = "linux")]
    let report =
        crate::app_entry::n01_status::inject_runner_programs(&report, &context.data_dir, &ids);
    #[cfg(target_os = "linux")]
    let report = crate::app_entry::n01_login::inject_sign_in_waiting(
        &report,
        fast.state.clone(),
        &ids,
        &context.data_dir,
    );
    let report =
        crate::app_entry::n01_status::inject_review_off(report, fast.state.as_ref(), &ids)?;
    let report = crate::app_entry::n01_status::inject_checks_trial(
        report,
        fast.state.as_ref(),
        &ids,
        &context.data_dir,
    );
    let report = crate::app_entry::n01_status::inject_checks_none(
        report,
        fast.state.as_ref(),
        &ids,
        &context.data_dir,
    );
    let report = crate::app_entry::n01_status::inject_wrong_copies(&report, fast.state.as_ref());
    Ok(format!(
        "{{\"version\":{version},\"runtime_list\":{},{}",
        crate::app_entry::runtime_fetch::list_status(&context.data_dir),
        &report[1..]
    ))
}

fn write_status_report(
    report: &str,
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let report =
        crate::app_entry::n01_status::inject_build_cache(report.to_owned(), &context.data_dir);
    #[cfg(target_os = "linux")]
    let report = crate::worker_copy::inject_status(report, &context.data_dir);
    if crate::app_entry::readiness::terminal(flags.has("json")) {
        // The opened projects and the rest first, then the one next step.
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| usage("invalid status output"))?;
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        let answer = crate::app_entry::readiness::assess(context, None);
        // Before setup there is no rest: the missing folder plus the one
        // next step, never a second "Next step" line nor a blank path.
        let head = if value["data_dir_missing"] == true {
            human_status_missing_dir(value["dataDir"].as_str().unwrap_or("unknown"))
        } else {
            super::imp::human_status(&value)
        };
        writeln!(
            out,
            "{head}\n{}",
            answer.screen(&wefton_cli::ui_text::lang())
        )
        .map_err(io_failure)?;
        crate::app_entry::n01_status::write_build_cache(&value, out).map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    let report = crate::app_entry::readiness::status(&report, context, flags.has("json"));
    if flags.has("human") && !crate::app_entry::readiness::terminal(false) {
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| usage("invalid status output"))?;
        crate::leader_queue::prepare_status(&mut value, context);
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        writeln!(out, "{}", super::imp::human_status(&value)).map_err(io_failure)?;
        crate::app_entry::n01_status::write_build_cache(&value, out).map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "{}",
            wefton_contracts::outside_text::Screen::json(&report)
        )
        .map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

fn try_skill(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Option<Result<ExitCode, WeftonError>> {
    let command =
        match wefton_cli::skill_cli::parse_skill_command(argv.get(1..).unwrap_or_default()) {
            Ok(command) => command,
            Err(error) => return Some(Err(error)),
        };
    if let Err(error) = check_data_dir(context) {
        return Some(Err(error));
    }
    let fast = match open_fast(context, None) {
        Ok(fast) => fast,
        Err(decline) => {
            decline.record();
            return None;
        }
    };
    let lines = match crate::app_entry::skill_command::run(
        fast.state.as_ref(),
        &context.data_dir,
        &command,
        "",
    ) {
        Ok(lines) => lines,
        Err(_) => {
            Decline::Read.record();
            return None;
        }
    };
    record_m15_count("fast 2 store+audit");
    for line in &lines {
        if let Err(error) = writeln!(out, "{line}").map_err(io_failure) {
            return Some(Err(error));
        }
    }
    Some(Ok(ExitCode::Success))
}

fn try_limits_show(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Option<Result<ExitCode, WeftonError>> {
    let action = argv.get(2).map(String::as_str);
    let flags = match Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_LIMITS_SET,
    ) {
        Ok(flags) => flags,
        Err(error) => return Some(Err(error)),
    };
    if !matches!(action, Some("show" | "set"))
        || (action == Some("show") && (!flags.words.is_empty() || flags.value("actor").is_some()))
        || (action == Some("set") && flags.words.is_empty())
    {
        return Some(Err(usage(
            "usage: project limits show [--project <id>] | project limits set <key>=<value> [...] [--project <id>] [--actor <actor>] | project limits spaces [--project <id>] [--space <agent-id>] [--json] / 用法：project limits show、project limits set 或 project limits spaces",
        )));
    }
    let project = match flags.project_required(context) {
        Ok(project) => project,
        Err(error) => return Some(Err(error)),
    };
    if let Err(error) = check_data_dir(context) {
        return Some(Err(error));
    }
    let fast = match open_fast(context, Some(&project)) {
        Ok(fast) => fast,
        Err(decline) => {
            decline.record();
            return None;
        }
    };
    let current =
        match wefton_projects::project_store::effective_project_limits(&fast.projects, &project) {
            Ok(mut current) => {
                super::project_limits_command::hide_retired_limits(&mut current);
                current
            }
            Err(_) => {
                Decline::Read.record();
                return None;
            }
        };
    record_m15_count("fast 2 store+audit");
    match writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&current)
    )
    .map_err(io_failure)
    {
        Ok(()) => Some(Ok(ExitCode::Success)),
        Err(error) => Some(Err(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn classify_names_the_three_readers() {
        assert!(matches!(classify(&argv(&["status"])), Some(Reader::Status)));
        assert!(matches!(
            classify(&argv(&["status", "--human"])),
            Some(Reader::Status)
        ));
        assert!(matches!(
            classify(&argv(&["skill", "route", "--project", "p"])),
            Some(Reader::SkillRoute)
        ));
        assert!(matches!(
            classify(&argv(&["project", "limits", "show"])),
            Some(Reader::LimitsShow)
        ));
        for words in [
            vec!["project", "limits", "set", "a=b"],
            vec!["project", "open"],
            vec!["project", "limits"],
            vec!["skill", "list"],
            vec!["skill"],
            vec!["agent", "spawn"],
            vec!["runner", "status"],
            vec!["maintenance"],
            vec!["review", "assign"],
            vec!["session", "run"],
            vec!["setup"],
            vec!["runtime-hold", "clear"],
            vec!["statusx"],
        ] {
            assert!(
                classify(&argv(&words)).is_none(),
                "{words:?} is unclassified"
            );
        }
        assert!(classify(&[]).is_none(), "empty argv is unclassified");
    }

    #[test]
    fn open_fast_missing_bootstrap_declines_without_creating() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let context = GlobalContext {
            data_dir: data.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        assert!(matches!(open_fast(&context, None), Err(Decline::Bootstrap)));
        assert!(matches!(
            open_fast(&context, Some("project_90000000000000000000000000000009")),
            Err(Decline::Bootstrap)
        ));
        let mut entries: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        assert!(
            entries.is_empty(),
            "the fast open creates nothing: {entries:?}"
        );
    }
}

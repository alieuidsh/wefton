fn win_ensure_bootstrap_directories(
    set: &wefton_cli::compose::ServiceSet,
    project: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
    let (state, _) = win_inputs_of(set)?;
    let filesystem = state.state.filesystem();
    let root = filesystem.bound_data_root()?;
    let pinned = filesystem.checked_path(&root, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let identity = pinned
        .identity()
        .ok_or_else(|| win_failure(ErrorCode::NotFound, "data directory disappeared", "EUNSAFE"))?;
    if identity.kind != EntryKind::Directory {
        return Err(win_failure(
            ErrorCode::Forbidden,
            "data root is not a directory",
            "EUNSAFE",
        ));
    }
    let boundary = filesystem.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })?;
    let result = (|| {
        win_ensure_directory(boundary.as_ref(), std::path::Path::new("locks"))?;
        win_ensure_directory(boundary.as_ref(), std::path::Path::new("budget"))?;
        if let Some(id) = project
            && wefton_foundation::core_ids::validate_id(id).is_ok()
        {
            win_ensure_directory(boundary.as_ref(), std::path::Path::new("projects"))?;
            let project = std::path::Path::new("projects").join(id);
            win_ensure_directory(boundary.as_ref(), &project)?;
            win_ensure_directory(boundary.as_ref(), &project.join("locks"))?;
        }
        Ok(())
    })();
    let closed = boundary.close();
    let pin_closed = pinned.close();
    match (result, closed, pin_closed) {
        (Err(error), _, _) | (Ok(()), Err(error), _) | (Ok(()), Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(()), Ok(())) => Ok(()),
    }
}

pub(crate) fn win_with_services<T>(
    context: &GlobalContext,
    project: Option<&str>,
    body: impl FnOnce(
        &wefton_cli::compose::ServiceSet,
        &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    win_with_services_inner(
        context,
        project,
        true,
        || Ok(crate::app_entry::n01_compose::windows_factories()),
        body,
    )
}

/// `win_with_services` with the composition chosen by the caller (a dry run composes
/// read-only state) and the bootstrap folders optional.
pub(crate) fn win_with_services_inner<T>(
    context: &GlobalContext,
    project: Option<&str>,
    bootstrap: bool,
    factories: impl FnOnce() -> Result<wefton_cli::compose::ServiceFactories, WeftonError>,
    body: impl FnOnce(
        &wefton_cli::compose::ServiceSet,
        &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let root = &context.data_dir;
    if root.as_os_str().is_empty() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    if !root.is_dir() {
        return Err(win_failure(
            ErrorCode::NotFound,
            wefton_cli::ui_text::pick(
                "the data directory does not exist; run `wefton setup` first",
                "資料目錄不存在；請先執行 `wefton setup`",
            ),
            "data_dir_missing",
        ));
    }
    let factories = factories()?;
    let mut set =
        wefton_cli::compose::compose(&factories, context, None).map_err(|failure| failure.cause)?;
    let handles = set.handles();
    let result = if bootstrap {
        win_ensure_bootstrap_directories(&set, project).and_then(|_| body(&set, &handles))
    } else {
        body(&set, &handles)
    };
    let closed = wefton_cli::compose::close_service_set(&mut set, &win_closing_deadline());
    match (result, closed) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) | (Err(error), _) => Err(error),
    }
}

pub(crate) fn win_inputs_of(
    set: &wefton_cli::compose::ServiceSet,
) -> Result<
    (
        &wefton_state_ports::compose::StateInputs,
        &wefton_execution_ports::compose::ExecutionInputs,
    ),
    WeftonError,
> {
    match (set.state_inputs(), set.execution_inputs()) {
        (Some(state), Some(execution)) => Ok((state, execution)),
        _ => Err(win_failure(
            ErrorCode::IntegrityFailure,
            "the composed set holds no inputs",
            "inputs_absent",
        )),
    }
}

fn win_agents_of(
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>, WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    match bound_service(handles, ServiceSlot::Agents)? {
        BoundService::Agents(agents) => Ok(agents),
        _ => Err(win_failure(
            ErrorCode::IntegrityFailure,
            "the agents slot holds another service",
            "slot_mismatch",
        )),
    }
}

fn win_models_of(
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<std::sync::Arc<dyn wefton_feature_ports::models::ModelService>, WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    match bound_service(handles, ServiceSlot::Models)? {
        BoundService::Models(models) => Ok(models),
        _ => Err(win_failure(
            ErrorCode::IntegrityFailure,
            "the models slot holds another service",
            "slot_mismatch",
        )),
    }
}

fn win_choice_inputs_of(
    set: &wefton_cli::compose::ServiceSet,
    project: Option<&str>,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<crate::app_entry::dispatch_choice::ChoiceInputs, WeftonError> {
    let (state, _) = win_inputs_of(set)?;
    crate::app_entry::dispatch_choice::production_inputs(
        state.state.clone(),
        win_models_of(handles)?.spawn_model_policy()?,
        project,
    )
}

fn win_lifecycle_of(
    set: &wefton_cli::compose::ServiceSet,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<wefton_agents::agent_lifecycle::AgentLifecycle, WeftonError> {
    let (state, execution) = win_inputs_of(set)?;
    let registry = std::sync::Arc::new(wefton_agents::agent_registry::agent_registry(
        state.state.clone(),
        execution.clock.clone(),
    ));
    Ok(wefton_agents::agent_lifecycle::agent_lifecycle(
        state.state.clone(),
        handles.clone(),
        win_models_of(handles)?,
        handles.clone(),
        registry,
        execution.clock.clone(),
    ))
}

pub(crate) fn win_leadership_of(
    set: &wefton_cli::compose::ServiceSet,
) -> Result<
    (
        wefton_agents::leadership::Leadership,
        std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ),
    WeftonError,
> {
    let (state, execution) = win_inputs_of(set)?;
    let leases = wefton_agents::lease_store::lease_store(
        state.state.clone(),
        std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
    )?;
    let lc = wefton_agents::leadership::LeaderLifecycle::new(
        set.handles(),
        execution.clock.clone(),
        execution.runner_host.clone(),
        execution.platform_scope.clone(),
    );
    Ok((
        wefton_agents::leadership::leadership(state.state.clone(), leases).with_lifecycle(lc),
        execution.clock.clone(),
    ))
}

/// One line for the sandbox mode and the process-container availability (with its reason).
fn win_human_sandbox(value: &serde_json::Value) -> String {
    let sandbox = &value["sandbox"];
    let container = &sandbox["processContainer"];
    let state = if container["available"] == true {
        "available / 可用".to_owned()
    } else {
        format!(
            "not available / 不可用 ({}): {} / {}",
            container["reason"].as_str().unwrap_or("unknown"),
            container["message"].as_str().unwrap_or(""),
            container["message_zh_tw"].as_str().unwrap_or("")
        )
    };
    format!(
        "Sandbox / 沙盒: {}, network enforcement / 網路管控: {}; process-container: {state}",
        sandbox["mode"].as_str().unwrap_or("unknown"),
        sandbox["network_enforcement"].as_str().unwrap_or("unknown"),
    )
}

fn win_human_status(value: &serde_json::Value) -> String {
    if value["data_dir_missing"] == true {
        return format!(
            "Data directory / 資料目錄: {} (missing / 不存在)\nNext step / 下一步: {}\n{}",
            value["dataDir"].as_str().unwrap_or("unknown"),
            value["next"].as_str().unwrap_or("wefton setup"),
            win_human_sandbox(value)
        );
    }
    let mut result = format!(
        "Data directory / 資料目錄: {}\nProjects / 專案: {}\nPlugins / 外掛: {}\nRetention / 保留: {}\nResources / 資源: {}\nQuota / 配額: {}\nWaiting for own agent / 等待自己的代理: {}\n{}",
        value["dataDir"].as_str().unwrap_or("unknown"),
        value["projects"],
        value["plugins"],
        value["retention"],
        value["resources"].as_str().unwrap_or("unknown"),
        value["quota"].as_str().unwrap_or("unknown"),
        crate::app_entry::n01_status::human_leader_waiting(value),
        win_human_sandbox(value)
    );
    result.push_str(&crate::app_entry::n01_status::human_vendor_seats(value));
    for line in crate::app_entry::n01_status::human_runner_waiting(value) {
        result.push('\n');
        result.push_str(&line);
    }
    for line in crate::app_entry::n01_status::human_task_tiers(value) {
        result.push('\n');
        result.push_str(&line);
    }
    for line in crate::leader_queue::human_status(value) {
        result.push('\n');
        result.push_str(&line);
    }
    result.push_str(&wefton_contracts::outside_text::Screen::readiness(value));
    result.push_str(&crate::app_entry::n01_status::human_code_index(value));
    result
}

pub(crate) fn win_status_full(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_feature_ports::commands::flags::{STATUS, find};
    let flags = WinFlags::parse_with(argv.get(1..).unwrap_or_default(), |name| {
        find(STATUS, name).map(|flag| flag.value.is_some())
    })?;
    if !flags.words.is_empty() || (flags.has("json") && flags.has("human")) {
        return Err(win_usage("status takes no arguments"));
    }
    let info = crate::build_identity::version_info(&[])?;
    let version = wefton_cli::cli_version_status::render_version(
        &info,
        true,
        wefton_cli::cli_output::Language::En,
    )?;
    let sandbox = crate::sandbox_probe_command::sandbox_status(&context.data_dir);
    let report = if !context.data_dir.is_dir() {
        format!(
            "{{\"data_dir_missing\":true,\"next\":\"wefton setup\",\"version\":{version},\"runtime_list\":{runtime_list},\"sandbox\":{sandbox}}}",
            runtime_list = crate::app_entry::runtime_fetch::list_status(&context.data_dir)
        )
    } else {
        let report = win_with_services(context, None, |set, handles| {
            use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
            let projects = handles.projects()?;
            let mut bindings = Vec::new();
            for project in &projects {
                bindings.extend(handles.bindings(&project.id)?);
            }
            let quota = set
                .state_inputs()
                .map(|state| {
                    wefton_usage::quota_summary::saved_quota(state.state.clone(), &bindings)
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into());
            let report = crate::app_entry::n01_status::status_with_quota(
                &context.data_dir,
                handles.as_ref(),
                handles.as_ref(),
                &quota,
                &crate::app_entry::host_resource_provider::provider(context.data_dir.clone()),
            )?;
            let ids: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
            let waiting = set
                .state_inputs()
                .map(|state| {
                    crate::app_entry::n01_status::leader_waiting_json(state.state.as_ref(), &ids)
                })
                .unwrap_or_else(|| "[]".into());
            let report = crate::app_entry::n01_status::inject_leader_waiting(&report, &waiting);
            let queue = set
                .state_inputs()
                .map(|state| crate::leader_queue::status_json(state.state.clone(), &ids, context))
                .unwrap_or_else(|| "[]".into());
            let report = crate::leader_queue::inject_status(&report, &queue);
            let report = set.state_inputs().map_or_else(
                || report.clone(),
                |state| {
                    crate::app_entry::n01_status::inject_task_tiers(
                        &report,
                        state.state.as_ref(),
                        &ids,
                    )
                },
            );
            let report = set.state_inputs().map_or(report.clone(), |state| {
                crate::app_entry::n01_status::inject_wrong_copies(&report, state.state.as_ref())
            });
            #[cfg(all(windows, target_arch = "x86_64"))]
            let report = set.state_inputs().map_or(report.clone(), |state| {
                crate::leader_queue::inject_runner_waiting(
                    &report,
                    state.state.as_ref(),
                    &ids,
                    context,
                )
            });
            Ok(match set.state_inputs() {
                Some(state) => crate::app_entry::n01_status::inject_review_off(
                    report,
                    state.state.as_ref(),
                    &ids,
                )?,
                None => report,
            })
        })?;
        format!(
            "{{\"version\":{version},\"runtime_list\":{},\"sandbox\":{sandbox},{}",
            crate::app_entry::runtime_fetch::list_status(&context.data_dir),
            &report[1..]
        )
    };
    if crate::app_entry::readiness::terminal(flags.has("json")) {
        // The opened projects and the rest first, then the one next step.
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| win_usage("invalid status output"))?;
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                crate::n01_commands::missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        let answer = crate::app_entry::readiness::assess(context, None);
        // Before setup there is no rest: the missing folder plus the one
        // next step, never a second "Next step" line nor a blank path.
        let head = if value["data_dir_missing"] == true {
            crate::n01_commands::human_status_missing_dir(
                value["dataDir"].as_str().unwrap_or("unknown"),
            )
        } else {
            win_human_status(&value)
        };
        writeln!(
            out,
            "{head}\n{}",
            answer.screen(&wefton_cli::ui_text::lang())
        )
        .map_err(win_io)?;
        return Ok(ExitCode::Success);
    }
    let report = crate::app_entry::readiness::status(&report, context, flags.has("json"));
    if flags.has("human") && !crate::app_entry::readiness::terminal(false) {
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| win_usage("invalid status output"))?;
        crate::leader_queue::prepare_status(&mut value, context);
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                crate::n01_commands::missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        writeln!(out, "{}", win_human_status(&value)).map_err(win_io)?;
    } else {
        writeln!(
            out,
            "{}",
            wefton_contracts::outside_text::Screen::json(&report)
        )
        .map_err(win_io)?;
    }
    Ok(ExitCode::Success)
}

#[cfg(windows)]
pub(crate) fn win_ensure_effect_authorization(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    actor: &str,
) -> Result<(), WeftonError> {
    use wefton_service::orch_service::{
        ServiceOptions, activate_effect_authorization, default_lock_heartbeat_ms,
        default_lock_stale_ms, default_lock_timeout_ms, new_service,
    };
    if state
        .state
        .store()
        .get("effect-authorization", "current")?
        .is_some()
    {
        return Ok(());
    }
    let service = new_service(
        state.state.clone(),
        state.folder_guard.clone(),
        ServiceOptions {
            data_dir: state.data_dir.clone(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        execution.process.clone(),
        execution.clock.clone(),
    )?;
    activate_effect_authorization(&service, actor, Some("windows-mxc"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub(
        _argv: &[String],
        _context: &GlobalContext,
        _out: &mut dyn std::io::Write,
    ) -> Result<ExitCode, WeftonError> {
        Ok(ExitCode::Success)
    }

    /// The missing-data-dir status report names a real command in
    /// its `next` field. Harvested through the production status entry, so a
    /// stale command there fails this test.
    #[test]
    fn missing_data_dir_next_names_a_real_command() {
        let valid: Vec<String> = crate::installed_command_handlers(stub, stub)
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(["version".to_owned(), "batch".to_owned()])
            .collect();
        let context = GlobalContext {
            data_dir: std::path::PathBuf::from("/definitely/not/a/wefton/data/dir"),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let argv = vec!["status".to_owned()];
        let mut out = Vec::new();
        win_status_full(&argv, &context, &mut out).expect("status reports");
        let text = String::from_utf8(out).expect("utf8 report");
        assert!(text.contains("data_dir_missing"), "{text}");
        let next = text
            .split("\"next\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("next field");
        let word = next
            .strip_prefix("wefton ")
            .and_then(|rest| rest.split_whitespace().next())
            .expect("wefton command");
        assert!(
            valid.iter().any(|v| v == word),
            "status next names unknown command `{next}` (valid: {valid:?})"
        );
    }

    fn setup_words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn windows_context(data_dir: std::path::PathBuf) -> GlobalContext {
        GlobalContext {
            data_dir,
            data_source: "flag".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: true,
            platform: "windows".into(),
        }
    }

    /// The Linux sign-in flags are refused on Windows with one bilingual line that names the
    /// Windows sign-in, before anything is created, with or without a runtime to admit.
    #[test]
    fn setup_refuses_linux_sign_in_flags_and_names_the_windows_sign_in() {
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let binary = base.path().join("fixture-codex.exe");
        std::fs::write(&binary, b"fixture").unwrap();
        let login = base.path().join("login");
        let admit = [
            "setup",
            "--machine",
            "--confirm",
            "--runtime",
            "openai.codex",
            "--runtime-binary",
            binary.to_str().unwrap(),
        ];
        let login_dir = login.to_str().unwrap();
        for (prefix, flags) in [
            (
                &admit[..],
                vec!["--login-volume", login_dir, "--login-file", "auth.json"],
            ),
            (&admit[..], vec!["--login-not-before=0"]),
            (&admit[..2], vec!["--login-file=auth.json"]),
            (
                &admit[..2],
                vec!["--login-volume", login_dir, "--login-not-before", "0"],
            ),
        ] {
            let argv = setup_words(&[prefix, &flags[..]].concat());
            let mut out = Vec::new();
            let refused = setup_check(&argv, &windows_context(data.clone()), &mut out)
                .err()
                .unwrap_or_else(|| panic!("{argv:?} must be refused"));
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{argv:?}");
            for needle in ["--login-volume", "`wefton login codex`", "在 Windows 上"] {
                assert!(
                    refused.message.contains(needle),
                    "{needle}: {}",
                    refused.message
                );
            }
            assert!(!refused.message.contains('\n'), "{}", refused.message);
            assert!(refused.details.is_empty(), "no internal id: {refused:?}");
            assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
            assert!(!data.exists(), "{argv:?} created the data directory");
        }
        for unrelated in [
            &["setup", "--login-volumes"][..],
            &["setup", "--json", "--runtime", "--login-file"][..],
        ] {
            assert_eq!(
                has_linux_login_flag(&setup_words(unrelated)),
                unrelated.contains(&"--login-file"),
                "{unrelated:?}"
            );
        }
    }

    /// Admission on a data folder plain setup has not prepared names that command and the
    /// folder in one bilingual line; it no longer fails in the credential store, and it
    /// creates nothing.
    #[test]
    fn setup_admission_on_a_missing_data_dir_names_plain_setup() {
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("absent").join("data");
        let binary = base.path().join("fixture-codex.exe");
        std::fs::write(&binary, b"fixture").unwrap();
        let list = base.path().join("runtime-list.json");
        std::fs::write(&list, b"{}").unwrap();
        let argv = setup_words(&[
            "setup",
            "--machine",
            "--runtime",
            "openai.codex",
            "--runtime-binary",
            binary.to_str().unwrap(),
            "--runtime-list-file",
            list.to_str().unwrap(),
            "--actor",
            "human:test",
        ]);
        let mut out = Vec::new();
        let refused = setup_check(&argv, &windows_context(data.clone()), &mut out)
            .expect_err("admission on a missing data folder is refused");
        let shown = data.display().to_string();
        for needle in [
            shown.as_str(),
            "is not set up yet",
            "`wefton setup --data-dir",
            "尚未設定",
        ] {
            assert!(
                refused.message.contains(needle),
                "{needle}: {}",
                refused.message
            );
        }
        assert!(
            !refused.message.contains("credential store"),
            "{}",
            refused.message
        );
        assert!(refused.details.is_empty(), "no internal id: {refused:?}");
        assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
        assert!(!base.path().join("absent").exists(), "nothing is created");
        let relative = setup_check(
            &argv,
            &windows_context(std::path::PathBuf::from("relative-data")),
            &mut Vec::new(),
        )
        .expect_err("a relative data folder is refused");
        assert!(
            relative.message.contains("absolute path") && relative.message.contains("絕對路徑"),
            "{}",
            relative.message
        );
    }

    /// `status --human` for a data directory that does not exist says so, names the
    /// directory and the next step, instead of printing unknown and null figures.
    #[test]
    fn human_status_of_a_missing_data_dir_names_it_and_the_next_step() {
        let missing = std::env::temp_dir().join("wefton-status-human-missing-data-dir");
        let context = GlobalContext {
            data_dir: missing.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "win32".into(),
        };
        let argv = vec!["status".to_owned(), "--human".to_owned()];
        let mut out = Vec::new();
        win_status_full(&argv, &context, &mut out).expect("status reports");
        let text = String::from_utf8(out).expect("utf8 report");
        let (head, sandbox) = text.rsplit_once("Sandbox / 沙盒: ").expect("sandbox line");
        assert_eq!(
            head,
            format!(
                "Data directory / 資料目錄: {} (missing / 不存在)\nNext step / 下一步: wefton setup --data-dir {}\n",
                missing.display(),
                wefton_foundation::next_command::quote(&missing.to_string_lossy())
            )
        );
        assert!(
            sandbox.starts_with("restricted-token, network enforcement / 網路管控: none;"),
            "{sandbox}"
        );
        assert_eq!(sandbox.lines().count(), 1, "{sandbox}");
    }

    /// `status --json` carries the sandbox mode, `network_enforcement: none` in the base
    /// mode and whether the process-container mode is available, with its reason.
    #[test]
    fn status_json_names_the_sandbox_mode_and_process_container_availability() {
        let context = GlobalContext {
            data_dir: std::env::temp_dir().join("wefton-status-sandbox-missing-data-dir"),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "win32".into(),
        };
        let mut out = Vec::new();
        win_status_full(&["status".to_owned()], &context, &mut out).expect("status reports");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("one JSON object");
        let sandbox = &value["sandbox"];
        assert_eq!(sandbox["mode"], "restricted-token", "{value}");
        assert_eq!(sandbox["network_enforcement"], "none", "{value}");
        let container = &sandbox["processContainer"];
        assert_eq!(container["available"], false, "{value}");
        let reason = container["reason"].as_str().expect("reason");
        let expected = match crate::sandbox_probe_command::checked_os(
            wefton_isolation_backends::mxc_mode::OsBuild::parse(
                container["os"].as_str().unwrap_or(""),
            ),
        ) {
            Err(error) => match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.clone(),
                _ => panic!("refusal without reason"),
            },
            // Above the floor with no data directory there is no record.
            Ok(_) => "mode_probe_missing".to_owned(),
        };
        assert_eq!(reason, expected, "{value}");
        assert!(
            container["message_zh_tw"]
                .as_str()
                .is_some_and(|t| !t.is_empty())
        );
    }
}

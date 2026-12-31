use std::io::Write;
#[cfg(target_os = "linux")]
use std::sync::Arc;
use wefton_cli::cli_output::ExitCode;
#[cfg(target_os = "linux")]
use wefton_cli::compose::{ServiceSet, close_service_set};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(target_os = "linux")]
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, LeaseOptions,
};

pub(crate) fn failure(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(crate) fn io_failure(error: std::io::Error) -> WeftonError {
    failure(ErrorCode::IoError, &error.to_string(), "io_error")
}

#[cfg(target_os = "linux")]
pub(crate) fn scoped(
    args: &[String],
    context: &GlobalContext,
) -> Result<(Option<String>, GlobalContext), WeftonError> {
    let flag = crate::context_defaults::last_flag(args, "--project");
    let project = crate::context_defaults::project_or_tie(flag, context)?;
    let mut scoped = context.clone();
    scoped.project.clone_from(&project);
    Ok((project, scoped))
}

#[cfg(target_os = "linux")]
fn closing_deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "installed-command".into(),
        phase: "close".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}

#[cfg(target_os = "linux")]
fn verify_bootstrap_directory(
    boundary: &dyn FilesystemBoundary,
    relative: &std::path::Path,
    identity: wefton_state_ports::filesystem::EntryIdentity,
) -> Result<(), WeftonError> {
    if identity.kind != EntryKind::Directory {
        return Err(failure(
            ErrorCode::Forbidden,
            "bootstrap path is not a directory",
            "EUNSAFE",
        ));
    }
    let pinned = boundary.lease(
        relative,
        &LeaseOptions {
            allow_missing: false,
            directory: true,
        },
    )?;
    pinned.check()?;
    pinned.close()
}

#[cfg(target_os = "linux")]
fn is_bootstrap_race(error: &WeftonError) -> bool {
    if error.code == ErrorCode::Conflict {
        return true;
    }
    error.code == ErrorCode::Forbidden
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "EUNSAFE")
}

#[cfg(target_os = "linux")]
fn ensure_directory(
    boundary: &dyn FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<(), WeftonError> {
    // Concurrent CLIs race bootstrap creation: the leaf can appear between
    // stat and create (Conflict) or inside stat itself (EUNSAFE). Each
    // attempt re-reads and re-verifies, so retry a few times and fail closed
    // on a persistent problem.
    for _ in 0..10 {
        match ensure_directory_once(boundary, relative) {
            Ok(()) => return Ok(()),
            Err(error) if is_bootstrap_race(&error) => continue,
            Err(error) => return Err(error),
        }
    }
    ensure_directory_once(boundary, relative)
}

#[cfg(target_os = "linux")]
fn ensure_directory_once(
    boundary: &dyn FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<(), WeftonError> {
    match boundary.stat(relative)? {
        Some(identity) => verify_bootstrap_directory(boundary, relative, identity),
        None => match boundary.create_private_directory(relative) {
            Ok(owned) => {
                if owned.identity().kind != EntryKind::Directory {
                    return Err(failure(
                        ErrorCode::Forbidden,
                        "bootstrap path is not a directory",
                        "EUNSAFE",
                    ));
                }
                Ok(())
            }
            // A concurrent CLI won the create race: re-read and verify the
            // winner's directory instead of failing the whole command.
            Err(error) if error.code == ErrorCode::Conflict => match boundary.stat(relative)? {
                Some(identity) => verify_bootstrap_directory(boundary, relative, identity),
                None => Err(error),
            },
            Err(error) => Err(error),
        },
    }
}

#[cfg(target_os = "linux")]
pub fn ensure_bootstrap_directories(
    set: &ServiceSet,
    project: Option<&str>,
) -> Result<(), WeftonError> {
    let (state, _) = inputs_of(set)?;
    let filesystem = state.state.filesystem();
    let root = filesystem.bound_data_root()?;
    let pinned = filesystem.checked_path(&root, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let identity = pinned
        .identity()
        .ok_or_else(|| failure(ErrorCode::NotFound, "data directory disappeared", "EUNSAFE"))?;
    if identity.kind != EntryKind::Directory {
        return Err(failure(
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
        ensure_directory(boundary.as_ref(), std::path::Path::new("locks"))?;
        ensure_directory(boundary.as_ref(), std::path::Path::new("budget"))?;
        if let Some(id) = project
            && wefton_foundation::core_ids::validate_id(id).is_ok()
        {
            ensure_directory(boundary.as_ref(), std::path::Path::new("projects"))?;
            let project = format!("projects/{id}");
            ensure_directory(boundary.as_ref(), std::path::Path::new(&project))?;
            ensure_directory(
                boundary.as_ref(),
                std::path::Path::new(&format!("{project}/locks")),
            )?;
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

/// Test builds only: the measurement file no release build names.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn m15_count_path() -> Option<String> {
    std::env::var("WEFTON_OPT_M15_COUNT")
        .ok()
        .filter(|path| !path.is_empty())
}

/// Release builds never count into a file.
#[cfg(all(target_os = "linux", not(feature = "test-runtime")))]
fn m15_count_path() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn record_m15_count(line: &str) {
    let Some(path) = m15_count_path() else {
        return;
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return;
    };
    if !meta.is_file() || meta.len() > 1_048_576 {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn with_services<T>(
    context: &GlobalContext,
    project: Option<&str>,
    body: impl FnOnce(&ServiceSet, &Arc<ServiceHandles>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    with_services_inner(
        context,
        project,
        true,
        || Ok(crate::n01_service_factories()),
        body,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn with_services_no_bootstrap<T>(
    context: &GlobalContext,
    project: Option<&str>,
    body: impl FnOnce(&ServiceSet, &Arc<ServiceHandles>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    with_services_inner(
        context,
        project,
        false,
        || Ok(crate::n01_service_factories()),
        body,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn with_services_inner<T>(
    context: &GlobalContext,
    project: Option<&str>,
    bootstrap: bool,
    factories: impl FnOnce() -> Result<wefton_cli::compose::ServiceFactories, WeftonError>,
    body: impl FnOnce(&ServiceSet, &Arc<ServiceHandles>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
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
    let factories = factories()?;
    let mut set =
        wefton_cli::compose::compose(&factories, context, None).map_err(|failure| failure.cause)?;
    #[cfg(feature = "test-runtime")]
    crate::test_seams::count_composition();

    #[cfg(target_os = "linux")]
    record_m15_count("full 12 state+execution+10ctors");
    let handles = set.handles();
    // Hang the automatic start on the store commit: from here on, any
    // commit in this composition that queues runner-visible work notes
    // its project in this composition's own recorder, once, behind the
    // store port. No producer keeps a recorder call.
    if let Ok((state, _)) = inputs_of(&set)
        && let Ok(recorder) = wefton_feature_ports::compose::queue_recorder(&handles)
    {
        state
            .state
            .set_wake_note(Some(std::sync::Arc::new(move |project: &str| {
                recorder.note_queued_work(project);
            })));
    }
    let result = if bootstrap {
        ensure_bootstrap_directories(&set, project).and_then(|_| body(&set, &handles))
    } else {
        body(&set, &handles)
    };
    // The single exit: commits during `body` noted their projects in this
    // composition's own queue recorder. Drain it and start the runner once
    // per noted project, whether `body` succeeded or failed after its
    // commit. This runs before the close because the ensure serves from
    // this live composition; it never fails and never changes `result`.
    drain_runner_queue(&set, &handles, context);
    let closed = close_service_set(&mut set, &closing_deadline());
    match (result, closed) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) | (Err(error), _) => Err(error),
    }
}

/// Drain one composition's queue recorder and ensure the runner once per
/// noted project, with that composition's own services. Every CLI command,
/// every stdio-server command, and every in-process turn end passes
/// through here, so no producer list is needed and none can be missed.
#[cfg(target_os = "linux")]
pub(crate) fn drain_runner_queue(
    set: &ServiceSet,
    handles: &Arc<ServiceHandles>,
    context: &GlobalContext,
) {
    let actor = context
        .actor
        .clone()
        .unwrap_or_else(|| "human:runner".to_string());
    for project in wefton_feature_ports::compose::take_queued_projects(handles) {
        crate::runner_ensure::ensure_runner_after_queue(set, handles, context, &project, &actor);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn inputs_of(
    set: &ServiceSet,
) -> Result<
    (
        &wefton_state_ports::compose::StateInputs,
        &wefton_execution_ports::compose::ExecutionInputs,
    ),
    WeftonError,
> {
    match (set.state_inputs(), set.execution_inputs()) {
        (Some(state), Some(execution)) => Ok((state, execution)),
        _ => Err(failure(
            ErrorCode::IntegrityFailure,
            "the composed set holds no inputs",
            "inputs_absent",
        )),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "n01_session_command/windows_scope.rs"]
mod windows_scope;

/// Parse argv for the MCP pre-check with the shared session parser, so
/// validation sees the same agent and project selectors dispatch runs
/// (repeated flags resolve last-wins in both). `None` means dispatch
/// owns the outcome: non-session argv, or input dispatch itself refuses
/// (the pre-check then skips and dispatch reports its own usage error).
pub(crate) fn parse_session_for_mcp(
    argv: &[String],
) -> Option<wefton_sessions::session_command::ParsedSessionCommand> {
    let (group, rest) = argv.split_first()?;
    if group != "session" {
        return None;
    }
    let stripped;
    let rest: &[String] = if cfg!(all(target_os = "linux", feature = "stall-zero-a")) {
        stripped = strip_dispatch_claim(rest)?;
        &stripped
    } else {
        rest
    };
    wefton_sessions::session_command::parse_session_command(rest).ok()
}

/// Remove a `--dispatch <id>` claim exactly like `dispatch_claim` in
/// `app_entry::n01_session` does before parsing, so the pre-check still
/// validates what the claim path runs. `None` means dispatch itself
/// refuses the selectors (a repeated or malformed claim).
fn strip_dispatch_claim(args: &[String]) -> Option<Vec<String>> {
    let mut stripped = Vec::with_capacity(args.len());
    let mut items = args.iter();
    let mut seen = false;
    while let Some(arg) = items.next() {
        if arg == "--dispatch" {
            if seen {
                return None;
            }
            seen = true;
            items
                .next()
                .filter(|id| !id.is_empty() && !id.starts_with("--"))?;
        } else {
            stripped.push(arg.clone());
        }
    }
    Some(stripped)
}

/// Collect the host outcome and record the seat's displayed turn count
/// after collection succeeds. The host has the authoritative message and
/// decides which conversation to open. The Windows scope check comes first.
pub(crate) fn collect_with_context_record(
    argv: &[String],
    context: &GlobalContext,
    state: &dyn wefton_state_ports::store::StatePorts,
    sessions: &dyn wefton_feature_ports::sessions::SessionService,
    handles: &ServiceHandles,
    before_collect: impl FnOnce() -> Result<(), WeftonError>,
) -> Result<(String, Vec<wefton_foundation::redact::RedactedEvent>), WeftonError> {
    let pending =
        crate::context_command::session_context_agent(argv, context.project.as_deref(), handles);
    before_collect()?;
    let labels = if let Some(wefton_sessions::session_command::ParsedSessionCommand::Run(opts)) =
        wefton_sessions::session_command::parse_session_command(&argv[1..]).ok()
        && let Some(project) = opts.project.as_deref().or(context.project.as_deref())
    {
        crate::app_entry::runtime_reporting::agent_labels(state, project, &opts.agent, true)?
    } else {
        serde_json::Value::Null
    };
    let (outcome, events) = crate::app_entry::n01_session::collect(argv, context, sessions)?;
    if let Some(pending) = pending {
        crate::context_command::record_session_context_turn(state, &pending)?;
    }
    let outcome = if labels["runtime_tier"] == "community" {
        crate::app_entry::runtime_reporting::annotate(outcome, labels)?
    } else {
        outcome
    };
    Ok((outcome, events))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn windows_once(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    windows_once_in(argv, context, out, None)
}

/// The data root's session scope, taken before a caller commits work that a
/// turn will run, so no other session can take it in between.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) struct HeldWindowsScope(windows_scope::LaunchScope);

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn hold_windows_scope(context: &GlobalContext) -> Result<HeldWindowsScope, WeftonError> {
    windows_scope::LaunchScope::acquire(&context.data_dir).map(HeldWindowsScope)
}

/// One turn, under `held` when the caller already holds the session scope.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn windows_once_in(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    held: Option<HeldWindowsScope>,
) -> Result<ExitCode, WeftonError> {
    use wefton_state_ports::filesystem::PinnedEntry as _;
    let _ = crate::win_check::windows_session_options(argv)?;
    let (project, context) = &crate::win_check::win_scoped(argv, context)?;
    let scope = match held {
        Some(HeldWindowsScope(scope)) => scope,
        None => windows_scope::LaunchScope::acquire(&context.data_dir)?,
    };
    let (outcome, events) =
        crate::win_check::win_with_services(context, project.as_deref(), |set, handles| {
            scope.check()?;
            let (state, execution) = crate::win_check::win_inputs_of(set)?;
            // A session opening shows the cached list may be stale: note
            // the event and look when due, as on session open elsewhere.
            crate::app_entry::list_look::note_and_look_when_due(
                state.state.as_ref(),
                &execution.http,
                &context.data_dir,
                execution.clock.now(),
            );
            // Fail fast on an invalid MCP config before the turn; the
            // resolved list is merged into the outcome after collect.
            let mcp_tools = match parse_session_for_mcp(argv) {
                Some(command) => {
                    crate::session_mcp::session_mcp_tools(&command, context, handles.as_ref())?
                }
                None => None,
            };
            let (outcome, events) = collect_with_context_record(
                argv,
                context,
                state.state.as_ref(),
                handles.as_ref(),
                handles.as_ref(),
                || {
                    let pin = wefton_host_state::fs_identity::checked_path(&state.data_dir, false)?;
                    pin.check()?;
                    if state.data_dir != context.data_dir
                        || pin.identity().as_ref() != Some(scope.identity())
                    {
                        return Err(failure(
                            ErrorCode::Conflict,
                            wefton_cli::ui_text::pick(
                                "the composed root does not match the locked root",
                                "組合的根目錄與鎖定的根目錄不符",
                            ),
                            "windows_session_scope_changed",
                        ));
                    }
                    Ok(())
                },
            )?;
            let outcome = crate::session_mcp::with_resolved_mcp_tools(outcome, mcp_tools);
            let note = parse_session_for_mcp(argv).and_then(|command| {
                crate::session_mcp::tool_server_note(&command, context, handles.as_ref())
            });
            let outcome = crate::session_mcp::with_tool_server_note(outcome, note);
            Ok((outcome, events))
        })?;
    scope.check()?;
    crate::app_entry::n01_session::write_outcome(out, &outcome, &events)
}

/// A session opening shows the cached list may be stale (revocations
/// must reach cached launches): note the event and look when due.
/// Best-effort: never fails the session.
#[cfg(target_os = "linux")]
fn session_open_look(
    argv: &[String],
    context: &GlobalContext,
    state: &dyn wefton_state_ports::store::StatePorts,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
) {
    if argv.get(1).map(String::as_str) != Some("run") {
        return;
    }
    crate::app_entry::list_look::note_and_look_when_due(
        state,
        &execution.http,
        &context.data_dir,
        execution.clock.now(),
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn session(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let (project, context) = &scoped(argv, context)?;
    let (outcome, events) = with_services(context, project.as_deref(), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        session_open_look(argv, context, state.state.as_ref(), execution);
        // Fail fast on an invalid MCP config before the turn; the
        // resolved list is merged into the outcome after collect.
        let mcp_tools = match parse_session_for_mcp(argv) {
            Some(command) => {
                crate::session_mcp::session_mcp_tools(&command, context, handles.as_ref())?
            }
            None => None,
        };
        if let Some(project) = project.as_deref().or(context.project.as_deref())
            && let Some(agent) = argv.windows(2).find(|pair| pair[0] == "--agent")
        {
            crate::app_entry::toolchain_notice::before_turn(
                state.state.as_ref(),
                handles.as_ref(),
                &context.data_dir,
                project,
                &agent[1],
            )?;
        }
        let (outcome, events) = collect_with_context_record(
            argv,
            context,
            state.state.as_ref(),
            handles.as_ref(),
            handles.as_ref(),
            || Ok(()),
        )?;
        let outcome = crate::session_mcp::with_resolved_mcp_tools(outcome, mcp_tools);
        let note = parse_session_for_mcp(argv).and_then(|command| {
            crate::session_mcp::tool_server_note(&command, context, handles.as_ref())
        });
        let outcome = crate::session_mcp::with_tool_server_note(outcome, note);
        Ok((outcome, events))
    })?;
    crate::app_entry::n01_session::write_outcome(out, &outcome, &events)
}

#[cfg(test)]
#[path = "context_explicit_tests.rs"]
mod context_explicit_tests;

#[cfg(test)]
#[path = "n01_session_context_tests.rs"]
pub(crate) mod context_record_tests;

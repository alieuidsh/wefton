//! ACCEPTANCE:
#![cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]

use std::collections::BTreeMap;
use std::time::Duration;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_0123456789abcdef0123456789abcdef";
const PROJECT_NAME: &str = "fixture-project";
const AGENT_NAME: &str = "worker";
const UNKNOWN_PROJECT: &str = "project_ffffffffffffffffffffffffffffffff";
const UNKNOWN_AGENT: &str = "agent_ffffffffffffffffffffffffffffffff";
const MCP_FILE: &str = "project-mcp-runtimes.json";
// A literal env value (not a ${NAME} placeholder) is refused at load,
// before any environment lookup, so this needs no ambient env.
const BAD_CONFIG: &str = r#"{"mcpServers": {
  "alpha": {"command": "node", "args": ["server.js"], "env": {"TOKEN": "literal-value"}, "tools": ["read"]}
}, "roles": {
  "worker": {"allow": ["alpha__read"], "env": ["TEST_CREDENTIAL"]}
}}"#;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn unused_handler(
    _: &[String],
    _: &GlobalContext,
    _: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    unreachable!("session run never reaches the backup/task/version handlers")
}

/// Seed the project (its repo points at the fixture config) and the
/// worker agent through the public compose path, then close the set.
/// Mirrors the harness seed on Linux and `win_prod_path` on Windows.
fn seed_project_and_agent(data: &std::path::Path, repo: &str, worktree: &std::path::Path) {
    #[cfg(target_os = "linux")]
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .expect("sandbox record");
    #[cfg(windows)]
    for dir in ["locks", "budget", "projects"] {
        std::fs::create_dir(data.join(dir)).expect("bootstrap dir");
    }
    let context = GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
    };
    let mut set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|failure| panic!("seed compose failed: {:?}", failure.cause));
    #[cfg(target_os = "linux")]
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, Some(PROJECT))
        .expect("seed bootstrap dirs");
    let state = set.state_inputs().expect("seed state inputs").state.clone();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([
                    ("name".into(), text(PROJECT_NAME)),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    ("repo".into(), text(repo)),
                ]),
            },
        )
        .expect("seed project");
    state
        .project_store(PROJECT)
        .expect("seed project store")
        .insert(
            "agents",
            &InsertRecord {
                id: AGENT.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("worker")),
                    ("name".into(), text(AGENT_NAME)),
                    ("status".into(), text("IDLE")),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ])),
                    ),
                    ("worktree".into(), text(&worktree.to_string_lossy())),
                ]),
            },
        )
        .expect("seed agent");
    wefton_cli::compose::close_service_set(
        &mut set,
        &wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    )
    .expect("seed close");
}

/// The session-entry proof runs the installed
/// `session run` exactly the way the binary dispatches it (`main.rs`:
/// `resolve_installed_context` plus `run_installed_command_with_handlers`
/// over `installed_command_handlers`), with a present-but-invalid MCP
/// config for the role. Reverting only the call-site lines in
/// `n01_session_command.rs` removes the refusal: the command proceeds
/// to the turn and this test goes red.
#[test]
fn session_run_refuses_invalid_mcp_config() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join("project-mcp-runtimes.json"), BAD_CONFIG)
        .expect("fixture config");
    let worktree = data.path().join("worker");
    std::fs::create_dir_all(worktree.join(".git")).expect("agent worktree");
    seed_project_and_agent(data.path(), &fixture.path().to_string_lossy(), &worktree);

    // The same argv shape the installed binary receives: the session
    // handler reads --project/--agent/--actor, the dispatch reads
    // --data-dir.
    let root = data.path().to_string_lossy().into_owned();
    let argv = [
        "session",
        "run",
        "--agent",
        AGENT,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
        "--data-dir",
        &root,
    ]
    .map(str::to_owned);
    let context = wefton::context_command::resolve_installed_context(&argv)
        .expect("installed context resolves");
    let handlers = wefton::installed_command_handlers(unused_handler, unused_handler);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        unused_handler,
        &handlers,
        &mut out,
        &mut err,
    );
    let failure = result.expect_err("invalid MCP config refuses the installed session run");
    assert_eq!(
        failure.cause.code,
        ErrorCode::InvalidInput,
        "{:?}",
        failure.cause
    );
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("server_mcp_env_must_be_name".into())),
        "{:?}",
        failure.cause
    );
    assert!(
        failure.cause.message.contains("variable names, not values")
            && failure.cause.message.contains("變數名稱"),
        "bilingual refusal: {:?}",
        failure.cause
    );
    assert!(out.is_empty(), "no outcome is written on refusal");
}

/// Run `task` on a worker thread and wait up to `deadline` for it. A
/// blocking regression (a fifo opened without O_NONBLOCK) surfaces as
/// `Err(())` instead of hanging the suite.
fn run_with_deadline<T: Send + 'static>(
    deadline: Duration,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ()> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(task());
    });
    rx.recv_timeout(deadline).map_err(|_| ())
}

/// What the R6 tests assert about one installed dispatch: plain data only,
/// so the dispatch itself can run on a worker thread under a deadline.
struct DispatchCapture {
    ok: bool,
    code: Option<ErrorCode>,
    reason: Option<String>,
    message: String,
    debug: String,
    out: Vec<u8>,
    err: Vec<u8>,
}

/// Run the installed `session run` exactly the way the binary dispatches it
/// (same context resolution, handlers and argv shape as
/// `session_run_refuses_invalid_mcp_config`) and capture the outcome,
/// with selectable `--agent`/`--project` values; `None` omits the flag
/// (so the run must infer the project, or fail the lookup, exactly like
/// a user invocation without it).
fn installed_session_capture_for(
    data_dir: std::path::PathBuf,
    agent: Option<&'static str>,
    project: Option<&'static str>,
) -> DispatchCapture {
    let mut words: Vec<&str> = Vec::new();
    if let Some(agent) = agent {
        words.extend(["--agent", agent]);
    }
    installed_session_capture_with_words(data_dir, &words, project)
}

/// Same installed dispatch, but the agent selector is raw argv words, so
/// repeated or empty selector forms the fixed helper cannot express run
/// exactly like a user invocation with them.
fn installed_session_capture_with_words(
    data_dir: std::path::PathBuf,
    agent_words: &[&str],
    project: Option<&'static str>,
) -> DispatchCapture {
    let root = data_dir.to_string_lossy().into_owned();
    let mut argv = vec!["session".to_string(), "run".to_string()];
    argv.extend(agent_words.iter().map(|word| (*word).to_owned()));
    if let Some(project) = project {
        argv.push("--project".to_string());
        argv.push(project.to_string());
    }
    argv.extend(
        [
            "--actor",
            "human:test",
            "--once",
            "--data-dir",
            root.as_str(),
        ]
        .map(str::to_owned),
    );
    let context = wefton::context_command::resolve_installed_context(&argv)
        .expect("installed context resolves");
    let handlers = wefton::installed_command_handlers(unused_handler, unused_handler);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        unused_handler,
        &handlers,
        &mut out,
        &mut err,
    );
    match result {
        Ok(exit) => DispatchCapture {
            ok: true,
            code: None,
            reason: None,
            message: format!("{exit:?}"),
            debug: format!("{exit:?}"),
            out,
            err,
        },
        Err(failure) => DispatchCapture {
            ok: false,
            code: Some(failure.cause.code),
            reason: match failure.cause.details.get("reason") {
                Some(JsonValue::String(reason)) => Some(reason.clone()),
                _ => None,
            },
            message: failure.cause.message.clone(),
            debug: format!("{:?} cleanup={:?}", failure.cause, failure.cleanup_error),
            out,
            err,
        },
    }
}

fn dispatch_under_deadline(data: &tempfile::TempDir) -> DispatchCapture {
    dispatch_for_under_deadline(data, Some(AGENT), Some(PROJECT))
}

fn dispatch_for_under_deadline(
    data: &tempfile::TempDir,
    agent: Option<&'static str>,
    project: Option<&'static str>,
) -> DispatchCapture {
    let data_dir = data.path().to_path_buf();
    run_with_deadline(Duration::from_secs(120), move || {
        installed_session_capture_for(data_dir, agent, project)
    })
    .expect("installed session run finishes before its deadline")
}

fn dispatch_with_agent_words_under_deadline(
    data: &tempfile::TempDir,
    agent_words: &[&'static str],
    project: Option<&'static str>,
) -> DispatchCapture {
    let data_dir = data.path().to_path_buf();
    let agent_words = agent_words.to_vec();
    run_with_deadline(Duration::from_secs(120), move || {
        installed_session_capture_with_words(data_dir, &agent_words, project)
    })
    .expect("installed session run finishes before its deadline")
}

/// The installed context also reads `WEFTON_PROJECT*` from the ambient
/// environment; a no-`--project` dispatch only exercises inference when
/// those are unset. Fail loudly instead of testing selection by
/// accident.
fn assert_no_ambient_project() {
    for key in ["WEFTON_PROJECT", "WEFTON_PROJECT_ID"] {
        assert!(
            std::env::var(key).ok().is_none_or(|value| value.is_empty()),
            "ambient {key} would select a project behind the test's back"
        );
    }
}

fn seed_fixture(data: &tempfile::TempDir, fixture: &tempfile::TempDir) {
    let worktree = data.path().join("worker");
    std::fs::create_dir_all(worktree.join(".git")).expect("agent worktree");
    seed_project_and_agent(data.path(), &fixture.path().to_string_lossy(), &worktree);
}

/// A config path that exists but is not a regular file (here
/// a directory) refuses the installed run with the MCP reason before the
/// turn. Treating it as absent would continue into collect and fail with a
/// misleading non-MCP error instead. Reverting only the call-site lines in
/// `n01_session_command.rs` removes the refusal and this test goes red.
#[test]
fn session_run_refuses_directory_mcp_config() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::create_dir(fixture.path().join(MCP_FILE)).expect("directory config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_under_deadline(&data);
    assert!(
        !capture.ok,
        "directory MCP config refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_config_invalid"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("not a regular file") && capture.message.contains("不是常規檔案"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
    assert!(capture.err.is_empty(), "no stderr is written on refusal");
}

/// The same refusal when the config path is a fifo. Opening
/// a fifo without O_NONBLOCK would block forever waiting for a writer; the
/// bounded open refuses the handle instead, and the deadline turns any
/// blocking regression into a failure rather than a hung suite.
#[cfg(target_os = "linux")]
#[test]
fn session_run_refuses_fifo_mcp_config() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    let status = std::process::Command::new("mkfifo")
        .arg(fixture.path().join(MCP_FILE))
        .status()
        .expect("mkfifo fixture");
    assert!(status.success(), "mkfifo fixture: {status}");
    seed_fixture(&data, &fixture);

    let capture = dispatch_under_deadline(&data);
    assert!(
        !capture.ok,
        "fifo MCP config refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_config_invalid"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("not a regular file") && capture.message.contains("不是常規檔案"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
    assert!(capture.err.is_empty(), "no stderr is written on refusal");
}

/// A credential-bearing server URL refuses the installed run
/// before the turn, and the synthetic token never reaches the session JSON
/// or either output stream.
#[test]
fn session_run_refuses_credential_url_mcp_config() {
    const TOKEN: &str = "synthetic-token-2001";
    let config = format!(
        r#"{{"mcpServers": {{"alpha": {{"url": "https://mcp.example.test/rpc?token={TOKEN}&mode=fast", "tools": ["read"]}}}}, "roles": {{"worker": {{"allow": ["alpha__read"], "env": []}}}}}}"#
    );
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), config).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_under_deadline(&data);
    assert!(
        !capture.ok,
        "credential URL refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_url_secret_refused"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("must not contain credentials")
            && capture.message.contains("不得包含憑證"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
    assert!(capture.err.is_empty(), "no stderr is written on refusal");
    assert!(
        !capture.debug.contains(TOKEN),
        "the token never reaches the failure output"
    );
    assert!(
        !String::from_utf8_lossy(&capture.out).contains(TOKEN)
            && !String::from_utf8_lossy(&capture.err).contains(TOKEN),
        "the token never reaches stdout/stderr"
    );
}

/// The deadline machinery the R6 dispatch tests rely on: values pass
/// through, and a task that outlives its deadline reports a timeout.
#[test]
fn run_deadline_passes_values_and_fires_on_timeout() {
    assert_eq!(run_with_deadline(Duration::from_secs(30), || 7), Ok(7));
    assert_eq!(
        run_with_deadline(Duration::from_millis(200), || {
            std::thread::sleep(Duration::from_secs(5));
            7
        }),
        Err(())
    );
}

/// A credential-bearing parameter name in encoded
/// form (`%74oken`) refuses the installed run before the turn, exactly
/// like the plain `token` name, and the synthetic token never reaches
/// the session JSON or either output stream.
#[test]
fn session_run_refuses_encoded_credential_url_mcp_config() {
    const TOKEN: &str = "synthetic-token-2002";
    let config = format!(
        r#"{{"mcpServers": {{"alpha": {{"url": "https://mcp.example.test/rpc?%74oken={TOKEN}&mode=fast", "tools": ["read"]}}}}, "roles": {{"worker": {{"allow": ["alpha__read"], "env": []}}}}}}"#
    );
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), config).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_under_deadline(&data);
    assert!(
        !capture.ok,
        "encoded credential name refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_url_secret_refused"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("must not contain credentials")
            && capture.message.contains("不得包含憑證"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
    assert!(capture.err.is_empty(), "no stderr is written on refusal");
    assert!(
        !capture.debug.contains(TOKEN),
        "the token never reaches the failure output"
    );
    assert!(
        !String::from_utf8_lossy(&capture.out).contains(TOKEN)
            && !String::from_utf8_lossy(&capture.err).contains(TOKEN),
        "the token never reaches stdout/stderr"
    );
}

/// `--agent` given by name still runs MCP validation:
/// the invalid config refuses with the MCP reason instead of falling
/// through to the turn. Reverting only the call-site lines in
/// `n01_session_command.rs` removes the refusal and this test goes red
/// (the run then fails with a non-MCP error instead).
#[test]
fn session_run_refuses_invalid_mcp_config_by_agent_name() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_for_under_deadline(&data, Some(AGENT_NAME), Some(PROJECT));
    assert!(
        !capture.ok,
        "invalid MCP config refuses the agent-name run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_env_must_be_name"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("variable names, not values")
            && capture.message.contains("變數名稱"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

/// `--project` given by name still runs MCP
/// validation. Same red shape as the agent-name test above.
#[test]
fn session_run_refuses_invalid_mcp_config_by_project_name() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_for_under_deadline(&data, Some(AGENT), Some(PROJECT_NAME));
    assert!(
        !capture.ok,
        "invalid MCP config refuses the project-name run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_env_must_be_name"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("variable names, not values")
            && capture.message.contains("變數名稱"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

/// With no `--project` flag the run infers the
/// agent's project and still runs MCP validation. Same red shape as the
/// agent-name test above.
#[test]
fn session_run_refuses_invalid_mcp_config_with_inferred_project() {
    assert_no_ambient_project();
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_for_under_deadline(&data, Some(AGENT), None);
    assert!(
        !capture.ok,
        "invalid MCP config refuses the inferred-project run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_env_must_be_name"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("variable names, not values")
            && capture.message.contains("變數名稱"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

/// A failing agent lookup refuses the start before
/// the turn. The error is the agent service's own, propagated unchanged
/// (the host reports this same failure the same way when the check is
/// reverted, so this test locks the fail-closed behavior while the (b)
/// tests above prove the change).
#[test]
fn session_run_refuses_unknown_agent_lookup() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_for_under_deadline(&data, Some(UNKNOWN_AGENT), Some(PROJECT));
    assert!(
        !capture.ok,
        "unknown agent refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(capture.code, Some(ErrorCode::NotFound), "{}", capture.debug);
    assert!(
        capture.message.contains("agent not found"),
        "agent lookup failure: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

/// A repeated `--agent` selector validates exactly what
/// dispatch runs (last wins): `--agent= --agent worker` with an invalid
/// config refuses with the MCP reason before the turn. The old
/// first-selector scan skipped validation on the empty first value while
/// dispatch ran `worker`, reaching a non-MCP failure instead. Reverting
/// only the call-site lines in `n01_session_command.rs` removes the
/// refusal and this test goes red the same way.
#[test]
fn session_run_refuses_invalid_mcp_config_with_repeated_agent_selector() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_with_agent_words_under_deadline(
        &data,
        &["--agent=", "--agent", AGENT_NAME],
        Some(PROJECT),
    );
    assert!(
        !capture.ok,
        "invalid MCP config refuses the repeated-selector run: {}",
        capture.debug
    );
    assert_eq!(
        capture.code,
        Some(ErrorCode::InvalidInput),
        "{}",
        capture.debug
    );
    assert_eq!(
        capture.reason.as_deref(),
        Some("server_mcp_env_must_be_name"),
        "{}",
        capture.debug
    );
    assert!(
        capture.message.contains("variable names, not values")
            && capture.message.contains("變數名稱"),
        "bilingual refusal: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

/// A failing project lookup refuses the start before
/// the turn, with the host's byte-identical identity error (also pinned
/// by `golden/session/run.json`). Same lock-vs-proof note as the
/// unknown-agent test above.
#[test]
fn session_run_refuses_unknown_project_lookup() {
    let data = tempfile::tempdir().expect("data dir");
    let fixture = tempfile::tempdir().expect("fixture project dir");
    std::fs::write(fixture.path().join(MCP_FILE), BAD_CONFIG).expect("fixture config");
    seed_fixture(&data, &fixture);

    let capture = dispatch_for_under_deadline(&data, Some(AGENT), Some(UNKNOWN_PROJECT));
    assert!(
        !capture.ok,
        "unknown project refuses the installed session run: {}",
        capture.debug
    );
    assert_eq!(capture.code, Some(ErrorCode::NotFound), "{}", capture.debug);
    assert_eq!(
        capture.reason.as_deref(),
        Some("project_not_found"),
        "{}",
        capture.debug
    );
    assert!(
        capture
            .message
            .contains("session run identity cannot be resolved"),
        "host-identical identity failure: {}",
        capture.debug
    );
    assert!(capture.out.is_empty(), "no outcome is written on refusal");
}

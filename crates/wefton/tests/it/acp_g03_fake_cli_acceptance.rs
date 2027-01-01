//! ACCEPTANCE:
#![cfg(feature = "test-runtime")]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_contracts::turn_contract::{
    CancellationReason, CancellationRequest, TurnDeadline, TurnEventKind, TurnRequest, TurnStatus,
    default_turn_timeouts,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::redact::held_value_registry;
use wefton_process::tree_supervision::native_tree_supervisor;
use wefton_transports::acp_driver::{
    AcpSessionConfig, AcpTransport, ModelVia, open_acp_transport, steer_acceptance_window_ms,
};

fn fake_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton-fake-acp"))
}

#[cfg(target_os = "linux")]
#[test]
fn acp_g03_writes_change_commits_the_word_in_the_session_directory() {
    use crate::harness::ext::run_command_timeout;
    use serde_json::json;
    use std::process::Command;

    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("session repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = run_command_timeout(
            Command::new("git").args(args).current_dir(&repo),
            Duration::from_secs(15),
        )
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("README.md"), "original\n").unwrap();
    let new = json!({"jsonrpc":"2.0", "id":1, "method":"session/new", "params":{"cwd":repo}});
    let prompt = json!({"jsonrpc":"2.0", "id":2, "method":"session/prompt",
        "params":{"prompt":[{"type":"text","text":"add rehearsal-word-abc123 please"}]}});
    std::fs::write(root.path().join("frames"), format!("{new}\n{prompt}\n")).unwrap();
    let output = run_command_timeout(
        Command::new("sh")
            .args(["-c", r#"exec "$1" writes_change < frames"#, "sh"])
            .arg(fake_bin())
            .current_dir(root.path()),
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("committed rehearsal-word-abc123"),
        "{output:?}"
    );
    assert_eq!(
        git(&["show", "HEAD:README.md"]),
        b"original\nhello rehearsal-word-abc123\n"
    );
}

fn bound(millis: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(millis),
        cleanup_budget: Duration::from_secs(3),
    }
}

struct Fixture {
    _graph: ServiceGraph,
    adapter: AcpTransport,
    pid_file: PathBuf,
    cancel_ref: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pid_file);
    }
}

fn fixture(name: &str, argv: Vec<String>, scenario_env: Option<&str>) -> Fixture {
    assert!(
        fake_bin().is_file(),
        "fake ACP bin missing at {:?}",
        fake_bin()
    );
    let graph = service_graph(1).expect("service graph builds");
    let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
    let pid_file =
        std::env::temp_dir().join(format!("wefton-fake-acp-{name}-{}.pid", std::process::id()));
    let _ = std::fs::remove_file(&pid_file);
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    let mut env_from: BTreeMap<String, String> = BTreeMap::new();
    parent.insert(
        "FAKE_ACP_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    env_from.insert("FAKE_ACP_PID_FILE".into(), "FAKE_ACP_PID_FILE".into());
    if let Some(scenario) = scenario_env {
        parent.insert("WEFTON_FAKE_ACP_SCENARIO".into(), scenario.into());
        env_from.insert(
            "FAKE_ACP_SCENARIO".into(),
            "WEFTON_FAKE_ACP_SCENARIO".into(),
        );
    }
    let cancel_ref = format!("acp-g03-{name}");
    let process: Arc<dyn ProcessPort> = native_tree_supervisor(false)
        .with_launch_cancellation(
            &cancel_ref,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("production process accepts a cancellation binding");
    let config = AcpSessionConfig {
        command: fake_bin().to_string_lossy().into_owned(),
        argv,
        cwd: std::env::temp_dir(),
        env_from,
        env_literals: std::collections::BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots: Vec::new(),
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    };
    let adapter = open_acp_transport(
        process,
        parent,
        policy,
        Arc::new(held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .expect("ACP transport constructs");
    Fixture {
        _graph: graph,
        adapter,
        pid_file,
        cancel_ref,
    }
}

impl Fixture {
    fn open_request(&self, name: &str) -> RuntimeOpenRequest {
        RuntimeOpenRequest {
            account_login_ref: None,
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "project".into(),
                agent_id: "agent".into(),
                session_id: format!("session-{name}"),
                mode: RuntimeWriteAccess::Read,
            },
            runtime_id: "acp".into(),
            mode: "default".into(),
            plugin_version: "1".into(),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: std::env::temp_dir(),
            deadline: bound(15_000),
            cancellation_ref: self.cancel_ref.clone(),
            session_id: None,
            compact: false,
        }
    }
    fn pid(&self) -> u32 {
        let text = std::fs::read_to_string(&self.pid_file).expect("fake CLI wrote its pid file");
        text.trim().parse().expect("pid file holds a pid")
    }
}

fn turn_request(id: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "fixture-message".into(),
        turn_id: "fixture-turn".into(),
        runtime_session_id: id.into(),
        context_policy: ContextPolicy::Fresh,
        text: "fixture".into(),
        prompt_member_ids: vec!["fixture-message".into()],
        timeouts: default_turn_timeouts(),
        deadline: bound(15_000),
        cancellation_ref: "acp-g03-cancel".into(),
    }
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    std::path::Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    type Dword = u32;
    type Bool = i32;
    unsafe extern "system" {
        fn OpenProcess(access: Dword, inherit: Bool, pid_: Dword) -> Handle;
        fn GetExitCodeProcess(process: Handle, code: *mut Dword) -> Bool;
        fn CloseHandle(handle: Handle) -> Bool;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
    const STILL_ACTIVE: Dword = 259;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: Dword = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_pid_gone(pid: u32) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if !pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("fake ACP pid {pid} still alive");
}

fn cancel_turn(fx: &Fixture, id: &str) {
    let request = turn_request(id);
    let (seen, receive) = std::sync::mpsc::channel::<()>();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let adapter = &fx.adapter;
        let worker = scope.spawn(move || {
            let result = adapter.send_turn(&request, &mut |event| {
                if matches!(
                    event.event,
                    TurnEventKind::Progress { .. } | TurnEventKind::ToolStart { .. }
                ) {
                    let _ = seen.send(());
                }
            });
            let _ = tx.send(result.map(|r| r.status));
        });
        receive
            .recv_timeout(Duration::from_secs(60))
            .expect("fake CLI turn becomes active");
        let interrupted = fx.adapter.interrupt(&CancellationRequest {
            caller: None,
            turn_id: "fixture-turn".into(),
            revision: 1,
            reason: CancellationReason {
                reason: "acp-g03".into(),
            },
            deadline: bound(5_000),
        });
        let interrupted = interrupted.expect("interrupt of an active fake turn succeeds");
        assert_eq!(interrupted.status, TurnStatus::Cancelled);
        let worker_status = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("send_turn worker finishes")
            .expect("send_turn returns a result");
        assert_eq!(worker_status, TurnStatus::Cancelled);
        worker.join().expect("send_turn thread joins");
    });
}

#[test]
fn acp_g03_fake_cli_ok_turn() {
    let fx = fixture("ok", vec!["ok".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("ok"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let mut events: Vec<TurnEventKind> = Vec::new();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |event| {
            events.push(event.event.clone())
        })
        .expect("ok turn completes");
    assert!(result.ok, "{result:?}");
    assert_eq!(result.status, TurnStatus::Completed);
    let reply = result.reply.as_deref().unwrap_or_default();
    assert!(reply.contains("fake-acp chunk one"), "{reply}");
    assert!(reply.contains("fake-acp chunk two"), "{reply}");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEventKind::ToolStart { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEventKind::ToolEnd { .. }))
            .count(),
        1
    );
    drop(fx);
    wait_pid_gone(pid);
}

#[cfg(target_os = "linux")]
#[test]
fn fake_acp_writes_change_commits_the_prompt_word_in_the_session_repo() {
    use crate::harness::git_repo;
    let repo = tempfile::tempdir().unwrap();
    git_repo::init_git_repo_with_commit(repo.path());
    let fx = fixture("writes-change", vec!["writes_change".into()], None);
    let mut request = fx.open_request("writes-change");
    request.cwd = repo.path().to_owned();
    let id = fx.adapter.open_runtime(&request).unwrap();
    let mut turn = turn_request(&id);
    turn.text = "Please add hello rehearsal-word-c0ffee to README.md".into();
    let result = fx.adapter.send_turn(&turn, &mut |_| {}).unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
        "hello rehearsal-word-c0ffee\n"
    );
    git_repo::git(
        repo.path(),
        &["diff", "--exit-code", "HEAD", "--", "README.md"],
    );
    git_repo::git(repo.path(), &["cat-file", "-e", "HEAD:README.md"]);
}

#[test]
fn acp_g03_fake_cli_not_acp_open_fails_no_residual() {
    let fx = fixture("not-acp", vec!["not_acp".into()], None);
    let opened = fx.adapter.open_runtime(&fx.open_request("not-acp"));
    assert!(opened.is_err(), "not_acp must fail to open: {opened:?}");
    let pid = fx.pid();
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_cancel() {
    let fx = fixture("cancel", vec!["cancel".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("cancel"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    cancel_turn(&fx, &id);
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_refused_answer_carries_its_refusals() {
    // The stand-in asks a write permission in a read-only turn, is
    // refused with selected+deny, and ends its turn with text anyway.
    // No phrase is guessed: the text is the answer, and the turn's
    // result carries the refusal as fields; the leader text is
    // rendered from them where it is shown.
    let fx = fixture("refused-abort", vec!["permission_abort".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("refused-abort"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("refused turn completes");
    assert!(result.ok, "a turn that answers after a refusal is ok");
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(
        result.reply.as_deref(),
        Some("Info: Operation cancelled by user")
    );
    assert_eq!(result.reason, None, "an answer needs no reason");
    assert_eq!(result.refusals.len(), 1, "the answer carries its refusal");
    assert_eq!(result.refusals[0].kind, "edit");
    assert_eq!(result.refusals[0].title, "Create");
    let shown = wefton_contracts::turn_contract::refusals_notice_sentence(
        wefton_contracts::turn_contract::TurnEndKind::Answered,
        &result.refusals,
        "p",
    )
    .expect("told");
    for needle in [
        "permission_refused",
        "refused 1 action",
        "edit",
        "Create",
        "answered despite the refusals",
    ] {
        assert!(shown.contains(needle), "{shown}");
    }
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_refused_empty_is_not_ok() {
    // Refused, and the turn ends with no text at all: failed with the
    // short reason, and the result's fields carry the refusal the
    // leader text names with the remedy.
    let fx = fixture("refused-empty", vec!["permission_abort_empty".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("refused-empty"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("refused turn completes");
    assert!(!result.ok, "a refused turn with no reply is not ok");
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.reason.as_deref(), Some("empty reply"));
    assert_eq!(result.refusals.len(), 1, "the failure carries its refusal");
    let shown = wefton_contracts::turn_contract::refusals_notice_sentence(
        wefton_contracts::turn_contract::TurnEndKind::Failed,
        &result.refusals,
        "p",
    )
    .expect("told");
    for needle in [
        "permission_refused",
        "edit",
        "Create",
        "did not answer",
        "--write",
        "another brief",
    ] {
        assert!(shown.contains(needle), "{shown}");
    }
    assert!(
        result.addressed_message_ids.is_empty(),
        "no reply is settled for the refused turn"
    );
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_refused_crash_still_tells_its_refusals() {
    // Refused, then the program dies before answering: the turn ends
    // in a transport error, and the error still tells the refusal as
    // structured fields for the leader text.
    let fx = fixture("refused-crash", vec!["permission_crash".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("refused-crash"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let error = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect_err("a crashed turn errors");
    let refusals =
        wefton_contracts::turn_contract::refusals_from_detail(error.details.get("refusals"));
    assert_eq!(refusals.len(), 1, "the error tells the refusal");
    assert_eq!(refusals[0].kind, "edit");
    assert_eq!(refusals[0].title, "Create");
    let shown = wefton_contracts::turn_contract::refusals_notice_sentence(
        wefton_contracts::turn_contract::TurnEndKind::TransportError,
        &refusals,
        "p",
    )
    .expect("told");
    assert!(shown.contains("permission_refused"), "{shown}");
    assert!(shown.contains("Create"), "{shown}");
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_cancelled_refused_turn_tells_its_refusals() {
    // Refused, then cancelled mid-turn: both the interrupt's result
    // and the turn's own cancelled result carry the refusal as
    // fields. The tool call arrives after the deny over the same
    // pipe, so the refusal has landed when the test interrupts.
    let fx = fixture("refused-hang", vec!["permission_hang".into()], None);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("refused-hang"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let request = turn_request(&id);
    let (seen, receive) = std::sync::mpsc::channel::<()>();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let adapter = &fx.adapter;
        let worker = scope.spawn(move || {
            let result = adapter.send_turn(&request, &mut |event| {
                if matches!(
                    event.event,
                    TurnEventKind::Progress { .. } | TurnEventKind::ToolStart { .. }
                ) {
                    let _ = seen.send(());
                }
            });
            let _ = tx.send(result);
        });
        receive
            .recv_timeout(Duration::from_secs(60))
            .expect("the refused turn becomes active");
        let interrupted = fx
            .adapter
            .interrupt(&CancellationRequest {
                caller: None,
                turn_id: "fixture-turn".into(),
                revision: 1,
                reason: CancellationReason {
                    reason: "acp-g03".into(),
                },
                deadline: bound(5_000),
            })
            .expect("interrupt of the refused turn succeeds");
        assert_eq!(interrupted.status, TurnStatus::Cancelled);
        assert_eq!(
            interrupted.refusals.len(),
            1,
            "the interrupt tells the refusal"
        );
        assert_eq!(interrupted.refusals[0].kind, "edit");
        assert_eq!(interrupted.refusals[0].title, "Create");
        let result = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("send_turn worker finishes")
            .expect("send_turn returns a result");
        assert_eq!(result.status, TurnStatus::Cancelled);
        assert_eq!(
            result.refusals.len(),
            1,
            "the cancelled turn tells its refusal"
        );
        assert_eq!(result.reason.as_deref(), Some("cancelled"));
        worker.join().expect("send_turn thread joins");
    });
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_failed_cancel_still_tells_its_refusals() {
    // Refused, then the program dies before answering,
    // and the cancel of the dead turn fails too: the interrupt errors,
    // and the error still tells the refusal as structured fields for
    // the leader text.
    let fx = fixture(
        "refused-crash-cancel-fails",
        vec!["permission_crash".into()],
        None,
    );
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("refused-crash-cancel-fails"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    let crashed = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect_err("a crashed turn errors");
    assert!(
        wefton_contracts::turn_contract::refusals_from_detail(crashed.details.get("refusals"))
            .len()
            == 1,
        "the crash tells the refusal"
    );
    let error = fx
        .adapter
        .interrupt(&CancellationRequest {
            caller: None,
            turn_id: "fixture-turn".into(),
            revision: 1,
            reason: CancellationReason {
                reason: "acp-g03".into(),
            },
            deadline: bound(5_000),
        })
        .expect_err("the cancel of the dead turn fails");
    let refusals =
        wefton_contracts::turn_contract::refusals_from_detail(error.details.get("refusals"));
    assert_eq!(refusals.len(), 1, "the failed cancel tells the refusal");
    assert_eq!(refusals[0].kind, "edit");
    assert_eq!(refusals[0].title, "Create");
    drop(fx);
    wait_pid_gone(pid);
}

#[test]
fn acp_g03_fake_cli_env_scenario_beats_argv() {
    let fx = fixture("env-cancel", vec!["--acp".into()], Some("cancel"));
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("env-cancel"))
        .expect("fake CLI opens");
    let pid = fx.pid();
    cancel_turn(&fx, &id);
    drop(fx);
    wait_pid_gone(pid);
}

//! ACCEPTANCE:
//!
//! `wefton session stop` reaches the production session coordinator on Linux:
//! a live session is stopped (process gone, run closed, audit written), an
//! absent session reports `no_running_session` with exit 0, and a non-human
//! actor is refused. Every test enters through the installed CLI dispatch
//! (`run_installed_command_with_handlers`, the same function `main` calls)
//! against a temp data dir with a stub session started through the production
//! launch path (`construct` + `run_host` with the scripted runtime).
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_d54c11ff0011223344556677889900aa";
const LEADER: &str = "agent_d54c11ff0011223344556677889900b1";
const WORKER: &str = "agent_d54c11ff0011223344556677889900c2";
const ACTOR: &str = "human:d54operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

fn version_handler(
    _: &[String],
    _: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn trigger() -> wefton_contracts::proto_envelope::EnvelopeInput {
    wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("start"))].into(),
        idempotency_key: "d54-harness-turn-1".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    }
}

fn start_stub_session(h: &harness::Prod) {
    h.seed_session_host(PROJECT, LEADER, WORKER);
    h.send(&trigger())
        .expect("production send queues the trigger");
    h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR))
        .expect("production run_host settles the stub turn");
}

fn run_cli(
    argv: &[String],
) -> Result<
    (
        wefton_cli::cli_output::ExitCode,
        String,
        String,
        GlobalContext,
    ),
    wefton_foundation::core_error::WeftonError,
> {
    let context = wefton::context_command::resolve_installed_context(argv)?;
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    )
    .map_err(|failure| failure.cause)?;
    Ok((
        exit,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
        context,
    ))
}

fn stdout_json_lines(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect()
}

fn write_running_row(h: &harness::Prod, run_id: &str, pid: u32, started_ms: Option<u64>) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(1);
    let mut fields = BTreeMap::from([
        ("project_id".to_string(), text(PROJECT)),
        ("agent_id".to_string(), text(WORKER)),
        (
            "pid".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
        ),
        ("message_id".to_string(), text("d54-live-msg")),
        ("run_id".to_string(), text(run_id)),
        (
            "started_ms".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        ),
        (
            "last_activity_ms".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        ),
        (
            "started_at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        ),
        (
            "last_activity_at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        ),
    ]);
    fields.insert(
        "process_started_at".into(),
        started_ms.map_or(JsonValue::Null, |ms| {
            JsonValue::Number(JsonNumber::Unsigned(ms))
        }),
    );
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{PROJECT}:{WORKER}"),
                fields,
            },
        )
        .expect("production store records the live session row");
}

fn write_running_run(h: &harness::Prod, run_id: &str) {
    use wefton_sessions::session_command::host_run_record::{OpenAction, RunIds, record_open};
    let ids = RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        run_id: run_id.into(),
        session_id: format!("{run_id}-session"),
        attempt_id: format!("{run_id}-attempt"),
        runtime_id: "openai.codex".into(),
        model: None,
        effort: None,
        task_ids: Vec::new(),
    };
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store");
    record_open(
        store,
        &ids,
        "2026-12-17T00:00:00.000Z",
        OpenAction::Open,
        None,
        Ok("runtime-live"),
    )
    .expect("production run record opens as running");
}

fn has_cleanup_row(h: &harness::Prod, run_id: &str) -> bool {
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store");
    let rows = store
        .list(
            "host-run-records",
            &|row| matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id),
        )
        .expect("production run records list");
    rows.iter().any(
        |row| matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "cleanup"),
    )
}

fn audit_has_stop(h: &harness::Prod) -> bool {
    let tail = h
        .state_inputs()
        .state
        .audit()
        .read_tail(16, &mut |_| {})
        .expect("production audit reads");
    tail.iter().any(|record| record.action == "session.stop")
}

use std::time::SystemTime;

#[test]
fn lnx_d54_stop_live_session_flag() {
    stop_live_session(false);
}

#[test]
fn lnx_d54_stop_waits_for_the_workers_final_write_after_its_parent_exits() {
    stop_live_session(true);
}

fn stop_live_session(flush: bool) {
    let h = harness::Prod::new_with_scripted_runtime();
    start_stub_session(&h);

    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) && self.0.id() > 1 {
                let _ = self.0.kill();
            }
            let until = std::time::Instant::now() + Duration::from_secs(60);
            while std::time::Instant::now() < until {
                if !matches!(self.0.try_wait(), Ok(None)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let mut command = if flush {
        // The outer shell exits on TERM. The worker still needs time to
        // finish writing. It also has its own finite lifetime on failure.
        let mut shell = std::process::Command::new("sh");
        shell.current_dir(h.data_dir()).args([
            "-c",
            r#"sh -c "$1"; exit 0"#,
            "wrapper",
            r#"trap 'sleep 0.5; echo saved > flushed; exit 0' TERM; touch ready; sleep 15"#,
        ]);
        shell
    } else {
        let mut command = std::process::Command::new("sleep");
        command.arg("3600");
        command
    };
    let mut sleep = OwnedChild(
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("live session process spawns"),
    );
    // The note keeps a descheduled owner from losing the child to the
    // orphan reaper; the OwnedChild drop above still owns the cleanup.
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&sleep.0);
    if flush {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !h.data_dir().join("ready").is_file() {
            assert!(std::time::Instant::now() < until, "worker did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let pid = sleep.0.id();
    assert!(pid > 1, "only the owned child may be stopped");
    let started = h
        .execution_inputs()
        .runner_host
        .process_start_identity(pid, Duration::from_secs(2))
        .expect("production start identity reads")
        .and_then(|time| {
            time.duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        })
        .expect("live process has a start identity");
    let run_id = "d54-live-run-1";
    write_running_row(&h, run_id, pid, Some(started));
    write_running_run(&h, run_id);

    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let argv = words(&[
        "session",
        "stop",
        "--agent",
        WORKER,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
        "--grace",
        "2",
    ]);
    let (exit, stdout, stderr, context) = run_cli(&argv).expect("CLI stop succeeds");
    if flush {
        assert_eq!(
            std::fs::read_to_string(h.data_dir().join("flushed")).unwrap(),
            "saved\n"
        );
    }
    assert_eq!(
        context.data_dir,
        h.data_dir(),
        "flag selects the temp data dir"
    );
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "stop exits 0"
    );
    let lines = stdout_json_lines(&stdout);
    assert!(
        lines
            .iter()
            .any(|line| line.get("stopped") == Some(&serde_json::Value::Bool(true))),
        "stdout carries a stopped JSON line: {stdout:?} stderr={stderr:?}"
    );

    let mut gone = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        match sleep.0.try_wait().expect("live process reaps") {
            Some(_) => {
                gone = true;
                break;
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    assert!(gone, "the live session process is gone");
    sleep.0.wait().expect("live process reaped");
    assert!(
        has_cleanup_row(&h, run_id),
        "the run record is closed with a cleanup row"
    );
    assert!(audit_has_stop(&h), "a session.stop audit record is written");
}

#[test]
fn lnx_d54_stop_none_live_env() {
    let h = harness::Prod::new_with_scripted_runtime();
    start_stub_session(&h);

    let output = crate::harness::ext::wefton_command()
        .args([
            "session",
            "stop",
            "--agent",
            WORKER,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
        ])
        .env("WEFTON_DATA_DIR", h.data_dir())
        .output()
        .expect("installed binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "binary stop exits 0: {stdout:?} stderr={stderr:?}"
    );
    let lines = stdout_json_lines(&stdout);
    assert!(
        lines.iter().any(|line| line.get("reason")
            == Some(&serde_json::Value::String("no_running_session".into()))),
        "stdout carries no_running_session: {stdout:?} stderr={stderr:?}"
    );
}

#[test]
fn lnx_d54_stop_unconfirmed_bilingual() {
    let h = harness::Prod::new_with_scripted_runtime();
    start_stub_session(&h);

    write_running_row(&h, "d54-live-run-9", std::process::id(), None);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let argv = words(&[
        "session",
        "stop",
        "--agent",
        WORKER,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]);
    let error = run_cli(&argv).expect_err("unconfirmed pid without force is refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("pid_identity_unconfirmed")),
        "stable reason code"
    );
    assert!(
        error.message.contains("cannot confirm") && error.message.contains("無法確認"),
        "new refusal is bilingual: {}",
        error.message
    );
}

#[test]
fn lnx_d54_stop_grace_above_maximum_rejected() {
    let h = harness::Prod::new_with_scripted_runtime();
    start_stub_session(&h);

    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let argv = words(&[
        "session",
        "stop",
        "--agent",
        WORKER,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
        "--grace",
        "999999",
    ]);
    let error = run_cli(&argv).expect_err("grace above the maximum is rejected");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("grace_too_large")),
        "stable reason code"
    );
    assert!(
        error.message.contains("exceeds") && error.message.contains("超過"),
        "grace refusal is bilingual: {}",
        error.message
    );
}

#[test]
fn lnx_d54_stop_running_run_without_pid_reports_unconfirmed() {
    let h = harness::Prod::new_with_scripted_runtime();
    start_stub_session(&h);

    let run_id = "d54-nopid-run-1";
    write_running_run(&h, run_id);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let argv = words(&[
        "session",
        "stop",
        "--agent",
        WORKER,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
        "--grace",
        "1",
    ]);
    let (exit, stdout, stderr, _) = run_cli(&argv).expect("CLI stop runs");
    assert_ne!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "unconfirmed termination is not success: {stdout:?} stderr={stderr:?}"
    );
    let lines = stdout_json_lines(&stdout);
    assert!(
        lines.iter().any(
            |line| line.get("stopped") == Some(&serde_json::Value::Bool(false))
                && line.get("reason")
                    == Some(&serde_json::Value::String("termination_unconfirmed".into()))
        ),
        "stdout carries stopped:false with termination_unconfirmed: {stdout:?} stderr={stderr:?}"
    );
    assert!(
        !has_cleanup_row(&h, run_id),
        "the run record stays open without confirmed process termination"
    );
    assert!(
        !audit_has_stop(&h),
        "no success audit is written without confirmed process termination"
    );
}

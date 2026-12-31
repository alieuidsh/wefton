#[path = "sandbox_test_support.rs"]
mod sandbox_test_support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StorePort};

pub const ACTOR: &str = "human:test";
pub const TIMEOUT: Duration = Duration::from_secs(120);

pub const TERM_GRACE: Duration = Duration::from_secs(2);
pub const EXIT_LINGER: Duration = Duration::from_secs(1);
pub const POLL: Duration = Duration::from_millis(20);

#[allow(unsafe_code)]
pub fn signal_group(pgid: u32, signal: libc::c_int) {
    let _ = unsafe { libc::kill(-(pgid as libc::pid_t), signal) };
}

pub fn drain_to<R>(mut pipe: R, into: Arc<Mutex<Vec<u8>>>) -> std::thread::JoinHandle<()>
where
    R: std::io::Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut buf) = into.lock() {
                        buf.extend_from_slice(&chunk[..n]);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

pub fn join_grace(handle: std::thread::JoinHandle<()>, grace: Duration) {
    let end = Instant::now() + grace;
    while !handle.is_finished() {
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = handle.join();
}

pub fn collected(into: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    into.try_lock().map(|buf| buf.clone()).unwrap_or_default()
}

pub fn run_observed(
    mut command: Command,
    label: &str,
    timeout: Duration,
    on_spawn: impl FnOnce(&mut wefton_process::test_guard::ChildGuard),
) -> Output {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command)
        .unwrap_or_else(|error| panic!("{label}: failed to spawn: {error}"));
    let pgid = child.id();
    let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stdout_reader = drain_to(
        child.take_stdout().expect("stdout was piped"),
        Arc::clone(&stdout_buf),
    );
    let stderr_reader = drain_to(
        child.take_stderr().expect("stderr was piped"),
        Arc::clone(&stderr_buf),
    );
    let deadline = Instant::now() + timeout;
    on_spawn(&mut child);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                timed_out = true;
                signal_group(pgid, libc::SIGTERM);
                let term_end = Instant::now() + TERM_GRACE;
                break loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break status,
                        Ok(None) if Instant::now() < term_end => std::thread::sleep(POLL),
                        Ok(None) => {
                            signal_group(pgid, libc::SIGKILL);
                            break child.wait().unwrap_or_else(|error| {
                                panic!("{label}: failed to reap: {error}")
                            });
                        }
                        Err(error) => panic!("{label}: failed to wait: {error}"),
                    }
                };
            }
            Err(error) => panic!("{label}: failed to wait: {error}"),
        }
    };
    if !timed_out {
        readers_settled(&stdout_reader, &stderr_reader, EXIT_LINGER);
        if !(stdout_reader.is_finished() && stderr_reader.is_finished()) {
            signal_group(pgid, libc::SIGTERM);
            readers_settled(&stdout_reader, &stderr_reader, TERM_GRACE);
            signal_group(pgid, libc::SIGKILL);
        }
    }
    join_grace(stdout_reader, TERM_GRACE);
    join_grace(stderr_reader, TERM_GRACE);
    let output = Output {
        status,
        stdout: collected(&stdout_buf),
        stderr: collected(&stderr_buf),
    };
    if timed_out {
        panic!(
            "{label}: timed out after {timeout:?}; killed process group {pgid}; partial stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    output
}

pub fn readers_settled(
    stdout_reader: &std::thread::JoinHandle<()>,
    stderr_reader: &std::thread::JoinHandle<()>,
    grace: Duration,
) {
    let end = Instant::now() + grace;
    while !(stdout_reader.is_finished() && stderr_reader.is_finished()) {
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(POLL);
    }
}

pub fn run(command: Command, label: &str) -> Output {
    run_observed(command, label, TIMEOUT, |_| {})
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = wefton_testkit::git::command();
    command
        .current_dir(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args);
    let output = run(command, "git");
    assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub struct Fixture {
    pub _guard: tempfile::TempDir,
    pub repo: PathBuf,
    pub data: PathBuf,
}

pub fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let guard = tempfile::tempdir().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    let data = root.join("wait 資料 dir");
    std::fs::create_dir(&data).unwrap();
    eprintln!("data dir: {}", data.display());
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let mut init = wefton_testkit::command_from(std::env::current_exe().unwrap());
    init.current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            &format!(
                "{}::sandbox_test_support::run",
                module_path!().split_once("::").unwrap().1
            ),
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", ACTOR)
        .env("WEFTON_TEST_SANDBOX_DATA", &data);
    let init = run(init, "sandbox init");
    assert!(init.status.success(), "{}", stderr(&init));
    let roots = data.join("sandbox/approved-roots.json");
    std::fs::write(
        &roots,
        serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
    Fixture {
        _guard: guard,
        repo,
        data,
    }
}

pub use crate::harness::sandbox_skip::skip_unmapped_root;

pub fn open_project(fixture: &Fixture) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(&fixture.repo)
        .env("WEFTON_ACTOR", ACTOR)
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["project", "open"]);
    let open = run(command, "wefton project open");
    assert!(open.status.success(), "{}", stderr(&open));
    let report: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    assert_eq!(report["name"], "repo");
    assert_eq!(report["reused"], false);
    let project = report["id"].as_str().unwrap().to_owned();
    let paths =
        wefton_code_index::generations::RepoIndexPaths::new(&fixture.data, &project).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    loop {
        if wefton_code_index::lock_lease::read_last_build_status(&paths).is_some()
            && !wefton_code_index::lock_lease::RepoLock::is_locked(&paths)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background index did not finish"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    project
}

pub fn wait_cmd(fixture: &Fixture, args: &[&str]) -> Command {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env("WEFTON_ACTOR", ACTOR)
        .env_remove("WEFTON_AGENT_ID")
        .arg("wait")
        .args(args)
        .arg("--data-dir")
        .arg(&fixture.data);
    command
}

pub fn project_store(fixture: &Fixture, project: &str) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: fixture.data.join("projects").join(project),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

pub fn audit_log(fixture: &Fixture) -> wefton_storage::st_audit_log::AuditLog {
    audit_log_sized(fixture, 5_000_000)
}

pub fn audit_log_sized(
    fixture: &Fixture,
    max_segment_bytes: u64,
) -> wefton_storage::st_audit_log::AuditLog {
    wefton_storage::st_audit_log::open_audit_log(wefton_storage::st_audit_log::AuditLogOptions {
        file: fixture.data.join("audit.log"),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes,
    })
}

pub fn audit_head(data: &Path) -> u64 {
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    log.read_tail(1, &mut |_| {})
        .unwrap()
        .last()
        .map(|record| record.seq)
        .unwrap_or(0)
}

pub fn seed_message(fixture: &Fixture, project: &str, seq: u64, from: &str, to: &str, text: &str) {
    seed_message_full(
        fixture,
        project,
        seq,
        from,
        to,
        "INFO",
        text,
        "2026-01-01T00:00:00.000Z",
    );
}

#[allow(clippy::too_many_arguments)]
pub fn seed_message_full(
    fixture: &Fixture,
    project: &str,
    seq: u64,
    from: &str,
    to: &str,
    kind: &str,
    text: &str,
    queued_at: &str,
) {
    let id = format!("msg-{seq}");
    let fields = BTreeMap::from([
        (
            "schema_version".to_string(),
            JsonValue::String("1.0".into()),
        ),
        ("message_id".to_string(), JsonValue::String(id.clone())),
        (
            "project_id".to_string(),
            JsonValue::String(project.to_owned()),
        ),
        ("from".to_string(), JsonValue::String(from.to_owned())),
        ("to".to_string(), JsonValue::String(to.to_owned())),
        ("type".to_string(), JsonValue::String(kind.to_owned())),
        (
            "body".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "text".to_string(),
                JsonValue::String(text.to_owned()),
            )])),
        ),
        (
            "idempotency_key".to_string(),
            JsonValue::String(format!("key-{seq}")),
        ),
        ("priority".to_string(), JsonValue::String("normal".into())),
        ("response_required".to_string(), JsonValue::Bool(false)),
        ("contextPolicy".to_string(), JsonValue::Null),
        (
            "seq".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)),
        ),
        (
            "delivery_state".to_string(),
            JsonValue::String("QUEUED".into()),
        ),
        (
            "queued_at".to_string(),
            JsonValue::String(queued_at.to_owned()),
        ),
        ("outcome".to_string(), JsonValue::Null),
        ("thread_id".to_string(), JsonValue::Null),
        ("correlation_id".to_string(), JsonValue::Null),
    ]);
    project_store(fixture, project)
        .insert("messages", &InsertRecord { id, fields })
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
pub fn seed_message_body_kind(
    fixture: &Fixture,
    project: &str,
    seq: u64,
    from: &str,
    to: &str,
    type_text: &str,
    body_kind: &str,
    text: &str,
) {
    let id = format!("msg-{seq}");
    let fields = BTreeMap::from([
        (
            "schema_version".to_string(),
            JsonValue::String("1.0".into()),
        ),
        ("message_id".to_string(), JsonValue::String(id.clone())),
        (
            "project_id".to_string(),
            JsonValue::String(project.to_owned()),
        ),
        ("from".to_string(), JsonValue::String(from.to_owned())),
        ("to".to_string(), JsonValue::String(to.to_owned())),
        ("type".to_string(), JsonValue::String(type_text.to_owned())),
        (
            "body".to_string(),
            JsonValue::Object(BTreeMap::from([
                ("text".to_string(), JsonValue::String(text.to_owned())),
                ("kind".to_string(), JsonValue::String(body_kind.to_owned())),
            ])),
        ),
        (
            "idempotency_key".to_string(),
            JsonValue::String(format!("key-{seq}")),
        ),
        ("priority".to_string(), JsonValue::String("normal".into())),
        ("response_required".to_string(), JsonValue::Bool(false)),
        ("contextPolicy".to_string(), JsonValue::Null),
        (
            "seq".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)),
        ),
        (
            "delivery_state".to_string(),
            JsonValue::String("QUEUED".into()),
        ),
        (
            "queued_at".to_string(),
            JsonValue::String("2026-01-01T00:00:00.000Z".to_owned()),
        ),
        ("outcome".to_string(), JsonValue::Null),
        ("thread_id".to_string(), JsonValue::Null),
        ("correlation_id".to_string(), JsonValue::Null),
    ]);
    project_store(fixture, project)
        .insert("messages", &InsertRecord { id, fields })
        .unwrap();
}

pub fn seed_audit(fixture: &Fixture, project: &str, action: &str, data: JsonValue) -> u64 {
    let scope = JsonValue::Object(BTreeMap::from([(
        "projectId".to_string(),
        JsonValue::String(project.to_owned()),
    )]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "agent:worker-1",
        action,
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    audit_log(fixture).append(&event, &mut |_| {}).unwrap().seq
}

pub fn audit_data(pairs: &[(&str, &str)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
            .collect(),
    )
}

pub fn seed_run(
    fixture: &Fixture,
    project: &str,
    run_id: &str,
    agent: &str,
    result: &str,
    at: &str,
) {
    let mut fields = BTreeMap::from([
        ("runId".to_string(), JsonValue::String(run_id.to_owned())),
        (
            "projectId".to_string(),
            JsonValue::String(project.to_owned()),
        ),
        ("agentId".to_string(), JsonValue::String(agent.to_owned())),
        ("kind".to_string(), JsonValue::String("native-rpc".into())),
        ("result".to_string(), JsonValue::String(result.to_owned())),
        ("at".to_string(), JsonValue::String(at.to_owned())),
    ]);
    if result == "completed" {
        fields.insert(
            "exitCode".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(0)),
        );
    }
    project_store(fixture, project)
        .insert(
            "host-run-records",
            &InsertRecord {
                id: run_id.to_owned(),
                fields,
            },
        )
        .unwrap();
}

pub fn stdout_lines(out: &Output) -> Vec<String> {
    stdout(out).lines().map(str::to_owned).collect()
}

pub fn next_cursor(out: &Output) -> String {
    stdout(out)
        .lines()
        .find(|line| line.starts_with("next --since "))
        .unwrap_or_else(|| panic!("no next line in {}", stdout(out)))
        .strip_prefix("next --since ")
        .unwrap()
        .to_owned()
}

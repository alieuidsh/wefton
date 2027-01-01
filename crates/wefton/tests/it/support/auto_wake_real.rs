use super::Fixture;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
fn store(f: &Fixture) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: f.data.join("projects").join(&f.project),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}
fn agent(f: &Fixture, store: &FileStore, id: &str, role: &str, busy: bool) {
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("projectId".into(), text(&f.project)),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("role".into(), text(role)),
                    ("status".into(), text(if busy { "BUSY" } else { "IDLE" })),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}
fn message(store: &FileStore, agent: &str, id: &str, kind: &str, body_kind: &str, seq: u64) {
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("message_id".into(), text(id)),
                    (
                        "project_id".into(),
                        store.get("agents", agent).unwrap().unwrap().fields["projectId"].clone(),
                    ),
                    ("from".into(), text("human:test")),
                    ("to".into(), text(agent)),
                    ("type".into(), text(kind)),
                    ("delivery_state".into(), text("QUEUED")),
                    (
                        "body".into(),
                        JsonValue::Object([("kind".into(), text(body_kind))].into()),
                    ),
                    ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}
#[test]
fn c3_notices_are_not_started() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let a = "agent_10000000000000000000000000000001";
    agent(&f, &store, a, "worker", false);
    message(
        &store,
        a,
        "msg_00000000000000000000000000000021",
        "INFO",
        "report_held",
        1,
    );
    message(
        &store,
        a,
        "msg_00000000000000000000000000000022",
        "HEARTBEAT",
        "",
        2,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        store.list("runs", &|_| true).unwrap().is_empty(),
        "notices must not create runs"
    );
}
#[test]
fn c4_busy_waits() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let a = "agent_10000000000000000000000000000001";
    use wefton_execution_ports::runner_host::RunnerHostPort;
    agent(&f, &store, a, "worker", false);
    let pid = std::process::id();
    let host = wefton_process::native_runner_host(None).unwrap();
    let started = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{}:{a}", f.project),
                fields: [
                    ("project_id".into(), text(&f.project)),
                    ("agent_id".into(), text(a)),
                    (
                        "pid".into(),
                        JsonValue::Number(JsonNumber::Unsigned(pid as u64)),
                    ),
                    (
                        "process_started_at".into(),
                        JsonValue::Number(JsonNumber::Unsigned(started)),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    message(
        &store,
        a,
        "msg_00000000000000000000000000000031",
        "TASK_ASSIGN",
        "",
        1,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let status = f.run(&["runner", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        json["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["reason"] == "agent_busy"),
        "{json}"
    );
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}
/// A wake refused before any turn was sent: the message stays QUEUED, it is
/// never counted toward FAILED, and the agent's waiting row says why.
fn assert_refused_wake_visible(
    store: &dyn wefton_state_ports::store::StorePort,
    agent: &str,
    message: &str,
) {
    assert_eq!(
        store
            .get("messages", message)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state"),
        Some(&text("QUEUED"))
    );
    assert!(
        store
            .get("runner-wake-failures", message)
            .unwrap()
            .is_none(),
        "a refused wake was counted toward FAILED"
    );
    let waiting = store
        .list("runner-waiting", &|row| {
            row.fields.get("agent_id") == Some(&text(agent))
        })
        .unwrap();
    assert!(
        waiting
            .iter()
            .any(|row| row.fields.get("reason") == Some(&text("spawn_failed"))),
        "the refusal is not visible: {waiting:?}"
    );
}

#[test]
fn c1_runner_cli_starts_child() {
    let Some(f) = Fixture::new() else { return };
    let store = store(&f);
    let a = "agent_10000000000000000000000000000001";
    let m = "msg_00000000000000000000000000000001";
    agent(&f, &store, a, "worker", false);
    message(&store, a, m, "TASK_ASSIGN", "", 1);
    let output = f.run(&["runner", "run", "--once"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!store.list("runs", &|_| true).unwrap().is_empty());
    // With the dispatch ledger the child's exit is recorded as a failed
    // dispatch, as `c1_runner_starts_child` expects there too.
    if cfg!(feature = "stall-zero-b") {
        assert_dispatch_failure(&store, &f.project, m);
    } else {
        assert_refused_wake_visible(&store, a, m);
    }
}
#[test]
fn c1_runner_starts_child() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let a = "agent_10000000000000000000000000000001";
    let m = "msg_00000000000000000000000000000001";
    agent(&f, &store, a, "worker", false);
    message(&store, a, m, "TASK_ASSIGN", "", 1);
    let gate = f.data.join("wake-gate");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let script = f.data.join("wake-child");
    wefton_testkit::exec_fixture::write_executable(
        &script,
        // Exit 75: the child sent nothing.
        if cfg!(feature = "stall-zero-b") {
            b"#!/bin/sh\nread release < wake-gate\nexit 1\n"
        } else {
            b"#!/bin/sh\nread release < wake-gate\nexit 75\n"
        },
        0o700,
    )
    .unwrap();
    if cfg!(feature = "stall-zero-b") {
        use wefton_contracts::stall_zero::TurnSourceV1;
        use wefton_state_ports::stall_zero::DispatchLedger;
        let output = f.run(&["runner", "run", "--once"]);
        assert!(output.status.success(), "{output:?}");
        let ledger = DispatchLedger::new(&store, &f.project);
        let id = format!("legacy:{m}");
        let row = ledger.read_liveness_snapshot(&id).unwrap().unwrap();
        assert_eq!(row.dispatch.target, format!("agent:{a}"));
        assert_eq!(
            row.source,
            Some(TurnSourceV1::Message {
                message_id: m.into()
            })
        );
        let end = ledger.end(&id).unwrap().unwrap();
        // This reason comes from the native child-exit watcher, not spawn
        // refusal. The invalid fixture can exit before procfs is sampled.
        assert_eq!(end.evidence.reason, "wake_child_failed");
        assert_eq!(end.run_id, row.dispatch.run_id);
        assert_dispatch_failure(&store, &f.project, m);
        assert!(store.list("runner-running", &|_| true).unwrap().is_empty());
        return;
    }
    let seen = std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            wefton_testkit::command_from(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app_entry_tests::runner_command_real::auto_wake_real::daemon_test_entry",
                    "--nocapture",
                ])
                .env("WAKE_TEST_DATA", &f.data)
                .env("WAKE_TEST_PROJECT", &f.project)
                .env("WAKE_TEST_SCRIPT", &script)
                .env("WAKE_TEST_ONCE", "1")
                .output()
                .unwrap()
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut found = None;
        let mut released = false;
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        while std::time::Instant::now() < deadline && !child.is_finished() {
            let rows = store.list("runner-running", &|_| true).unwrap();
            if let Some(row) = rows.into_iter().next() {
                let pid = match row.fields.get("pid") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => *pid,
                    _ => continue,
                };
                // The row can survive briefly after the process exits, when
                // procfs can return a successful but empty cmdline read.
                if let Ok(argv) = std::fs::read(format!("/proc/{pid}/cmdline"))
                    && !argv.is_empty()
                {
                    found = Some((row, argv));
                }
            }
            if found.is_some()
                && let Ok(mut fifo) = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&gate)
            {
                fifo.write_all(b"release\n").unwrap();
                released = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !released
            && let Ok(mut fifo) = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&gate)
        {
            let _ = fifo.write_all(b"release\n");
        }
        let output = child.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(released, "child did not become observable before deadline");
        found
    });
    let (row, argv) = seen.expect("runner-running row was visible");
    let argv: Vec<_> = argv.split(|byte| *byte == 0).collect();
    assert!(argv.contains(&b"session".as_slice()) && argv.contains(&b"run".as_slice()));
    assert!(argv.contains(&a.as_bytes()) && argv.contains(&b"--once".as_slice()));
    assert_eq!(row.fields.get("message_id"), Some(&text(m)));
    assert!(row.fields.contains_key("pid"));
    assert!(row.fields.contains_key("process_started_at"));
    assert!(row.fields.contains_key("started_ms"));
    assert!(row.fields.contains_key("last_activity_ms"));
    assert!(store.list("runner-running", &|_| true).unwrap().is_empty());
    // The child exited before it took the message.
    assert_refused_wake_visible(&store, a, m);
    assert!(
        !store.list("runs", &|_| true).unwrap().is_empty(),
        "child was spawned"
    );
}
#[test]
fn c5_quota_hold_waits() {
    use wefton_state_ports::store::StatePorts;
    use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let global = wefton_storage::st_store::storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: f.data.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: f.data.join("audit.log"),
                lock_timeout: Duration::from_secs(5),
                max_segment_bytes: 4096,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&f.data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&f.data, vec![]).unwrap()),
    );
    let a = "agent_10000000000000000000000000000001";
    agent(&f, &store, a, "worker", false);
    message(
        &store,
        a,
        "msg_00000000000000000000000000000041",
        "TASK_ASSIGN",
        "",
        1,
    );
    runtime_holds::set(
        global.store(),
        RuntimeHold {
            key: wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default").unwrap(),
            set_at: 0,
            reason: "test".into(),
            kind: HoldKind::Quota { reset_at: None },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let status = f.run(&["runner", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        json["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["reason"] == "quota_exhausted" && row["runtime"] == "openai.codex"),
        "{json}"
    );
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}
#[test]
fn runner_counts_a_foreground_route_without_a_reserved_run() {
    use wefton_execution_ports::runner_host::RunnerHostPort;
    let Some(f) = Fixture::new() else { return };
    let store = store(&f);
    let set = f.run(&[
        "settings",
        "set",
        "runner.maxConcurrent",
        "1",
        "--actor",
        "human:test",
    ]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let a = "agent_10000000000000000000000000000001";
    let b = "agent_10000000000000000000000000000002";
    let first = "msg_00000000000000000000000000000031";
    let second = "msg_00000000000000000000000000000032";
    let turn = "turn_00000000000000000000000000000033";
    let run = "run_00000000000000000000000000000034";
    agent(&f, &store, a, "worker", true);
    agent(&f, &store, b, "worker", false);
    message(&store, a, first, "TASK_ASSIGN", "", 1);
    message(&store, b, second, "TASK_ASSIGN", "", 2);
    // A foreground session owns its message without a runner child.
    let pid = std::process::id();
    let start = wefton_process::native_runner_host(None)
        .unwrap()
        .route_process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    store
        .insert(
            "message-route-runs",
            &InsertRecord {
                id: turn.into(),
                fields: [
                    ("run_id".into(), text(run)),
                    ("message_id".into(), text(first)),
                    ("status".into(), text("running")),
                    ("pid".into(), number(u64::from(pid))),
                    ("start_secs".into(), number(start.as_secs())),
                    (
                        "start_nanos".into(),
                        number(u64::from(start.subsec_nanos())),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .update("messages", first, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("ROUTED"));
            row.fields.insert("route_turn_id".into(), text(turn));
            row.fields.insert("route_run_id".into(), text(run));
            Ok(None)
        })
        .unwrap();
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let status = f.run(&["runner", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        json["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["agent_id"] == b && row["reason"] == "limit_global"),
        "{json}"
    );
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}

#[test]
fn c2_two_start_third_waits() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let global = open_file_store(FileStoreOptions {
        dir: f.data.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    global
        .update("projects", &f.project, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("policy missing")
            };
            policy.insert(
                "limits".into(),
                JsonValue::Object(
                    [(
                        "runner".into(),
                        JsonValue::Object(
                            [(
                                "maxConcurrent".into(),
                                JsonValue::Number(JsonNumber::Unsigned(2)),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    for (i, kind) in ["review_request", "rework_request", "unknown"]
        .into_iter()
        .enumerate()
    {
        let a = format!("agent_{:032x}", i + 1);
        let m = format!("msg_{:032x}", i + 1);
        agent(
            &f,
            &store,
            &a,
            if i == 0 { "reviewer" } else { "engineer" },
            false,
        );
        message(
            &store,
            &a,
            &m,
            if i == 0 { "QUESTION" } else { "INFO" },
            kind,
            i as u64 + 1,
        );
        if i == 0 {
            crate::app_entry_tests::wake_review_delivery::queued(&store, &f.project, &a, &m, None);
        }
    }
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 2);
    let status = f.run(&["runner", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        json["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["reason"] == "limit_global"),
        "{json}"
    );
}

#[derive(Clone)]
struct ScopedState {
    base: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
}
impl wefton_state_ports::store::StatePorts for ScopedState {
    fn store(&self) -> &dyn StorePort {
        self.base.project_store(&self.project).unwrap()
    }
    fn root_store(&self) -> &dyn StorePort {
        self.base.root_store()
    }
    fn machine_store(&self) -> &dyn StorePort {
        self.base.machine_store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn StorePort, wefton_foundation::core_error::WeftonError> {
        self.base.project_store(id)
    }
}

#[test]
fn daemon_test_entry() {
    let Ok(data) = std::env::var("WAKE_TEST_DATA") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let project = std::env::var("WAKE_TEST_PROJECT").unwrap();
    let script = std::path::PathBuf::from(std::env::var("WAKE_TEST_SCRIPT").unwrap());
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.into(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let factories =
        crate::app_entry::n01_compose::factories(crate::app_entry::execution_inputs::create);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
    let state = set.state_inputs().unwrap();
    let execution = set.execution_inputs().unwrap();
    let scoped = std::sync::Arc::new(ScopedState {
        base: state.state.clone(),
        project: project.clone(),
    });
    let host = std::sync::Arc::new(wefton_process::native_runner_host(None).unwrap());
    let service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        set.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(std::sync::Arc::new(|_| Ok(())))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        exe: script,
        cwd: context.data_dir.clone(),
        data_dir: context.data_dir.clone(),
        environment: Default::default(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 30000,
    });
    let once = std::env::var_os("WAKE_TEST_ONCE").is_some();
    let request = wefton_agents::runner_svc::RunnerRequest {
        project_id: project,
        actor: "human:test".into(),
        once,
        interval: Some(Duration::from_secs(1)),
        grace: None,
        paused: false,
        restart: None,
    };
    if once {
        wefton_agents::runner_svc::run_runner_once(&service, &request).unwrap();
    } else {
        wefton_agents::runner_svc::run_daemon(&service, &request).unwrap();
    }
}

struct ChildTreeCleanup([Option<std::os::fd::OwnedFd>; 2]);

impl ChildTreeCleanup {
    fn new(data: &std::path::Path, pids: [u64; 2]) -> Self {
        use rustix::process::{Pid, PidfdFlags, pidfd_open};

        Self(pids.map(|pid| {
            if pid <= 1 || pid == u64::from(std::process::id()) {
                return None;
            }
            let fd = pidfd_open(
                Pid::from_raw(i32::try_from(pid).ok()?)?,
                PidfdFlags::empty(),
            )
            .ok()?;
            // The shell and sleeper both start in this test's private data
            // directory. Keep the opened process handle for any later signal.
            (std::fs::read_link(format!("/proc/{pid}/cwd"))
                .ok()?
                .as_path()
                == data)
                .then_some(fd)
        }))
    }
}

impl Drop for ChildTreeCleanup {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for child in self.0.iter().flatten() {
                let _ = rustix::process::pidfd_send_signal(child, rustix::process::Signal::KILL);
            }
        }
    }
}

/// Wait for every pid to vanish from /proc. Reaping a stopped tree is
/// asynchronous: under load the collector may not have reaped a
/// dead-but-unreaped member yet when the daemon reports stopped, so an
/// immediate existence check flakes. The deadline keeps a genuine leak
/// failing instead of hanging.
fn assert_vanished(pids: &[u64]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let alive: Vec<u64> = pids
            .iter()
            .copied()
            .filter(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists())
            .collect();
        if alive.is_empty() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "processes remain alive: {alive:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn c7_daemon_wakes_and_stops() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    agent(&f, &store, agent_id, "worker", false);
    message(
        &store,
        agent_id,
        "msg_00000000000000000000000000000071",
        "TASK_ASSIGN",
        "",
        1,
    );
    let script = f.data.join("wake-child");
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\n/bin/sleep 300 &\necho $! > sleeper.pid\nwait\n",
        0o700,
    )
    .unwrap();
    let mut daemon_cmd = wefton_testkit::command_from(std::env::current_exe().unwrap());
    daemon_cmd
        .args([
            "--exact",
            "app_entry_tests::runner_command_real::auto_wake_real::daemon_test_entry",
            "--nocapture",
        ])
        .env("WAKE_TEST_DATA", &f.data)
        .env("WAKE_TEST_PROJECT", &f.project)
        .env("WAKE_TEST_SCRIPT", &script)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut daemon = wefton_process::test_guard::ChildGuard::spawn(&mut daemon_cmd).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (pid, descendant) = loop {
        let rows = store.list("runner-running", &|_| true).unwrap();
        if let Some(row) = rows.first()
            && let Some(JsonValue::Number(JsonNumber::Unsigned(pid))) = row.fields.get("pid")
            && let Ok(text) = std::fs::read_to_string(f.data.join("sleeper.pid"))
            && let Ok(descendant) = text.trim().parse::<u64>()
        {
            break (*pid, descendant);
        }
        if std::time::Instant::now() >= deadline {
            let _ = daemon.kill();
            let _ = daemon.wait();
            panic!("daemon did not start child tree");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _cleanup = ChildTreeCleanup::new(&f.data, [pid, descendant]);
    assert!(
        std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "child not alive before stop"
    );
    assert!(
        std::path::Path::new(&format!("/proc/{descendant}")).exists(),
        "descendant not alive before stop"
    );
    let stop = std::thread::scope(|scope| {
        let stopper = scope.spawn(|| {
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args(["runner", "stop", "--project", &f.project, "--data-dir"])
                .arg(&f.data)
                .output()
                .unwrap()
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while daemon.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = daemon.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = daemon.wait();
        stopper.join().unwrap()
    });
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert_vanished(&[pid, descendant]);
}

#[path = "auto_wake_children.rs"]
mod children;
#[test]
fn exited_child_descendant_stops() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    agent(&f, &store, agent_id, "worker", false);
    message(
        &store,
        agent_id,
        "msg_00000000000000000000000000000071",
        "TASK_ASSIGN",
        "",
        1,
    );
    let script = f.data.join("wake-child");
    // Keep the wake child's pipes open in the descendant. The exit watcher
    // drains them before normal cleanup, so the test can stop a live tree.
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\necho $$ > root.pid\n/bin/sleep 300 &\necho $! > sleeper.pid\nexit 0\n",
        0o700,
    )
    .unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: f.data.clone(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(f.project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let factories =
        crate::app_entry::n01_compose::factories(crate::app_entry::execution_inputs::create);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
    let state = set.state_inputs().unwrap();
    let execution = set.execution_inputs().unwrap();
    let scoped = std::sync::Arc::new(ScopedState {
        base: state.state.clone(),
        project: f.project.clone(),
    });
    let host = std::sync::Arc::new(wefton_process::native_runner_host(None).unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-maintenance",
            &InsertRecord {
                id: f.project.clone(),
                fields: [(
                    "last_ok".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now)),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        set.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(std::sync::Arc::new(|_| {
        panic!("maintenance should not be due")
    }))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        exe: script,
        cwd: f.data.clone(),
        data_dir: f.data.clone(),
        environment: Default::default(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 30000,
    });
    let request = wefton_agents::runner_svc::RunnerRequest {
        project_id: f.project.clone(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(100)),
        grace: None,
        paused: false,
        restart: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = wefton_agents::runner_svc::run_daemon(&service, &request);
        let _ = tx.send(result);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (pid, descendant) = loop {
        if let Ok(root) = std::fs::read_to_string(f.data.join("root.pid"))
            && let Ok(pid) = root.trim().parse::<u64>()
            && let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status"))
            && status
                .lines()
                .any(|line| line.starts_with("State:") && line.contains('Z'))
            && let Ok(text) = std::fs::read_to_string(f.data.join("sleeper.pid"))
            && let Ok(descendant) = text.trim().parse::<u64>()
        {
            break (pid, descendant);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not start child tree"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _cleanup = ChildTreeCleanup::new(&f.data, [pid, descendant]);
    assert!(
        std::path::Path::new(&format!("/proc/{descendant}")).exists(),
        "descendant not alive before stop"
    );
    // What a person's stop writes first. The daemon runs on a thread of this
    // process, so the command itself, which ends the holder's process, cannot
    // be used here.
    store
        .update("runner-control", &f.project, None, &mut |record| {
            record
                .fields
                .insert("wanted".into(), JsonValue::String("stopped".into()));
            Ok(None)
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(60))
        .expect("daemon stop timed out")
        .expect("daemon stop failed");
    assert_vanished(&[pid, descendant]);
}

#[test]
fn live_child_and_descendant_stop() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    agent(&f, &store, agent_id, "worker", false);
    message(
        &store,
        agent_id,
        "msg_00000000000000000000000000000071",
        "TASK_ASSIGN",
        "",
        1,
    );
    let script = f.data.join("wake-child");
    wefton_testkit::exec_fixture::write_executable(&script, b"#!/bin/sh\necho $$ > root.pid\n/bin/sleep 300 >/dev/null 2>&1 &\necho $! > sleeper.pid\nwait\n", 0o700).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: f.data.clone(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(f.project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let factories =
        crate::app_entry::n01_compose::factories(crate::app_entry::execution_inputs::create);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
    let state = set.state_inputs().unwrap();
    let execution = set.execution_inputs().unwrap();
    let scoped = std::sync::Arc::new(ScopedState {
        base: state.state.clone(),
        project: f.project.clone(),
    });
    let host = std::sync::Arc::new(wefton_process::native_runner_host(None).unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-maintenance",
            &InsertRecord {
                id: f.project.clone(),
                fields: [(
                    "last_ok".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now)),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        set.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(std::sync::Arc::new(|_| {
        panic!("maintenance should not be due")
    }))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        exe: script,
        cwd: f.data.clone(),
        data_dir: f.data.clone(),
        environment: Default::default(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 30000,
    });
    let request = wefton_agents::runner_svc::RunnerRequest {
        project_id: f.project.clone(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(100)),
        grace: None,
        paused: false,
        restart: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = wefton_agents::runner_svc::run_daemon(&service, &request);
        let _ = tx.send(result);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (pid, descendant) = loop {
        if let Ok(root) = std::fs::read_to_string(f.data.join("root.pid"))
            && let Ok(pid) = root.trim().parse::<u64>()
            && let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status"))
            && status
                .lines()
                .any(|line| line.starts_with("State:") && !line.contains('Z'))
            && let Ok(text) = std::fs::read_to_string(f.data.join("sleeper.pid"))
            && let Ok(descendant) = text.trim().parse::<u64>()
        {
            break (pid, descendant);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not start child tree"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _cleanup = ChildTreeCleanup::new(&f.data, [pid, descendant]);
    assert!(
        std::path::Path::new(&format!("/proc/{descendant}")).exists(),
        "descendant not alive before stop"
    );
    // What a person's stop writes first. The daemon runs on a thread of this
    // process, so the command itself, which ends the holder's process, cannot
    // be used here.
    store
        .update("runner-control", &f.project, None, &mut |record| {
            record
                .fields
                .insert("wanted".into(), JsonValue::String("stopped".into()));
            Ok(None)
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(60))
        .expect("daemon stop timed out")
        .expect("daemon stop failed");
    assert_vanished(&[pid, descendant]);
}

/// Two wakes whose child exits before taking the message never fail it: the
/// message stays QUEUED, no BLOCKER is sent, and the waiting row says why.
#[test]
fn twice_refused_child_keeps_the_message_queued() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    let message_id = "msg_00000000000000000000000000000081";
    agent(&f, &store, agent_id, "worker", false);
    message(&store, agent_id, message_id, "TASK_ASSIGN", "", 1);
    let first = f.run(&["runner", "run", "--once"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    if cfg!(feature = "stall-zero-b") {
        assert_dispatch_failure(&store, &f.project, message_id);
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(&store, &f.project);
        let head = ledger.event_head().unwrap();
        assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);
        let second = f.run(&["runner", "run", "--once"]);
        assert!(
            second.status.success(),
            "{}",
            String::from_utf8_lossy(&second.stderr)
        );
        assert_eq!(ledger.event_head().unwrap(), head);
        assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);
        return;
    }
    assert_eq!(
        store
            .get("messages", message_id)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state"),
        Some(&text("QUEUED"))
    );
    // The child could not start a turn, so nothing was sent: that is never
    // counted against the message, however often it happens.
    let second = f.run(&["runner", "run", "--once"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_refused_wake_visible(&store, agent_id, message_id);
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&text("BLOCKER"))
        })
        .unwrap();
    assert!(blockers.is_empty(), "a refused wake sent a BLOCKER");
}

fn assert_dispatch_failure(store: &FileStore, project: &str, message: &str) {
    use wefton_contracts::stall_zero::EndClass;
    use wefton_state_ports::stall_zero::DispatchLedger;
    let ledger = DispatchLedger::new(store, project);
    let end = ledger
        .end(&format!("legacy:{message}"))
        .unwrap()
        .expect("durable failure");
    assert_eq!(end.requester, "human:test");
    assert_eq!(end.evidence.class, EndClass::Failed);
    assert_eq!(end.message_id.as_deref(), Some(message));
    assert_eq!(
        store.get("messages", message).unwrap().unwrap().fields["delivery_state"],
        text("FAILED")
    );
    assert!(
        store
            .get("runner-wake-failures", message)
            .unwrap()
            .is_none()
    );
}

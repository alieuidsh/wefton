//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_agents::leadership::{acquire_leadership, leadership, transfer_leadership_as_operator};
use wefton_agents::lease_store::lease_store;
use wefton_agents::runner_svc::stall::StallConfig;
use wefton_agents::runner_svc::wake::{RunningRow, write_running_row};
use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::test_guard::ChildGuard;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_90000000000000000000000000000900";
const LEADER_A: &str = "agent_90000000000000000000000000000901";
const LEADER_B: &str = "agent_90000000000000000000000000000902";
const HUMAN: &str = "human:test";
// The runner's fixed clock advances past expiry. For the installed
// reader on wall time, the lease is still live until transfer.
const START_MS: u64 = 2_051_222_400_000;
const ABSENT_MS: u64 = 600_000;
const TTL: Duration = Duration::from_secs(60);
const CHILD_ENTRY: &str = "opt_o06_leader_inbox_acceptance::opt_o06_leader_inbox_acceptance";
const DATA_ENV: &str = "WEFTON_O06_CHILD_DATA";

fn wall(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

// The installed runner uses the project store as its default store.
struct ProjectState(Arc<dyn StatePorts>);

impl StatePorts for ProjectState {
    fn store(&self) -> &dyn StorePort {
        self.project_store(PROJECT).unwrap()
    }

    fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.0.project_store(id)
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.filesystem()
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
}

fn context(data: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data.into(),
        data_source: "flag".into(),
        project: Some(PROJECT.into()),
        actor: Some(HUMAN.into()),
        json_output: true,
        platform: "linux".into(),
    }
}

fn state(data: &Path) -> Arc<dyn StatePorts> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

    Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.into(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    ))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn seed<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
            },
        )
        .unwrap();
}

fn publish(data: &Path, first: u64, count: u64) {
    let state = state(data);
    let context = context(data);
    let factories = wefton::n01_service_factories();
    let services = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose runner: {:?}", error.cause));
    let execution = services.execution_inputs().unwrap();
    let host = Arc::new(wefton_process::native_runner_host(None).unwrap());
    let pid = std::process::id();
    let process_started = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let store = state.project_store(PROJECT).unwrap();
    for number in first..first + count {
        write_running_row(
            store,
            &RunningRow {
                project_id: PROJECT.into(),
                agent_id: format!("agent_{number:032x}"),
                message_id: format!("msg_{number:032x}"),
                run_id: format!("run_{number:032x}"),
                pid,
                process_started_at: Some(process_started),
                runtime: None,
                now_ms: START_MS,
            },
        )
        .unwrap();
    }
    let clock = Arc::new(harness::lock_loss_support::FixedClock::default());
    clock
        .millis
        .store(START_MS + ABSENT_MS, std::sync::atomic::Ordering::Relaxed);
    let runner = runner_service(
        Arc::new(ProjectState(state)),
        execution.backend.clone(),
        services.handles(),
        clock,
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(Arc::new(|_| Ok(())))
    .with_stall(StallConfig {
        stall_ms: 120_000,
        stall_kill_minutes: 0,
        stall_kill_grace_ms: 100,
        stall_busy_kill_minutes: 0,
    });
    let request = RunnerRequest {
        project_id: PROJECT.into(),
        actor: HUMAN.into(),
        once: true,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    run_runner_once(&runner, &request).unwrap();
    run_runner_once(&runner, &request).unwrap();
}

// The child starts from an empty environment. It keeps one thing of the test
// run: a preloaded library, which some runs use to make disk syncs cheap. The
// publisher writes hundreds of records, each synced, so without it the child
// works at a very different disk speed from the rest of the run.
fn publisher_command(data: &Path, first: u64, count: u64, preload: Option<OsString>) -> Command {
    let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
    command
        .args(["--exact", CHILD_ENTRY, "--nocapture"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env(DATA_ENV, data)
        .env("WEFTON_O06_CHILD_FIRST", first.to_string())
        .env("WEFTON_O06_CHILD_COUNT", count.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if let Some(preload) = preload {
        command.env("LD_PRELOAD", preload);
    }
    command
}

// Size and write time of every file under `dir`. A file may vanish while it is
// read (a journal file does); it then counts as a change.
fn written(dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.metadata() {
            Ok(meta) if meta.is_dir() => files.extend(written(&entry.path())),
            Ok(meta) => files.push((entry.path(), meta.len(), meta.modified().ok())),
            Err(_) => {}
        }
    }
    files.sort();
    files
}

// The guard is against a hang, so it limits the time without any write, not the
// total time: the total follows the speed of the disk.
fn await_marker(child: &mut ChildGuard, data: &Path, marker: &Path, silence: Duration) {
    await_marker_by(child, data, marker, silence, Instant::now, || {
        std::thread::sleep(Duration::from_millis(10));
    });
}

/// [`await_marker`] on a given clock and pause, so the guard can be checked
/// without real time.
fn await_marker_by(
    child: &mut ChildGuard,
    data: &Path,
    marker: &Path,
    silence: Duration,
    now_is: impl Fn() -> Instant,
    mut pause: impl FnMut(),
) {
    let mut before = written(data);
    let mut deadline = now_is() + silence;
    while !marker.exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "publisher exited early"
        );
        let now = written(data);
        if now != before {
            before = now;
            deadline = now_is() + silence;
        }
        assert!(
            now_is() < deadline,
            "publisher wrote nothing for {silence:?} and did not complete its runner rounds"
        );
        pause();
    }
}

fn crash_publisher(data: &Path, first: u64, count: u64) {
    let marker = data.join(format!("published-{first}"));
    let mut command = publisher_command(data, first, count, std::env::var_os("LD_PRELOAD"));
    let mut child = ChildGuard::spawn(&mut command).unwrap();
    await_marker(&mut child, data, &marker, Duration::from_secs(20));
    child.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(
                status.signal(),
                Some(9),
                "publisher must crash before wait acknowledges"
            );
            break;
        }
        assert!(Instant::now() < deadline, "publisher was not reaped");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait(data: &Path, leader: &str, since: Option<&str>) -> Vec<serde_json::Value> {
    let mut args = [
        "wait",
        "--actor",
        &format!("agent:{leader}"),
        "--timeout",
        "1",
        "--json",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(since) = since {
        args.extend(["--since".into(), since.into()]);
    }
    let mut out = Vec::new();
    let code = wefton::wait_command::run(&args, &context(data), &mut out).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let events = result["events"].as_array().unwrap();
    assert_eq!(
        code,
        if events.is_empty() {
            wefton_cli::cli_output::ExitCode::NotBuilt
        } else {
            wefton_cli::cli_output::ExitCode::Success
        }
    );
    events.clone()
}

#[test]
fn opt_o06_leader_inbox_acceptance() {
    if let Some(data) = std::env::var_os(DATA_ENV) {
        let data = PathBuf::from(data);
        let first = std::env::var("WEFTON_O06_CHILD_FIRST")
            .unwrap()
            .parse()
            .unwrap();
        let count = std::env::var("WEFTON_O06_CHILD_COUNT")
            .unwrap()
            .parse()
            .unwrap();
        publish(&data, first, count);
        std::fs::write(data.join(format!("published-{first}")), []).unwrap();
        std::thread::park_timeout(Duration::from_secs(30));
        panic!("parent did not kill publisher at the publication boundary");
    }

    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path();
    std::fs::create_dir(data.join("locks")).unwrap();
    let state = state(data);
    seed(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("Leader inbox")),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    let store = state.project_store(PROJECT).unwrap();
    for id in [LEADER_A, LEADER_B] {
        seed(
            store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text("leader")),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".into(), text("route")),
                            ("effort".into(), text("route")),
                        ]
                        .into(),
                    ),
                ),
            ],
        );
    }
    let leadership = leadership(state.clone(), lease_store(state.clone(), TTL).unwrap());
    let initial =
        acquire_leadership(&leadership, PROJECT, LEADER_A, HUMAN, TTL, wall(START_MS)).unwrap();
    let denied =
        acquire_leadership(&leadership, PROJECT, LEADER_B, HUMAN, TTL, wall(START_MS)).unwrap_err();
    assert_eq!(denied.code, ErrorCode::Conflict);
    assert_eq!(
        denied.details["reason"],
        JsonValue::String("lease_held".into())
    );

    crash_publisher(data, 16, 1);
    assert!(
        store.get("leader-inbox", PROJECT).unwrap().is_some(),
        "the runner must persist a stall notice after ten minutes without a live leader lease"
    );
    assert_eq!(
        store.get("leader-record", PROJECT).unwrap().unwrap().fields["leaderId"],
        text(LEADER_A)
    );
    seed(
        store,
        "messages",
        "msg_00000000000000000000000000000001",
        [
            (
                "seq",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            ("project_id", text(PROJECT)),
            ("to", text(LEADER_A)),
            ("type", text("INFO")),
        ],
    );
    let first = wait(data, LEADER_A, None);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["record"]["kind"], "stall_notice");
    assert_eq!(first[0]["record"]["agentId"], format!("agent_{:032x}", 16));
    let stall_text = first[0]["text"].as_str().unwrap();
    assert!(stall_text.contains("10 min idle") && stall_text.contains("已 10 分鐘無活動"));
    assert_eq!(wait(data, LEADER_A, Some("0"))[0]["seq"], "m1");
    assert!(wait(data, LEADER_A, None).is_empty());

    crash_publisher(data, 32, 1);
    let replacement = transfer_leadership_as_operator(
        &leadership,
        PROJECT,
        HUMAN,
        LEADER_B,
        initial.epoch,
        SystemTime::now(),
    )
    .unwrap();
    assert!(replacement.epoch > initial.epoch);
    assert_eq!(
        store.get("leader-record", PROJECT).unwrap().unwrap().fields["leaderId"],
        text(LEADER_B)
    );
    assert!(
        state
            .audit()
            .read_since(0, &mut |_| {})
            .unwrap()
            .iter()
            .any(|event| event.action == "leadership.transfer" && event.actor == HUMAN)
    );

    crash_publisher(data, 64, 65);
    assert!(
        wait(data, LEADER_A, None).is_empty(),
        "the former leader cannot consume the inbox"
    );
    // Four bounded pages, no occurrence lost or counted twice.
    let mut batch = Vec::new();
    for expected in [20, 20, 20, 7] {
        let page = wait(data, LEADER_B, None);
        assert_eq!(page.len(), expected);
        batch.extend(page);
    }
    assert_eq!(
        batch.len(),
        67,
        "66 retained notices and one overflow summary"
    );
    // The warning has its own place on the first page, even when the
    // retained notices would otherwise fill the entire page.
    let warning = batch.remove(19);
    assert_eq!(warning["record"]["kind"], "leader_inbox_overflow");
    let overflow = warning["text"].as_str().unwrap();
    assert!(overflow.contains("2 additional notices") && overflow.contains("另有 2 則通知"));
    assert!(overflow.contains("nothing was lost") && overflow.contains("wefton wait"));
    for (notice, id) in batch.iter().zip(std::iter::once(32).chain(64..=128)) {
        assert_eq!(notice["record"]["kind"], "stall_notice");
        assert_eq!(
            notice["record"]["agentId"],
            format!("agent_{id:032x}"),
            "the successor inherits every pending notice once, oldest first"
        );
    }
    assert_eq!(
        store.list("runner-escalation", &|_| true).unwrap().len(),
        67,
        "every original event remains available, including overflow"
    );
    assert!(wait(data, LEADER_B, None).is_empty());
}

#[test]
fn opt_o06_publisher_keeps_the_preload_of_the_test_run() {
    let preload = |command: Command| {
        command
            .get_envs()
            .find(|(key, _)| *key == "LD_PRELOAD")
            .and_then(|(_, value)| value.map(OsString::from))
    };
    let data = Path::new("/nonexistent");
    let given = Some(OsString::from("/opt/shim.so"));
    assert_eq!(preload(publisher_command(data, 1, 1, given.clone())), given);
    assert_eq!(preload(publisher_command(data, 1, 1, None)), None);
}

#[test]
fn opt_o06_publisher_guard_counts_silence_not_total_time() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().to_path_buf();
    let marker = data.join("published");
    let mut child = ChildGuard::spawn(Command::new("/bin/sleep").arg("60")).unwrap();
    // A publisher on a slow disk, on a made-up clock: every pause of the guard
    // lasts 100 ms and brings one more write, so it works for longer than the
    // limit in all but is never silent for that long.
    let start = Instant::now();
    let passed = std::cell::Cell::new(Duration::ZERO);
    let mut step = 0;
    await_marker_by(
        &mut child,
        &data,
        &marker,
        Duration::from_secs(2),
        || start + passed.get(),
        || {
            passed.set(passed.get() + Duration::from_millis(100));
            step += 1;
            std::fs::write(data.join("work"), vec![0; step]).unwrap();
            if step == 30 {
                std::fs::write(&marker, []).unwrap();
            }
        },
    );
    assert!(passed.get() > Duration::from_secs(2));
}

#[test]
#[should_panic(expected = "publisher wrote nothing")]
fn opt_o06_publisher_guard_stops_a_silent_publisher() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().to_path_buf();
    let mut child = ChildGuard::spawn(Command::new("/bin/sleep").arg("60")).unwrap();
    let start = Instant::now();
    let passed = std::cell::Cell::new(Duration::ZERO);
    await_marker_by(
        &mut child,
        &data,
        &data.join("published"),
        Duration::from_secs(2),
        || start + passed.get(),
        || passed.set(passed.get() + Duration::from_millis(100)),
    );
}

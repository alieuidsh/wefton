//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::collections::BTreeMap;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use wefton_agents::runner_svc::wake::{RunningRow, write_running_row};
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_process::test_guard::ChildGuard;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_90000000000000000000000000000900";
const AGENT: &str = "agent_90000000000000000000000000000901";
const LEADER: &str = "agent_90000000000000000000000000000909";
const MESSAGE: &str = "msg_stall_d10";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn epoch_ms(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

fn wait_for_exit(child: &mut ChildGuard, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(status) => return status,
            Err(_) => return None,
        }
    }
}

struct GracefulChild(ChildGuard);

struct GraceClock {
    marker: std::path::PathBuf,
    inner: wefton_process::clock::NativeClock,
}

impl wefton_execution_ports::clock::ClockPort for GraceClock {
    fn now(&self) -> SystemTime {
        self.inner.now()
    }
    fn sleep(&self, ms: u64) {
        if ms == 100 {
            // The child needs real time to handle TERM before the logical
            // grace period expires and the runner escalates.
            let deadline = Instant::now() + Duration::from_secs(60);
            while !self.marker.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(5));
        } else {
            self.inner.sleep(ms);
        }
    }
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.inner.boot_identity()
    }
    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.paired_sample()
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.reconcile_clock(clock)
    }
    fn deadline_after(&self, remaining: Duration) -> Option<Instant> {
        self.inner.deadline_after(remaining)
    }
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.boot_clock_evidence(operation_id)
    }
}

impl Drop for GracefulChild {
    fn drop(&mut self) {
        drop(self.0.take_stdin());
        let _ = wait_for_exit(&mut self.0, Duration::from_secs(2));
    }
}

#[test]
fn d10_graceful_round_signals_the_whole_tree() {
    for kill_minutes in [1, 0] {
        let data = tempfile::tempdir().unwrap();
        let project_dir = data.path().join("projects").join(PROJECT);
        std::fs::create_dir_all(&project_dir).unwrap();
        let global = open_file_store(FileStoreOptions {
            dir: data.path().to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        });
        let store = open_file_store(FileStoreOptions {
            dir: project_dir,
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        });
        let limits = JsonValue::Object(BTreeMap::from([(
            "runner".into(),
            JsonValue::Object(BTreeMap::from([
                ("stallMs".into(), number(1_000)),
                ("stall_kill_minutes".into(), number(kill_minutes)),
            ])),
        )]));
        global
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::from([
                        ("name".into(), text("stall fixture")),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        (
                            "policy".into(),
                            JsonValue::Object(BTreeMap::from([("limits".into(), limits)])),
                        ),
                    ]),
                },
            )
            .unwrap();
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: AGENT.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("name".into(), text("Sleeper")),
                        ("role".into(), text("worker")),
                        ("status".into(), text("BUSY")),
                        (
                            "currentTurn".into(),
                            JsonValue::Object(BTreeMap::from([(
                                "messageId".into(),
                                text(MESSAGE),
                            )])),
                        ),
                    ]),
                },
            )
            .unwrap();
        store
            .insert(
                "leases",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::from([
                        ("leaderId".into(), text(LEADER)),
                        ("epoch".into(), number(1)),
                        ("expiresAt".into(), text("2099-01-01T00:00:00.000Z")),
                        ("actor".into(), text("human:test")),
                        ("acquiredAt".into(), text("2026-01-01T00:00:00.000Z")),
                    ]),
                },
            )
            .unwrap();

        let marker = data.path().join("graceful-child-reaped");
        let clock = Arc::new(GraceClock {
            marker: marker.clone(),
            inner: wefton_process::clock::NativeClock,
        });
        let mut command = Command::new("sh");
        command
            .args(["-c", harness::stall_fixture::SCRIPT, "stall-graceful"])
            .arg(&marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut fixture = GracefulChild(ChildGuard::spawn(&mut command).unwrap());
        let child = &mut fixture.0;
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(60);
        let children = format!("/proc/{pid}/task/{pid}/children");
        let descendant = loop {
            let listed = std::fs::read_to_string(&children).unwrap();
            if let Some(pid) = listed.split_whitespace().next() {
                break pid.parse::<u32>().unwrap();
            }
            assert!(Instant::now() < deadline, "fixture child did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        let host = wefton_process::native_runner_host(None).unwrap();
        let started = host
            .process_start_identity(pid, Duration::from_secs(2))
            .unwrap()
            .unwrap();
        write_running_row(
            &store,
            &RunningRow {
                project_id: PROJECT.into(),
                agent_id: AGENT.into(),
                message_id: MESSAGE.into(),
                run_id: "stall-test-d10".into(),
                pid,
                process_started_at: Some(epoch_ms(started)),
                runtime: None,
                now_ms: epoch_ms(SystemTime::now()) - 65_000,
            },
        )
        .unwrap();

        let context = GlobalContext {
            data_dir: data.path().to_path_buf(),
            data_source: "flag".into(),
            project: Some(PROJECT.into()),
            actor: Some("human:test".into()),
            json_output: false,
            platform: "linux".into(),
        };
        let args = ["runner", "run", "--once"].map(str::to_owned);
        let result = wefton::runner_command::runner_with_clock(
            &args,
            &context,
            &mut Vec::new(),
            clock.clone(),
        )
        .unwrap();
        assert_eq!(result, wefton_cli::cli_output::ExitCode::Success);

        let kills = store
            .list("runner-audit", &|row| {
                row.fields.get("action") == Some(&text("runner.stall_killed"))
            })
            .unwrap();
        if kill_minutes == 0 || cfg!(feature = "stall-zero-b") {
            assert!(
                child.try_wait().unwrap().is_none(),
                "notice-only fixture exited early"
            );
            assert!(kills.is_empty(), "notice-only runner must not kill");
            assert_eq!(
                store.list("runner-running", &|_| true).unwrap().len(),
                1,
                "notice-only runner must retain the live row"
            );
            assert_eq!(
                store
                    .list("runner-escalation", &|row| {
                        row.fields.get("reason") == Some(&text("stall"))
                    })
                    .unwrap()
                    .len(),
                usize::from(!cfg!(feature = "stall-zero-b")),
                "production runner should send one stall notice"
            );
            drop(child.take_stdin());
            let exit = wait_for_exit(child, Duration::from_secs(5));
            let result = wefton::runner_command::runner_with_clock(
                &args,
                &context,
                &mut Vec::new(),
                clock.clone(),
            )
            .unwrap();
            assert_eq!(result, wefton_cli::cli_output::ExitCode::Success);
            assert!(
                store.list("runner-running", &|_| true).unwrap().is_empty(),
                "production runner retained the fixture row after input closed"
            );
            assert!(
                exit.expect("fixture did not exit after input closed")
                    .success()
            );
            assert!(!marker.exists(), "closing input did not send TERM");
        } else {
            assert!(
                wait_for_exit(child, Duration::from_secs(2)).is_some(),
                "parent is gone"
            );
            assert!(
                marker.exists(),
                "fixture descendant died in the graceful tree round before escalation"
            );
            assert_eq!(kills.len(), 1, "kill is audited once");
            assert_eq!(kills[0].fields.get("agent"), Some(&text(AGENT)));
            assert!(store.list("runner-running", &|_| true).unwrap().is_empty());
            let agent = store.get("agents", AGENT).unwrap().unwrap();
            assert_eq!(agent.fields.get("status"), Some(&text("IDLE")));
            assert!(!agent.fields.contains_key("currentTurn"));
        }
        assert!(!std::path::Path::new(&format!("/proc/{descendant}")).exists());
    }
}

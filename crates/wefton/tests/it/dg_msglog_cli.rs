#![cfg(target_os = "linux")]

use crate::harness::msglog::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

const PROJECT: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn text(value: &str) -> V {
    V::String(value.into())
}

fn days(n: i64) -> V {
    V::Number(JsonNumber::Signed(n))
}

fn rfc3339(now: SystemTime) -> String {
    let millis = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |span| span.as_millis().min(i64::MAX as u128) as i64);
    let days_total = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let seconds = (rem / 1000) as u64;
    let z = days_total + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        (rem % 1000) as u64,
    )
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new(extra_retention: &[(&str, V)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        std::fs::create_dir_all(root.join("projects").join(PROJECT).join("locks")).unwrap();
        let mut retention: BTreeMap<String, V> = [
            ("run_log_days", days(14)),
            ("temp_days", days(7)),
            ("reports_days", days(90)),
            ("reports_max_mb", days(200)),
            ("review_copies_retained_days", days(14)),
            ("review_copies_retained_max_mb", days(2048)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        for (key, value) in extra_retention {
            retention.insert(key.to_string(), value.clone());
        }
        let policy = V::Object(BTreeMap::from([(
            "limits".into(),
            V::Object(BTreeMap::from([("retention".into(), V::Object(retention))])),
        )]));
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::from([
                        ("name".into(), text("dg-msglog")),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        ("policy".into(), policy),
                    ]),
                },
            )
            .unwrap();
        let log = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_242_880,
        });
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "human:test",
            "test",
            &V::Null,
            &V::Null,
            &V::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        use wefton_state_ports::audit::AuditPort;
        log.append(&event, &mut |_| {}).unwrap();
        let project_store = Self::project_store_at(root.clone());
        for (id, role) in [("lead", "leader"), ("worker", "worker")] {
            project_store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields: BTreeMap::from([
                            ("projectId".into(), text(PROJECT)),
                            ("role".into(), text(role)),
                            ("status".into(), text("IDLE")),
                            ("name".into(), text(id)),
                            ("createdAt".into(), text("2026-01-02T00:00:00.000Z")),
                        ]),
                    },
                )
                .unwrap();
        }
        Self { _temp: temp, root }
    }

    fn project_store_at(root: PathBuf) -> impl StorePort {
        open_file_store(FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        })
    }

    fn project_store(&self) -> impl StorePort {
        Self::project_store_at(self.root.clone())
    }

    fn context(&self) -> wefton_feature_ports::commands::GlobalContext {
        wefton_feature_ports::commands::GlobalContext {
            data_dir: self.root.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    fn run_maintenance(&self) -> (wefton_cli::cli_output::ExitCode, Vec<serde_json::Value>) {
        let argv: Vec<String> = [
            "maintenance",
            "--only",
            "storage",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &self.context(), &mut out)
            .expect("maintenance handler");
        let lines = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (code, lines)
    }

    fn write_message(&self, id: &str, target: &str, at: SystemTime) {
        use wefton_contracts::proto_vocab::{DeliveryState, MessageType};
        let clock = Arc::new(SettableClock::new(at));
        let store = open_file_store(FileStoreOptions {
            dir: self.root.join("projects").join(PROJECT),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: self.root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_242_880,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&self.root).unwrap();
        let creds =
            wefton_host_state::signin_store::host_credential_store(&self.root, vec![]).unwrap();
        let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ));
        let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(RosterAgents);
        let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(
            state.clone(),
            agents.clone(),
            handles,
            clock.clone(),
        );
        let sender =
            wefton_messages::msg_send::message_sender(state.clone(), agents, tasks, clock.clone());
        let journal =
            wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone());
        let failures = wefton_messages::msg_failures::message_failures_store(state.clone(), clock);
        let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
            state, journal, failures,
        );
        wefton_messages::msg_send::send_message_with_id(
            &sender,
            &wefton_messages::msg_send::SendRequest {
                project_id: PROJECT.into(),
                from: "lead".into(),
                to: "worker".into(),
                message_type: MessageType::Info,
                body: BTreeMap::new(),
                task_id: None,
                response_required: false,
                idempotency_key: format!("key-{id}"),
                priority: None,
                context_policy: None,
                actor: "human:test".into(),
            },
            id,
        )
        .expect("production message writer send");
        let advance = |to: DeliveryState, outcome: Option<&str>| {
            wefton_messages::tasks_messages::recovery_settlement::advance_delivery(
                &settlement,
                id,
                "human:test",
                to,
                outcome,
            )
            .expect("production advance_delivery");
        };
        match target {
            "QUEUED" => {}
            "ACKNOWLEDGED" => {
                advance(DeliveryState::Routed, None);
                advance(DeliveryState::Injected, None);
                advance(DeliveryState::Acknowledged, None);
            }
            "FAILED" => advance(DeliveryState::Failed, Some("failed")),
            "EXPIRED" => advance(DeliveryState::Expired, Some("expired")),
            other => panic!("unsupported target state {other}"),
        }
    }
}

fn storage_part(lines: &[serde_json::Value]) -> &serde_json::Value {
    lines
        .iter()
        .find(|line| line["part"] == "storage")
        .expect("storage part")
}

#[test]
fn maintenance_dry_run_predicts_telemetry_pruning_without_writing() {
    let fixture = Fixture::new(&[]);
    let dir = fixture.root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = dir.join("telemetry.jsonl");
    let original = b"{\"attempt_id\":\"old\",\"recorded_at_ms\":1}\n{broken\n";
    std::fs::write(&journal, original).unwrap();
    let run = |dry: bool| {
        let mut cmd = crate::harness::ext::wefton_command();
        cmd.args([
            "maintenance",
            "--only",
            "storage",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ]);
        if dry {
            cmd.arg("--dry-run");
        }
        let output = cmd.arg("--data-dir").arg(&fixture.root).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let lines: Vec<serde_json::Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        storage_part(&lines)["dispatcher"]["telemetry"].clone()
    };
    let dry = run(true);
    assert_eq!(dry["pruned"], 1, "{dry}");
    assert_eq!(dry["kept"], 1, "{dry}");
    assert_eq!(std::fs::read(&journal).unwrap(), original);
    let actual = run(false);
    assert_eq!(actual, dry);
    let repeated = run(false);
    assert_eq!(repeated["pruned"], 0, "{repeated}");
    assert_eq!(repeated["kept"], 1, "{repeated}");
}

struct SettableClock {
    millis: AtomicU64,
}

impl SettableClock {
    fn new(at: SystemTime) -> Self {
        let millis = at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |span| span.as_millis().min(u64::MAX as u128) as u64);
        Self {
            millis: AtomicU64::new(millis),
        }
    }
}

impl wefton_execution_ports::clock::ClockPort for SettableClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.millis.load(Ordering::SeqCst))
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "settable clock reconciliation unavailable".into(),
            details: BTreeMap::new(),
        })
    }
}

struct RosterAgents;

impl wefton_feature_ports::agents::AgentService for RosterAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        Ok(["lead", "worker"]
            .iter()
            .map(|id| wefton_contracts::usage_records::UsageBinding {
                project_id: PROJECT.into(),
                runtime_or_route_id: "cli".into(),
                opaque_source_binding: String::new(),
                pool_model_associations: Vec::new(),
                selected_at: UNIX_EPOCH,
                assigned_at: None,
                statuses: BTreeMap::new(),
                agent_id: Some(id.to_string()),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            })
            .collect())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(Some("lead".into()))
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Ok(Box::new(HeldLock))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn leader_status(&self, _project_id: &str) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected roster service call");
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        panic!("unexpected roster service call");
    }
}

fn live_ids(store: &dyn StorePort, collection: &str) -> Vec<String> {
    let mut ids: Vec<String> = store
        .list(collection, &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    ids.sort();
    ids
}

#[test]
fn dg_msglog_cli_a1_archive_before_prune_and_wal_checkpoint() {
    let fixture = Fixture::new(&[]);
    let store = fixture.project_store();
    let now = SystemTime::now();
    let old_at = now - Duration::from_secs(30 * 3600);
    let old = rfc3339(old_at);
    let fresh_at = now - Duration::from_secs(3600);
    for (id, state) in [
        ("old-ack", "ACKNOWLEDGED"),
        ("old-failed", "FAILED"),
        ("old-expired", "EXPIRED"),
    ] {
        fixture.write_message(id, state, old_at);
    }
    fixture.write_message("fresh-ack", "ACKNOWLEDGED", fresh_at);
    fixture.write_message("queued", "QUEUED", old_at);
    fixture.write_message("referenced", "ACKNOWLEDGED", old_at);

    fixture.write_message(
        "old-prunable",
        "ACKNOWLEDGED",
        now - Duration::from_secs(10 * 86400),
    );
    insert(
        &store,
        "tasks",
        "open-task",
        vec![
            ("state", text("PENDING")),
            ("updatedAt", text(&old)),
            (
                "directiveSource",
                V::Object([("messageId".into(), text("referenced"))].into()),
            ),
        ],
    );

    let held = rusqlite::Connection::open(
        fixture
            .root
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    let _: i64 = held
        .query_row("SELECT COUNT(*) FROM records", [], |r| r.get(0))
        .unwrap();
    let (code, lines) = fixture.run_maintenance();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success, "{lines:?}");
    let storage = storage_part(&lines);
    assert_eq!(storage["ok"], true, "{lines:?}");
    let archive = &storage["project_records"]["messages_archive"];
    assert_eq!(archive["moved"], 4, "{archive:?}");
    assert_eq!(archive["pruned"], 1, "{archive:?}");
    assert_eq!(archive["skipped"], 0, "{archive:?}");
    assert_eq!(
        live_ids(&store, "messages"),
        ["fresh-ack", "queued", "referenced"],
        "{lines:?}"
    );
    assert_eq!(live_ids(&store, "messages-archive").len(), 3);
    assert!(store.get("messages", "old-ack").unwrap().is_some());
    assert_eq!(storage["compact"]["busy"], false, "{lines:?}");
    let wal = fixture
        .root
        .join("projects")
        .join(PROJECT)
        .join("wefton.db-wal");
    let wal_len = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
    drop(held);
    assert_eq!(wal_len, 0);
    let (code, lines) = fixture.run_maintenance();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success, "{lines:?}");
    let again = &storage_part(&lines)["project_records"]["messages_archive"];
    assert_eq!(again["moved"], 0, "{again:?}");
    assert_eq!(again["pruned"], 0, "{again:?}");
}

#[test]
fn dg_msglog_cli_fix3_archive_window_beats_live_prune() {
    let fixture = Fixture::new(&[
        ("message_archive_hours", days(720)),
        ("messages_days", days(7)),
    ]);
    let store = fixture.project_store();
    let now = SystemTime::now();
    fixture.write_message(
        "ten-day",
        "ACKNOWLEDGED",
        now - Duration::from_secs(10 * 86400),
    );
    fixture.write_message("fresh-ack", "ACKNOWLEDGED", now - Duration::from_secs(3600));
    let (code, lines) = fixture.run_maintenance();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success, "{lines:?}");
    let storage = storage_part(&lines);
    let archive = &storage["project_records"]["messages_archive"];
    assert_eq!(archive["moved"], 0, "{archive:?}");
    assert_eq!(
        storage["project_records"]["records"]["messages"]["pruned"], 0,
        "{lines:?}"
    );
    assert_eq!(live_ids(&store, "messages"), ["fresh-ack", "ten-day"]);
}

#[test]
fn dg_msglog_cli_fix3_failed_archive_keeps_live_messages() {
    let fixture = Fixture::new(&[]);
    let store = fixture.project_store();
    let now = SystemTime::now();
    let old_at = now - Duration::from_secs(10 * 86400);
    for id in ["old-terminal", "other-terminal"] {
        fixture.write_message(id, "ACKNOWLEDGED", old_at);
    }
    {
        let db = rusqlite::Connection::open(
            fixture
                .root
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        db.execute(
            "INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES('messages-archive','old-terminal','b','o')",
            [],
        )
        .unwrap();
    }
    let (_code, lines) = fixture.run_maintenance();
    let storage = storage_part(&lines);
    let archive = &storage["project_records"]["messages_archive"];
    assert_eq!(
        archive["reason"], "audit_predecessor_pending",
        "{archive:?}"
    );
    assert!(store.get("messages", "old-terminal").unwrap().is_some());
    assert!(store.get("messages", "other-terminal").unwrap().is_some());
}

#[test]
fn maintenance_keeps_messages_when_a_pending_audit_has_invalid_sources() {
    for body in [
        r#"{"sources":{}}"#,
        r#"{"sources":null}"#,
        r#"{"sources":false}"#,
        r#"{"sources":0}"#,
        r#"{"sources":"x"}"#,
        "{}",
        "{",
    ] {
        let fixture = Fixture::new(&[]);
        let old_at = SystemTime::now() - Duration::from_secs(10 * 86400);
        fixture.write_message("old-terminal", "ACKNOWLEDGED", old_at);
        let db = rusqlite::Connection::open(
            fixture
                .root
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        db.execute(
            "INSERT INTO records(collection,id,version,body,protected_pending) VALUES('audit-obligations','broken',1,?1,1)",
            [body],
        )
        .unwrap();
        drop(db);
        let (_code, lines) = fixture.run_maintenance();
        let archive = &storage_part(&lines)["project_records"]["messages_archive"];
        assert_eq!(
            archive["reason"], "audit_pending_sources_unavailable",
            "{body}: {lines:?}"
        );
        assert!(
            fixture
                .project_store()
                .get("messages", "old-terminal")
                .unwrap()
                .is_some()
        );
        let db = rusqlite::Connection::open(
            fixture
                .root
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        db.execute(
            "DELETE FROM records WHERE collection='audit-obligations' AND id='broken'",
            [],
        )
        .unwrap();
        drop(db);
        let (_code, resumed) = fixture.run_maintenance();
        assert_eq!(
            storage_part(&resumed)["project_records"]["messages_archive"]["moved"],
            1,
            "{body}: {resumed:?}"
        );
    }
}

#[test]
fn dg_msglog_cli_fix3_eligible_archived_then_gone_live() {
    let fixture = Fixture::new(&[]);
    let store = fixture.project_store();
    let now = SystemTime::now();
    fixture.write_message(
        "eligible",
        "ACKNOWLEDGED",
        now - Duration::from_secs(30 * 3600),
    );
    let (code, lines) = fixture.run_maintenance();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success, "{lines:?}");
    let archive = &storage_part(&lines)["project_records"]["messages_archive"];
    assert_eq!(archive["moved"], 1, "{archive:?}");
    assert_eq!(live_ids(&store, "messages"), Vec::<String>::new());
    assert_eq!(live_ids(&store, "messages-archive"), ["eligible"]);
}

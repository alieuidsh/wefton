//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c";
const WORKER: &str = "agent_9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c";
const SPARE_LEADER: &str = "agent_9d9d9d9d9d9d9d9d9d9d9d9d9d9d9d9d";
const HUMAN: &str = "human:test";
const RUNTIME: &str = "fixture.runtime";
const MODEL: &str = "fixture-model";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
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

fn seed_agent(store: &dyn StorePort, id: &str, role: &str) {
    seed(
        store,
        "agents",
        id,
        [
            ("projectId", text(PROJECT)),
            ("name", text(id)),
            ("role", text(role)),
            ("status", text("IDLE")),
            ("runtimePluginId", text("openai.codex")),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
            (
                "modelSelection",
                object([("model", text("route")), ("effort", text("route"))]),
            ),
        ],
    );
}

struct Fixture {
    _guard: tempfile::TempDir,
    data: PathBuf,
}

impl Fixture {
    fn spawnable(extra_agents: &[(&str, &str)]) -> Self {
        let guard = tempfile::tempdir().unwrap();
        let data = guard.path().join("data");
        std::fs::create_dir_all(data.join("locks")).unwrap();
        std::fs::create_dir_all(data.join("repo")).unwrap();
        std::fs::create_dir_all(data.join("runtimes")).unwrap();
        std::fs::write(
            data.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .unwrap();
        std::fs::write(
            data.join("runtimes/registry.json"),
            serde_json::json!({
                "version": 1,
                "runtimes": [{"id": RUNTIME, "state": "READY"}],
            })
            .to_string(),
        )
        .unwrap();
        {
            use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
            use wefton_storage::st_store::{
                FileStoreOptions, open_file_store, storage_state_ports,
            };
            let state = storage_state_ports(
                open_file_store(FileStoreOptions {
                    dir: data.clone(),
                    lock_timeout: std::time::Duration::from_secs(5),
                    max_cache_bytes: 0,
                }),
                open_audit_log(AuditLogOptions {
                    file: data.join(wefton_foundation::AUDIT_LOG_FILE),
                    lock_timeout: std::time::Duration::from_secs(5),
                    max_segment_bytes: 4096,
                }),
                Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap()),
                Box::new(
                    wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap(),
                ),
            );
            seed(
                state.store(),
                "projects",
                PROJECT,
                [
                    ("name", text("ru3 papercuts c")),
                    ("repo", text(data.join("repo").to_str().expect("repo path"))),
                    ("policyRevision", number(1)),
                    (
                        "policy",
                        object([(
                            "sandbox",
                            object([
                                ("runtime", text("bubblewrap")),
                                ("executable", text("/usr/bin/bwrap")),
                                ("image", text("name:tag")),
                                ("network", text("none")),
                            ]),
                        )]),
                    ),
                    ("createdAt", text("2026-01-01T00:00:00.000Z")),
                ],
            );
            seed(
                state.store(),
                "effect-authorization",
                "current",
                [
                    ("authorizationRevision", number(1)),
                    ("roleGrants", object([])),
                ],
            );
            seed(
                state.store(),
                "model-policy",
                "policy",
                [(
                    "catalog",
                    JsonValue::Array(vec![object([
                        ("model", text(MODEL)),
                        ("cli", text(RUNTIME)),
                        ("cliId", text(MODEL)),
                        ("efforts", JsonValue::Array(vec![text("high")])),
                    ])]),
                )],
            );
            let store = state.project_store(PROJECT).unwrap();
            for (id, role) in extra_agents {
                seed_agent(store, id, role);
            }
        }
        Self {
            _guard: guard,
            data,
        }
    }

    fn seed_extra(&self, extra_agents: &[(&str, &str)]) {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        let state = storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: self.data.clone(),
                lock_timeout: std::time::Duration::from_secs(5),
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: self.data.join(wefton_foundation::AUDIT_LOG_FILE),
                lock_timeout: std::time::Duration::from_secs(5),
                max_segment_bytes: 4096,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&self.data, vec![]).unwrap(),
            ),
        );
        let store = state.project_store(PROJECT).unwrap();
        for (id, role) in extra_agents {
            seed_agent(store, id, role);
        }
    }
}

fn backup_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "backup owner called with {argv:?}").expect("write");
    Ok(ExitCode::Success)
}

fn task_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "task owner called with {argv:?}").expect("write");
    Ok(ExitCode::Success)
}

fn version_stub(
    _: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "version owner").expect("write");
    Ok(ExitCode::Success)
}

fn context(data: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

fn run(
    data: &Path,
    args: &[&str],
) -> (
    Result<ExitCode, wefton_cli::compose::CompositionFailure>,
    String,
    String,
) {
    let argv: Vec<String> = args.iter().map(|word| word.to_string()).collect();
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context(data),
        version_stub as OutputHandler,
        &handlers,
        &mut out,
        &mut err,
    );
    (
        result,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

fn reason_of(failure: &wefton_cli::compose::CompositionFailure) -> Option<String> {
    match failure.cause.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.clone()),
        _ => None,
    }
}

fn success_of(result: Result<ExitCode, wefton_cli::compose::CompositionFailure>) -> ExitCode {
    result.map_err(|failure| failure.cause.message).unwrap()
}

fn spawn_leader(data: &Path, name: &str) -> String {
    let (result, out, err) = run(
        data,
        [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--name",
            name,
            "--role",
            "leader",
            "--task-title",
            "take the lead",
        ]
        .as_slice(),
    );
    match result {
        Ok(code) => assert_eq!(code, ExitCode::Success, "{err}"),
        Err(failure) => panic!(
            "spawn refused: reason={:?} message={} {out} {err}",
            reason_of(&failure),
            failure.cause.message,
        ),
    }
    out.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|value| {
            value
                .get("agentId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("spawn printed no agent id: {out} {err}"))
}

fn acquire(data: &Path, agent: &str) -> serde_json::Value {
    let (result, out, err) = run(
        data,
        [
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--actor",
            HUMAN,
            "--ttl",
            "3600",
        ]
        .as_slice(),
    );
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    serde_json::from_str(&out).unwrap()
}

fn retire(data: &Path, agent: &str) -> String {
    let (result, out, err) = run(
        data,
        [
            "agent",
            "retire",
            agent,
            "--actor",
            HUMAN,
            "--project",
            PROJECT,
        ]
        .as_slice(),
    );
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    assert!(out.contains("RETIRED"), "{out}");
    out
}

fn status(data: &Path) -> serde_json::Value {
    let (result, out, err) = run(data, &["leader", "status", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    serde_json::from_str(&out).unwrap()
}

fn lease_row(data: &Path) -> Option<wefton_state_ports::store::StoredRecord> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    state
        .project_store(PROJECT)
        .unwrap()
        .get("leases", PROJECT)
        .unwrap()
}

fn agent_row(data: &Path, id: &str) -> Option<wefton_state_ports::store::StoredRecord> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", id)
        .unwrap()
}

fn pin_clock() -> wefton_process::clock::WallNowPin {
    wefton_process::clock::pin_wall_now(SystemTime::now())
}

fn audit_events(data: &Path) -> Vec<(String, JsonValue)> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    let relay = wefton_storage::st_obligation_relay::relay_pending_obligations(&state).unwrap();
    assert!(
        relay.failed.is_empty() && relay.unreadable.is_empty(),
        "relay clean: {relay:?}"
    );
    state
        .audit()
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|record| (record.action, record.data))
        .collect()
}

#[test]
fn ru3_c_spawn_leader_after_retire() {
    let _pin = pin_clock();
    let fx = Fixture::spawnable(&[]);
    let first = spawn_leader(&fx.data, "lead-one");
    let taken = acquire(&fx.data, &first);
    assert_eq!(taken["epoch"], 1, "{taken}");
    assert_eq!(taken["leaderId"], first, "{taken}");
    retire(&fx.data, &first);
    let second = spawn_leader(&fx.data, "lead-two");
    assert_ne!(first, second, "the new leader is a new agent");
    let first_record = agent_row(&fx.data, &first).expect("retired agent record");
    let second_record = agent_row(&fx.data, &second).expect("new leader record");
    let created = first_record.fields.get("createdAt").expect("L1 createdAt");
    assert_eq!(
        first_record.fields.get("retiredAt"),
        Some(created),
        "retire observed the same instant as spawn"
    );
    assert_eq!(
        second_record.fields.get("createdAt"),
        Some(created),
        "the replacement spawn observed the same instant"
    );
    let current = status(&fx.data);
    assert_eq!(current["state"], "live", "{current}");
    assert_eq!(current["holderAgentId"], second, "{current}");
    assert_eq!(current["epoch"], 2, "{current}");
    let events = audit_events(&fx.data);
    let released = events
        .iter()
        .find(|(action, _)| action == "leader.released")
        .unwrap_or_else(|| panic!("a leader.released audit record: {events:?}"));
    let JsonValue::Object(data) = &released.1 else {
        panic!("released data is an object: {:?}", released.1);
    };
    assert_eq!(
        data.get("agentId"),
        Some(&text(&first)),
        "the record names the retired agent"
    );
    assert_eq!(
        data.get("epoch"),
        Some(&number(1)),
        "the record names the epoch"
    );
    assert!(
        events.iter().any(|(action, _)| action == "agent.retire"),
        "the retirement itself is still audited: {events:?}"
    );
}

#[test]
fn ru3_c_live_leader_blocks_and_worker_retire_keeps_lease() {
    let _pin = pin_clock();
    let fx = Fixture::spawnable(&[(WORKER, "worker")]);
    let first = spawn_leader(&fx.data, "lead-one");
    acquire(&fx.data, &first);
    let (result, out, err) = run(
        &fx.data,
        [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--name",
            "lead-two",
            "--role",
            "leader",
            "--task-title",
            "take the lead",
        ]
        .as_slice(),
    );
    let failure = result.expect_err("a live leader blocks a second one");
    assert_eq!(failure.cause.code, ErrorCode::Forbidden, "{err}");
    assert_eq!(
        reason_of(&failure).as_deref(),
        Some("leader_exists"),
        "{out} {err}"
    );
    let before = lease_row(&fx.data).expect("lease row");
    retire(&fx.data, WORKER);
    let after = lease_row(&fx.data).expect("lease row survives");
    assert_eq!(after.version, before.version, "no lease write happened");
    assert_eq!(
        after.fields.get("expiresAt"),
        before.fields.get("expiresAt"),
        "the expiry is unchanged"
    );
    assert_eq!(
        after.fields.get("epoch"),
        before.fields.get("epoch"),
        "the epoch is unchanged"
    );
    let current = status(&fx.data);
    assert_eq!(current["state"], "live", "{current}");
    assert_eq!(current["holderAgentId"], first, "{current}");
    assert_eq!(current["epoch"], 1, "{current}");
    retire(&fx.data, &first);
    let second = spawn_leader(&fx.data, "lead-two");
    assert_ne!(first, second, "the new leader is a new agent");
    let current = status(&fx.data);
    assert_eq!(current["holderAgentId"], second, "{current}");
    assert_eq!(current["epoch"], 2, "{current}");
}

#[test]
fn ru3_c_spawn_after_retire_keeps_not_current_leader() {
    let _pin = pin_clock();
    let fx = Fixture::spawnable(&[]);
    let first = spawn_leader(&fx.data, "lead-one");
    acquire(&fx.data, &first);
    retire(&fx.data, &first);
    let second = spawn_leader(&fx.data, "lead-two");
    fx.seed_extra(&[(SPARE_LEADER, "leader")]);
    let actor = format!("agent:{SPARE_LEADER}");
    let (result, out, err) = run(
        &fx.data,
        [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            actor.as_str(),
            "--name",
            "lead-three",
            "--role",
            "leader",
            "--task-title",
            "take the lead",
        ]
        .as_slice(),
    );
    let failure = result.expect_err("a non-leader actor cannot spawn");
    assert_eq!(failure.cause.code, ErrorCode::Forbidden, "{err}");
    assert_eq!(
        reason_of(&failure).as_deref(),
        Some("not_current_leader"),
        "{out} {err}"
    );
    let current = status(&fx.data);
    assert_eq!(current["holderAgentId"], second, "{current}");
    assert_eq!(current["epoch"], 2, "{current}");
}

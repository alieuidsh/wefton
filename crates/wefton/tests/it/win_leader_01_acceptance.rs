//! ACCEPTANCE:
//! `leader status/acquire/renew/release` through the installed dispatch on both
//! platforms: a seeded project plus a leader-role agent, then the full lease
//! cycle and the refusal reason codes through
//! `run_installed_command_with_handlers` (the same handler list `main.rs` uses).
//! Reverting the `leader` entry in `commands/leader.rs` to `linux_only` turns
//! every test below red with reason `linux_only`.

use std::path::{Path, PathBuf};
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_71000000000000000000000000000710";
const AGENT: &str = "agent_71000000000000000000000000000711";
const WORKER: &str = "agent_71000000000000000000000000000712";
const HUMAN: &str = "human:test";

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
        ],
    );
}

struct Fixture {
    _guard: tempfile::TempDir,
    data: PathBuf,
}

impl Fixture {
    fn seeded() -> Self {
        Self::seeded_with_roles(&[(AGENT, "leader")])
    }

    fn seeded_with_roles(agents: &[(&str, &str)]) -> Self {
        let guard = tempfile::tempdir().unwrap();
        let data = guard.path().join("data");
        std::fs::create_dir_all(data.join("locks")).unwrap();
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
                    ("name", text("Leader Windows")),
                    ("createdAt", text("2026-01-01T00:00:00.000Z")),
                ],
            );
            let store = state.project_store(PROJECT).unwrap();
            for (id, role) in agents {
                seed_agent(store, id, role);
            }
        }
        Self {
            _guard: guard,
            data,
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
        platform: std::env::consts::OS.into(),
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

fn acquire(fx: &Fixture) -> serde_json::Value {
    let (result, out, err) = run(
        &fx.data,
        [
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            AGENT,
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

#[test]
fn win_leader_01_status_reports_none_without_lease() {
    let fx = Fixture::seeded();
    let (result, out, err) = run(&fx.data, &["leader", "status", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["projectId"], PROJECT);
    assert_eq!(value["state"], "none");
    assert!(value["holderAgentId"].is_null(), "{out}");
    assert!(value["epoch"].is_null(), "{out}");
    assert_eq!(value["remainingSeconds"], 0);
}

#[test]
fn win_leader_01_acquire_takes_lease_and_status_reports_live() {
    let fx = Fixture::seeded();
    let taken = acquire(&fx);
    assert_eq!(taken["epoch"], 1, "{taken}");
    assert_eq!(taken["leaderId"], AGENT, "{taken}");
    assert!(
        taken["expiresAt"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "{taken}"
    );
    let (result, out, err) = run(&fx.data, &["leader", "status", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["projectId"], PROJECT);
    assert_eq!(value["state"], "live", "{out}");
    assert_eq!(value["holderAgentId"], AGENT, "{out}");
    assert_eq!(value["holderActor"], HUMAN, "{out}");
    assert_eq!(value["epoch"], 1, "{out}");
    assert!(value["remainingSeconds"].as_u64().unwrap_or(0) > 0, "{out}");
}

#[test]
fn win_leader_01_renew_extends_lease() {
    let fx = Fixture::seeded();
    let taken = acquire(&fx);
    let holder = format!("agent:{AGENT}");
    let (result, out, err) = run(
        &fx.data,
        [
            "leader",
            "renew",
            "--project",
            PROJECT,
            "--actor",
            holder.as_str(),
            "--ttl",
            "7200",
        ]
        .as_slice(),
    );
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let renewed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(renewed["epoch"], taken["epoch"], "{renewed}");
    assert_eq!(renewed["leaderId"], AGENT, "{renewed}");
    let taken_expiry = taken["expiresAt"].as_str().unwrap();
    let renewed_expiry = renewed["expiresAt"].as_str().unwrap();
    assert!(renewed_expiry > taken_expiry, "{taken} -> {renewed}");
    let (result, out, err) = run(&fx.data, &["leader", "status", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let status: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(status["expiresAt"], renewed["expiresAt"], "{out}");
}

#[test]
fn win_leader_01_release_clears_live_holder() {
    let fx = Fixture::seeded();
    acquire(&fx);
    let holder = format!("agent:{AGENT}");
    let (result, out, err) = run(
        &fx.data,
        [
            "leader",
            "release",
            "--project",
            PROJECT,
            "--actor",
            holder.as_str(),
        ]
        .as_slice(),
    );
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let released: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(released["leaderId"], AGENT, "{released}");
    let (result, out, err) = run(&fx.data, &["leader", "status", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::Success, "{err}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["state"], "expired", "{out}");
    assert_eq!(value["remainingSeconds"], 0, "{out}");
}

#[test]
fn win_leader_01_acquire_rejects_worker_role_with_stable_reason() {
    let fx = Fixture::seeded_with_roles(&[(AGENT, "leader"), (WORKER, "worker")]);
    let (result, _, err) = run(
        &fx.data,
        [
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            WORKER,
            "--actor",
            HUMAN,
        ]
        .as_slice(),
    );
    let failure = result.expect_err("a worker-role agent cannot lead");
    assert_eq!(failure.cause.code, ErrorCode::InvalidInput, "{err}");
    assert_eq!(
        reason_of(&failure).as_deref(),
        Some("not_leader_role"),
        "{err}"
    );
    assert!(
        failure
            .cause
            .message
            .contains("only a leader-role agent can lead"),
        "{err}"
    );
}

#[test]
fn win_leader_01_unknown_subcommand_is_usage_error() {
    wefton_testkit::test_lang::pin_process_lang();
    let fx = Fixture::seeded();
    let (result, out, err) = run(&fx.data, &["leader", "bogus", "--project", PROJECT]);
    assert_eq!(success_of(result), ExitCode::UsageError, "{err}");
    assert!(err.contains("unknown leader subcommand"), "{err}");
    assert!(out.is_empty(), "{out}");
}

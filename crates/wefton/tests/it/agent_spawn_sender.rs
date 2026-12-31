//! `agent spawn` settles the sender of the first turn before it creates anything.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::time::{Duration, SystemTime};
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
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
    let record = InsertRecord {
        id: id.into(),
        fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
    };
    store.insert(collection, &record).unwrap();
}

fn state(data: &Path) -> impl StatePorts {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    )
}

/// A project that can spawn: one ready runtime and one model.
/// The runtime is a real shipped id: the start check reads the
/// runtime's own role file, and a fixture id has none, so only the
/// leader (never role-gated) could spawn on it.
fn spawnable(data: &Path) {
    for dir in ["locks", "repo", "runtimes"] {
        std::fs::create_dir_all(data.join(dir)).unwrap();
    }
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
    let state = state(data);
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text("/usr/bin/bwrap")),
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    seed(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("spawn sender")),
            ("repo", text(data.join("repo").to_str().unwrap())),
            ("policyRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("policy", object([("sandbox", sandbox)])),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    seed(
        state.store(),
        "effect-authorization",
        "current",
        [
            (
                "authorizationRevision",
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("roleGrants", object([])),
        ],
    );
    let model = object([
        ("model", text("fixture-model")),
        ("cli", text("openai.codex")),
        ("cliId", text("fixture-model")),
        ("efforts", JsonValue::Array(vec![text("high")])),
    ]);
    seed(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(vec![model]))],
    );
}

fn unused(
    _: &[String],
    _: &GlobalContext,
    _: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    Ok(ExitCode::Success)
}

fn spawn(data: &Path, name: &str, role: &str, extra: &[&str]) -> Result<(), WeftonError> {
    let argv: Vec<String> = [
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--name",
        name,
        "--role",
        role,
        "--task-title",
        "first turn",
    ]
    .iter()
    .chain(extra)
    .map(|word| word.to_string())
    .collect();
    let context = GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers = wefton::installed_command_handlers(unused, unused);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        unused as OutputHandler,
        &handlers,
        &mut out,
        &mut err,
    )
    .map(|code| {
        assert_eq!(code, ExitCode::Success, "{}", String::from_utf8_lossy(&err));
    })
    .map_err(|failure| failure.cause)
}

fn agents(data: &Path) -> usize {
    state(data)
        .project_store(PROJECT)
        .unwrap()
        .list("agents", &|_| true)
        .unwrap()
        .len()
}

#[test]
fn spawn_with_an_unknown_sender_creates_no_agent() {
    let root = tempfile::tempdir().unwrap();
    spawnable(root.path());
    let error = spawn(root.path(), "lead-one", "leader", &["--from", "nobody"])
        .expect_err("no such sender");
    assert_eq!(
        error.details.get("reason"),
        Some(&text("ask_sender_unresolved")),
        "{}",
        error.message
    );
    assert_eq!(agents(root.path()), 0, "{}", error.message);
}

#[test]
fn person_spawns_after_the_leader_lease_ended() {
    let root = tempfile::tempdir().unwrap();
    spawnable(root.path());
    let start = SystemTime::now();
    {
        let _pin = wefton_process::clock::pin_wall_now(start);
        spawn(root.path(), "lead-one", "leader", &[]).expect("leader takes the lead");
    }
    let _pin = wefton_process::clock::pin_wall_now(start + Duration::from_secs(3600));
    spawn(root.path(), "reader-one", "researcher", &[]).expect("the leader seat still sends");
    assert_eq!(agents(root.path()), 2);
}

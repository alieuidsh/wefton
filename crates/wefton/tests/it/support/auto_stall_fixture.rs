use super::*;

pub(super) const RUNTIME: &str = "openai.codex";
pub(super) const WORKER: &str = "agent_90000000000000000000000000000901";
pub(super) const WORKER_NAME: &str = "Sleeper";
pub(super) const LEADER: &str = "agent_90000000000000000000000000000909";

pub(super) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(super) fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(super) fn store(f: &Fixture) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: f.data.join("projects").join(&f.project),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

pub(super) fn set_runner_limits(
    f: &Fixture,
    stall_ms: Option<u64>,
    stall_kill_minutes: Option<u64>,
    stall_kill_grace_ms: Option<u64>,
) {
    let global = open_file_store(FileStoreOptions {
        dir: f.data.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    global
        .update("projects", &f.project, None, &mut |row| {
            let policy = row
                .fields
                .get_mut("policy")
                .and_then(|policy| match policy {
                    JsonValue::Object(map) => Some(map),
                    _ => None,
                })
                .expect("project policy");
            let limits = policy
                .entry("limits".to_string())
                .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
            let limits = match limits {
                JsonValue::Object(map) => map,
                _ => panic!("limits object"),
            };
            let mut runner = BTreeMap::new();
            if let Some(ms) = stall_ms {
                runner.insert("stallMs".to_string(), num(ms));
            }
            if let Some(minutes) = stall_kill_minutes {
                runner.insert("stall_kill_minutes".to_string(), num(minutes));
            }
            if let Some(ms) = stall_kill_grace_ms {
                runner.insert("stallKillGraceMs".to_string(), num(ms));
            }
            limits.insert("runner".to_string(), JsonValue::Object(runner));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

pub(super) fn break_policy(f: &Fixture) {
    let global = open_file_store(FileStoreOptions {
        dir: f.data.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    global
        .update("projects", &f.project, None, &mut |row| {
            row.fields.insert("policy".into(), text("broken"));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn agent(
    store: &FileStore,
    f: &Fixture,
    id: &str,
    name: Option<&str>,
    runtime: Option<&str>,
    role: &str,
    status: &str,
    current_turn: Option<&str>,
) {
    let mut fields: BTreeMap<String, JsonValue> = [
        ("projectId".into(), text(&f.project)),
        ("role".into(), text(role)),
        ("status".into(), text(status)),
    ]
    .into_iter()
    .collect();
    if let Some(name) = name {
        fields.insert("name".into(), text(name));
    }
    if let Some(runtime) = runtime {
        fields.insert("runtimePluginId".into(), text(runtime));
    }
    if let Some(message) = current_turn {
        fields.insert(
            "currentTurn".into(),
            JsonValue::Object([("messageId".into(), text(message))].into_iter().collect()),
        );
    }
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

pub(super) fn lease_for(f: &Fixture, store: &FileStore, leader: &str) {
    let fields: BTreeMap<String, JsonValue> = [
        ("leaderId".into(), text(leader)),
        ("epoch".into(), num(1)),
        ("expiresAt".into(), text("2099-01-01T00:00:00.000Z")),
        ("actor".into(), text("human:test")),
        ("acquiredAt".into(), text("2026-01-01T00:00:00.000Z")),
    ]
    .into_iter()
    .collect();
    store
        .insert(
            "leases",
            &InsertRecord {
                id: f.project.clone(),
                fields,
            },
        )
        .unwrap();
}

pub(super) fn message(store: &FileStore, f: &Fixture, id: &str, to: &str, kind: &str, seq: u64) {
    let fields: BTreeMap<String, JsonValue> = [
        ("schema_version".into(), text("1")),
        ("message_id".into(), text(id)),
        ("project_id".into(), text(&f.project)),
        ("from".into(), text("human:test")),
        ("to".into(), text(to)),
        ("type".into(), text(kind)),
        (
            "body".into(),
            JsonValue::Object([("kind".into(), text(""))].into_iter().collect()),
        ),
        ("idempotency_key".into(), text(&format!("key-{id}"))),
        ("thread_id".into(), JsonValue::Null),
        ("correlation_id".into(), JsonValue::Null),
        ("priority".into(), text("normal")),
        ("response_required".into(), JsonValue::Bool(false)),
        ("contextPolicy".into(), JsonValue::Null),
        ("seq".into(), num(seq)),
        ("task_id".into(), JsonValue::Null),
        ("delivery_state".into(), text("QUEUED")),
        ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
        ("outcome".into(), JsonValue::Null),
    ]
    .into_iter()
    .collect();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

pub(super) fn message_delivery(store: &FileStore, id: &str) -> String {
    store
        .get("messages", id)
        .unwrap()
        .and_then(|row| match row.fields.get("delivery_state") {
            Some(JsonValue::String(state)) => Some(state.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

pub(super) fn register_child(
    store: &FileStore,
    f: &Fixture,
    agent_id: &str,
    message_id: &str,
    run_id: &str,
    pid: u32,
) {
    use wefton_execution_ports::runner_host::RunnerHostPort;
    let host = wefton_process::native_runner_host(None).unwrap();
    let started = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .expect("real child has a start identity")
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    wefton_agents::runner_svc::wake::write_running_row(
        store,
        &wefton_agents::runner_svc::wake::RunningRow {
            project_id: f.project.clone(),
            agent_id: agent_id.into(),
            message_id: message_id.into(),
            run_id: run_id.into(),
            pid,
            process_started_at: Some(started),
            runtime: Some(RUNTIME.into()),
            now_ms: now_ms(),
        },
    )
    .unwrap();
}

pub(super) fn age_running_row(store: &FileStore, f: &Fixture, agent_id: &str, idle_ms: u64) {
    let aged = now_ms().saturating_sub(idle_ms);
    let row_id = format!("{}:{agent_id}", f.project);
    let mut expected = store
        .get("runner-running", &row_id)
        .unwrap()
        .unwrap()
        .fields;
    for key in ["last_activity_ms", "last_activity_at"] {
        expected.insert(key.into(), num(aged));
    }
    store
        .update("runner-running", &row_id, None, &mut |row| {
            // Advance the idle duration without changing the session identity.
            for key in ["last_activity_ms", "last_activity_at"] {
                row.fields.insert(key.into(), num(aged));
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert_eq!(
        store
            .get("runner-running", &row_id)
            .unwrap()
            .unwrap()
            .fields,
        expected
    );
}

pub(super) fn stall_blockers(
    store: &FileStore,
    f: &Fixture,
) -> Vec<wefton_state_ports::store::StoredRecord> {
    store
        .list("runner-escalation", &|row| {
            row.id.starts_with(&format!("{}:stall:", f.project))
                && row.fields.get("reason") == Some(&text("stall"))
        })
        .unwrap()
}

pub(super) fn runner_audits(
    store: &FileStore,
    action: &str,
) -> Vec<wefton_state_ports::store::StoredRecord> {
    store
        .list("runner-audit", &|row| {
            row.fields.get("action") == Some(&text(action))
        })
        .unwrap()
}

pub(super) fn status_json(f: &Fixture) -> serde_json::Value {
    let status = f.run(&["runner", "status", "--json"]);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    serde_json::from_slice(&status.stdout).unwrap()
}

pub(super) fn run_once(f: &Fixture) {
    let once = f.run(&["runner", "run", "--once"]);
    assert!(
        once.status.success(),
        "{}",
        String::from_utf8_lossy(&once.stderr)
    );
}

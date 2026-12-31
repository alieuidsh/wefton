//! ACCEPTANCE: agents level, cross-platform.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::{agent_lifecycle as al, leadership as ld, lease_store as ls};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const LEADER: &str = "agent_c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const WORKER: &str = "agent_c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2";
const HUMAN: &str = "human:test";
const NOW_SECS: u64 = 1_700_000_000;

fn frozen_time() -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(NOW_SECS))
        .expect("fixture time")
}

struct FrozenClock(SystemTime);

impl ClockPort for FrozenClock {
    fn now(&self) -> SystemTime {
        self.0
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "frozen clock cannot reconcile".to_string(),
            details: BTreeMap::new(),
        })
    }
}

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(current) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&current) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o755));
                if let Ok(entries) = std::fs::read_dir(&current) {
                    for entry in entries.flatten() {
                        stack.push(entry.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}

struct TempRoot(std::path::PathBuf);

impl TempRoot {
    fn new(prefix: &str) -> Self {
        let parent = std::env::temp_dir();
        let pid = std::process::id();
        for suffix in 0..1000 {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!(
            "1000 fixture directories already exist for {prefix}-{pid} in {}",
            parent.display()
        )
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

struct Fixture {
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    lifecycle: al::AgentLifecycle,
    leadership: ld::Leadership,
    leases: ls::LeaseStore,
    _root: TempRoot,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn fixture(now: SystemTime) -> Fixture {
    let root = TempRoot::new("ru3-c-leader-retire");
    let dir = root.0.clone();
    std::fs::create_dir(dir.join("locks")).expect("locks dir");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: dir.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        },
    );
    let filesystem =
        wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).expect("filesystem");
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&dir, vec![]).expect("credentials");
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ));
    let clock = Arc::new(FrozenClock(now));
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        clock.clone(),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).expect("graph");
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let lifecycle = al::agent_lifecycle(
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles,
        registry,
        clock,
    );
    let leases = ls::lease_store(state.clone(), Duration::from_secs(60)).expect("leases");
    let leadership = ld::leadership(state.clone(), leases.clone());
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.to_string(),
                fields: [
                    ("name".to_string(), text("ru3c")),
                    ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .expect("seed project");
    Fixture {
        state,
        lifecycle,
        leadership,
        leases,
        _root: root,
    }
}

fn seed_agent(fixture: &Fixture, id: &str, role: &str) {
    let mut selection = BTreeMap::new();
    selection.insert("model".to_string(), text("route"));
    selection.insert("effort".to_string(), text("route"));
    fixture
        .state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "agents",
            &InsertRecord {
                id: id.to_string(),
                fields: [
                    ("projectId".to_string(), text(PROJECT)),
                    ("name".to_string(), text(id)),
                    ("role".to_string(), text(role)),
                    ("status".to_string(), text("IDLE")),
                    ("runtimePluginId".to_string(), text("openai.codex")),
                    ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
                    ("modelSelection".to_string(), JsonValue::Object(selection)),
                ]
                .into(),
            },
        )
        .expect("seed agent");
}

fn retire(agent: &str) -> al::RetireRequest {
    al::RetireRequest {
        agent: Some(agent.to_string()),
        actor: HUMAN.to_string(),
        project_id: Some(PROJECT.to_string()),
        keep_refs: false,
        keep_state: false,
    }
}

fn lease_row(fixture: &Fixture) -> Option<wefton_state_ports::store::StoredRecord> {
    fixture
        .state
        .project_store(PROJECT)
        .expect("project store")
        .get("leases", PROJECT)
        .expect("read lease")
}

fn relayed_actions(fixture: &Fixture) -> Vec<(String, JsonValue)> {
    let relay = wefton_storage::st_obligation_relay::relay_pending_obligations(&fixture.state)
        .expect("relay obligations");
    assert!(
        relay.failed.is_empty() && relay.unreadable.is_empty(),
        "relay clean: {relay:?}"
    );
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("read audit")
        .into_iter()
        .map(|record| (record.action, record.data))
        .collect()
}

fn epoch_of(row: &wefton_state_ports::store::StoredRecord) -> Option<u64> {
    match row.fields.get("epoch") {
        Some(JsonValue::Number(JsonNumber::Unsigned(epoch))) => Some(*epoch),
        _ => None,
    }
}

#[test]
fn ru3_papercuts_c_retire_holder_ends_lease_with_audit() {
    let now = frozen_time();
    let fixture = fixture(now);
    seed_agent(&fixture, LEADER, "leader");
    let taken = ld::acquire_leadership(
        &fixture.leadership,
        PROJECT,
        LEADER,
        HUMAN,
        Duration::from_secs(60),
        now,
    )
    .expect("acquire");
    assert_eq!(taken.epoch, 1);
    assert!(
        ls::live_leader(&fixture.leases, PROJECT, now)
            .expect("live leader")
            .is_some_and(|lease| lease.leader_id == LEADER),
        "lease is live before the retirement"
    );
    let result = al::retire_agent(&fixture.lifecycle, &retire(LEADER)).expect("retire");
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].agent.status,
        wefton_agents::agent_registry::AgentStatus::Retired
    );
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the retirement"
    );
    let row = lease_row(&fixture).expect("lease row survives");
    assert_eq!(epoch_of(&row), Some(1), "the epoch does not advance");
    let events = relayed_actions(&fixture);
    let released = events
        .iter()
        .find(|(action, _)| action == "leader.released")
        .expect("a leader.released audit record");
    let JsonValue::Object(data) = &released.1 else {
        panic!("released data is an object: {:?}", released.1);
    };
    assert_eq!(
        data.get("agentId"),
        Some(&text(LEADER)),
        "the record names the retired agent"
    );
    assert_eq!(
        data.get("epoch"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "the record names the epoch"
    );
    assert!(
        events.iter().any(|(action, _)| action == "agent.retire"),
        "the retirement itself is still audited"
    );
}

#[test]
fn ru3_papercuts_c_model_claim_retires_no_worker() {
    let now = frozen_time();
    let fixture = fixture(now);
    seed_agent(&fixture, LEADER, "leader");
    seed_agent(&fixture, WORKER, "worker");
    let mut request = retire(WORKER);
    request.actor = "model:atlas".to_string();
    let error = al::retire_agent(&fixture.lifecycle, &request).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
}

#[test]
fn ru3_papercuts_c_retire_non_holder_keeps_lease() {
    let now = frozen_time();
    let fixture = fixture(now);
    seed_agent(&fixture, LEADER, "leader");
    seed_agent(&fixture, WORKER, "worker");
    ld::acquire_leadership(
        &fixture.leadership,
        PROJECT,
        LEADER,
        HUMAN,
        Duration::from_secs(60),
        now,
    )
    .expect("acquire");
    let before = lease_row(&fixture).expect("lease row");
    al::retire_agent(&fixture.lifecycle, &retire(WORKER)).expect("retire worker");
    let after = lease_row(&fixture).expect("lease row survives");
    assert_eq!(after.version, before.version, "no lease write happened");
    assert_eq!(
        after.fields.get("expiresAt"),
        before.fields.get("expiresAt"),
        "the expiry is unchanged"
    );
    assert_eq!(epoch_of(&after), Some(1), "the epoch is unchanged");
    let live = ls::live_leader(&fixture.leases, PROJECT, now)
        .expect("live leader")
        .expect("the leader lease is still live");
    assert_eq!(live.leader_id, LEADER);
    assert_eq!(live.epoch, 1);
    let events = relayed_actions(&fixture);
    assert!(
        events.iter().all(|(action, _)| action != "leader.released"),
        "retiring a worker writes no lease-end record: {events:?}"
    );
}

#[test]
fn ru3_papercuts_c_retire_without_lease_changes_no_lease() {
    let now = frozen_time();
    let fixture = fixture(now);
    seed_agent(&fixture, LEADER, "leader");
    al::retire_agent(&fixture.lifecycle, &retire(LEADER)).expect("retire");
    assert_eq!(
        lease_row(&fixture),
        None,
        "no lease row appears out of a retirement"
    );
    let events = relayed_actions(&fixture);
    assert!(
        events.iter().all(|(action, _)| action != "leader.released"),
        "no lease-end record without a lease: {events:?}"
    );
    assert!(
        events.iter().any(|(action, _)| action == "agent.retire"),
        "the retirement itself is still audited"
    );
}

#[test]
fn ru3_papercuts_c_retire_expired_holder_releases_lease() {
    let acquired_at = frozen_time();
    let retired_at = acquired_at
        .checked_add(Duration::from_secs(3600))
        .expect("retire time");
    let fixture = fixture(retired_at);
    seed_agent(&fixture, LEADER, "leader");
    ld::acquire_leadership(
        &fixture.leadership,
        PROJECT,
        LEADER,
        HUMAN,
        Duration::from_secs(60),
        acquired_at,
    )
    .expect("acquire");
    let before = lease_row(&fixture).expect("lease row");
    al::retire_agent(&fixture.lifecycle, &retire(LEADER)).expect("retire");
    let after = lease_row(&fixture).expect("lease row survives");
    // An expired lease of the retiring holder is released too: without the
    // flag, acting as the retired agent would revive its own lead.
    assert!(
        after.version > before.version,
        "retiring an expired holder writes the lease"
    );
    assert_eq!(
        after.fields.get("released"),
        Some(&JsonValue::Bool(true)),
        "the expired lease is released: {:?}",
        after.fields
    );
    let events = relayed_actions(&fixture);
    assert!(
        events.iter().any(|(action, _)| action == "leader.released"),
        "a lease-end record for an expired lease: {events:?}"
    );
    assert!(
        events.iter().any(|(action, _)| action == "agent.retire"),
        "the retirement itself is still audited"
    );
}

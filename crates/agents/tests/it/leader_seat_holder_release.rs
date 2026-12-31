//! ACCEPTANCE: leader-seat holder renew and release (agents level, cross-platform)
//!
//! Only the recorded holder agent renews and releases the seat. The recorded
//! granting or transferring actor grants no holder power, so a human
//! operates on any seat through the explicit operator path, which always
//! leaves an audit record. Old stored leases without the holder field treat
//! the leader id as the holder.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::{agent_lifecycle as al, leadership as ld, lease_store as ls};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3";
const LEADER: &str = "agent_d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3";
const WORKER: &str = "agent_d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
const HOLDER: &str = "human:holder";
const OTHER: &str = "human:other";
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
        for suffix in 0u64.. {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        unreachable!("fixture directory names exhausted")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

struct Fixture {
    leadership: ld::Leadership,
    leases: ls::LeaseStore,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    _root: TempRoot,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn fixture(now: SystemTime) -> Fixture {
    let root = TempRoot::new("leader-seat-holder");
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
    let _lifecycle = al::agent_lifecycle(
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
                    ("name".to_string(), text("leaders")),
                    ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .expect("seed project");
    for (id, role) in [(LEADER, "leader"), (WORKER, "worker")] {
        let mut selection = BTreeMap::new();
        selection.insert("model".to_string(), text("route"));
        selection.insert("effort".to_string(), text("route"));
        state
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
    Fixture {
        leadership,
        leases,
        state,
        _root: root,
    }
}

fn acquire_as(fixture: &Fixture, actor: &str, now: SystemTime) {
    ld::acquire_leadership(
        &fixture.leadership,
        PROJECT,
        LEADER,
        actor,
        Duration::from_secs(60),
        now,
    )
    .expect("acquire");
}

fn reason_of(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

/// The bilingual note of the operator audit record for `action`, if one was
/// recorded.
fn operator_note(fixture: &Fixture, action: &str) -> Option<String> {
    fixture
        .state
        .audit()
        .read_tail(50, &mut |_| {})
        .expect("read audit")
        .into_iter()
        .filter(|record| record.action == action)
        .filter_map(|record| match record.data {
            JsonValue::Object(data) => {
                if data.get("operator") == Some(&JsonValue::Bool(true)) {
                    match data.get("note") {
                        Some(JsonValue::String(note)) => Some(note.clone()),
                        _ => None,
                    }
                } else {
                    None
                }
            }
            _ => None,
        })
        .next()
}

/// A lease in the old stored format: no holder field, only the leader id and
/// the recorded actor.
fn insert_old_format_lease(fixture: &Fixture, now: SystemTime) {
    use wefton_foundation::core_error::JsonNumber;
    let expires = now.checked_add(Duration::from_secs(60)).expect("expiry");
    fixture
        .state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.to_string(),
                fields: [
                    ("leaderId".to_string(), text(LEADER)),
                    ("actor".to_string(), text(HOLDER)),
                    (
                        "epoch".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("acquiredAt".to_string(), text(&ls::lease_time_text(now))),
                    ("expiresAt".to_string(), text(&ls::lease_time_text(expires))),
                ]
                .into(),
            },
        )
        .expect("insert old-format lease");
}

#[test]
fn human_releases_only_through_operator_path() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    // The granting human holds no holder power: a plain release is refused.
    let error = ld::release_leadership(&fixture.leadership, PROJECT, HOLDER, now)
        .expect_err("a plain human release must be refused");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    // The explicit operator path releases any seat and records it.
    let released = ld::release_leadership_as_operator(&fixture.leadership, PROJECT, HOLDER, now)
        .expect("the operator releases the seat");
    assert_eq!(released.leader_id, LEADER);
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the release"
    );
    let note = operator_note(&fixture, "leader.released").expect("operator audit record");
    assert!(
        note.contains("released the leader seat") && note.contains("釋放"),
        "the audit record carries the bilingual line: {note}"
    );
}

#[test]
fn human_cannot_renew_holder_agent_renews() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let later = now.checked_add(Duration::from_secs(30)).expect("later");
    let error = ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        HOLDER,
        Duration::from_secs(120),
        later,
    )
    .expect_err("a human renewal must be refused");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    let renewed = ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{LEADER}"),
        Duration::from_secs(120),
        later,
    )
    .expect("the holder agent renews the seat");
    assert_eq!(renewed.leader_id, LEADER);
    assert_eq!(
        renewed.expires_at,
        later.checked_add(Duration::from_secs(120)).expect("expiry"),
        "the renewal extends the expiry from the renewal time"
    );
}

#[test]
fn other_human_still_cannot_release() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let error = ld::release_leadership(&fixture.leadership, PROJECT, OTHER, now)
        .expect_err("a stranger must not release the seat");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    assert!(
        ls::live_leader(&fixture.leases, PROJECT, now)
            .expect("live leader")
            .is_some_and(|lease| lease.leader_id == LEADER),
        "the lease stays live after the refused release"
    );
}

#[test]
fn old_holder_agent_cannot_release_after_transfer() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let request = ls::TransferRequest {
        actor: format!("agent:{LEADER}"),
        target_agent_id: WORKER.to_string(),
        expected_epoch: 1,
    };
    let transferred =
        ld::transfer_leadership(&fixture.leadership, PROJECT, &request, now).expect("transfer");
    assert_eq!(transferred.leader_id, WORKER);
    // The transfer initiator is the recorded actor but no longer holds the
    // seat, so it must stay fenced out.
    let error = ld::release_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{LEADER}"),
        now,
    )
    .expect_err("the old holder stays fenced out after transfer");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    assert!(
        ls::live_leader(&fixture.leases, PROJECT, now)
            .expect("live leader")
            .is_some_and(|lease| lease.leader_id == WORKER),
        "the transferred lease stays live after the refused release"
    );
}

#[test]
fn operator_release_after_transfer_releases_the_judged_generation() {
    // The write releases the lease that was judged (holder and epoch
    // as one generation), never a successor. After LEADER hands the seat to
    // WORKER, a person operating on the seat releases WORKER's lease at its
    // epoch, with the operator note; the released view names the new holder.
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let request = ls::TransferRequest {
        actor: format!("agent:{LEADER}"),
        target_agent_id: WORKER.to_string(),
        expected_epoch: 1,
    };
    let transferred =
        ld::transfer_leadership(&fixture.leadership, PROJECT, &request, now).expect("transfer");
    assert_eq!(transferred.epoch, 2);
    let released = ld::release_leadership_as_operator(&fixture.leadership, PROJECT, HOLDER, now)
        .expect("operator releases the judged seat");
    assert_eq!(released.leader_id, WORKER);
    assert_eq!(released.epoch, 2);
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the release"
    );
}

#[test]
fn holder_agent_release_still_works() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    ld::release_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{LEADER}"),
        now,
    )
    .expect("the holder agent releases the seat");
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the release"
    );
}

#[test]
fn human_operator_transfer_hands_seat_to_target() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let transferred =
        ld::transfer_leadership_as_operator(&fixture.leadership, PROJECT, HOLDER, WORKER, 1, now)
            .expect("transfer");
    assert_eq!(transferred.leader_id, WORKER);
    let note = operator_note(&fixture, "leadership.transfer").expect("operator audit record");
    assert!(
        note.contains("transferred the leader seat") && note.contains("移交"),
        "the audit record carries the bilingual line: {note}"
    );
    // The initiator holds nothing after the handover.
    let error = ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        HOLDER,
        Duration::from_secs(60),
        now,
    )
    .expect_err("the initiator must not renew after transfer");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    // The new holder renews; the old holder stays fenced out.
    ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{WORKER}"),
        Duration::from_secs(60),
        now,
    )
    .expect("the new holder renews the seat");
    let error = ld::release_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{LEADER}"),
        now,
    )
    .expect_err("the old holder stays fenced out after transfer");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    // The human still operates through the operator path.
    ld::release_leadership_as_operator(&fixture.leadership, PROJECT, HOLDER, now)
        .expect("the operator releases the seat");
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the release"
    );
}

#[test]
fn human_transfer_without_operator_path_is_refused() {
    let now = frozen_time();
    let fixture = fixture(now);
    acquire_as(&fixture, HOLDER, now);
    let request = ls::TransferRequest {
        actor: HOLDER.to_string(),
        target_agent_id: WORKER.to_string(),
        expected_epoch: 1,
    };
    let error = ld::transfer_leadership(&fixture.leadership, PROJECT, &request, now)
        .expect_err("a human transfer without the operator path must be refused");
    assert_eq!(reason_of(&error), Some("operator_required"));
    assert!(
        ls::live_leader(&fixture.leases, PROJECT, now)
            .expect("live leader")
            .is_some_and(|lease| lease.leader_id == LEADER),
        "the lease stays with its holder after the refused transfer"
    );
}

#[test]
fn live_holder_may_use_operator_paths_others_refused() {
    let now = frozen_time();
    let seat = fixture(now);
    acquire_as(&seat, HOLDER, now);
    let holder = format!("agent:{LEADER}");
    let worker = format!("agent:{WORKER}");
    for error in [
        ld::release_leadership_as_operator(&seat.leadership, PROJECT, &worker, now)
            .expect_err("a worker must not use the operator release"),
        ld::transfer_leadership_as_operator(&seat.leadership, PROJECT, &worker, WORKER, 1, now)
            .expect_err("a worker must not use the operator transfer"),
    ] {
        assert_eq!(reason_of(&error), Some("leader_required"));
        assert!(error.message.contains(LEADER), "{}", error.message);
    }
    assert!(
        ls::live_leader(&seat.leases, PROJECT, now)
            .expect("live leader")
            .is_some_and(|lease| lease.leader_id == LEADER),
        "the lease stays live after the refused operator calls"
    );
    ld::release_leadership_as_operator(&seat.leadership, PROJECT, &holder, now)
        .expect("the live holder uses the operator release");
    assert!(
        ls::live_leader(&seat.leases, PROJECT, now)
            .expect("live leader")
            .is_none(),
        "the operator release ends the lease"
    );
    // A fresh seat: the live holder transfers through the operator path.
    let second = fixture(now);
    acquire_as(&second, HOLDER, now);
    let view =
        ld::transfer_leadership_as_operator(&second.leadership, PROJECT, &holder, WORKER, 1, now)
            .expect("the live holder uses the operator transfer");
    assert_eq!(view.leader_id, WORKER);
}

#[test]
fn old_format_lease_denies_recorded_human() {
    let now = frozen_time();
    let fixture = fixture(now);
    insert_old_format_lease(&fixture, now);
    // The recorded human is not the holder: renew and plain release refuse.
    let error = ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        HOLDER,
        Duration::from_secs(60),
        now,
    )
    .expect_err("the recorded human must not renew an old-format lease");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    let error = ld::release_leadership(&fixture.leadership, PROJECT, HOLDER, now)
        .expect_err("the recorded human must not release an old-format lease");
    assert_eq!(reason_of(&error), Some("not_lease_holder"));
    // The leader id stays the holder.
    ld::renew_leadership(
        &fixture.leadership,
        PROJECT,
        &format!("agent:{LEADER}"),
        Duration::from_secs(60),
        now,
    )
    .expect("the holder agent renews an old-format lease");
}

#[test]
fn old_format_lease_allows_operator_release() {
    let now = frozen_time();
    let fixture = fixture(now);
    insert_old_format_lease(&fixture, now);
    let released = ld::release_leadership_as_operator(&fixture.leadership, PROJECT, HOLDER, now)
        .expect("the operator releases an old-format lease");
    assert_eq!(released.leader_id, LEADER);
    assert_eq!(
        ls::live_leader(&fixture.leases, PROJECT, now).expect("live leader"),
        None,
        "no live leader at the same clock time after the release"
    );
    let note = operator_note(&fixture, "leader.released").expect("operator audit record");
    assert!(
        note.contains("released the leader seat") && note.contains("釋放"),
        "the audit record carries the bilingual line: {note}"
    );
}

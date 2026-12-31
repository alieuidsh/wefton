use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::intake::IntakeState;
use wefton_service::intake_core::{
    DecisionAudit, IntakeRecord, intake_decision_bound_ms, is_effective, is_stale_pending,
};

fn record() -> IntakeRecord {
    let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
    IntakeRecord {
        id: "s1".into(),
        project_id: "p1".into(),
        name: "skill".into(),
        decision: IntakeState::Pending,
        proposed_by: "agent:a".into(),
        decided_by: None,
        decided_at: None,
        expires_at: now,
        created_at: now,
        updated_at: now,
        rationale: None,
        decision_event_id: None,
        decision_action: None,
        decision_audit: None,
    }
}

#[test]
fn f1_intake_core_decision_bound_is_5000_ms() {
    assert_eq!(intake_decision_bound_ms(), 5_000);
}

#[test]
fn f1_intake_core_stale_pending_past_expiry() {
    let mut r = record();
    let now = r.expires_at;
    r.expires_at = now - Duration::from_secs(1);
    assert_eq!((is_stale_pending(&r, 30, now),), (true,));
}

#[test]
fn f1_intake_core_pending_before_expiry_not_stale() {
    let mut r = record();
    let now = r.expires_at;
    r.expires_at = now + Duration::from_secs(1);
    assert_eq!((is_stale_pending(&r, 30, now),), (false,));
}

#[test]
fn f1_intake_core_non_pending_never_stale() {
    let mut r = record();
    let now = r.expires_at;
    r.expires_at = now - Duration::from_secs(86_400);
    r.decision = IntakeState::Approved;
    assert_eq!((is_stale_pending(&r, 30, now),), (false,));
}

#[test]
fn f1_intake_core_approved_durable_is_effective() {
    let mut r = record();
    r.decision = IntakeState::Approved;
    r.decision_audit = Some(DecisionAudit::Durable);
    assert_eq!((is_effective(&r),), (true,));
}

#[test]
fn f1_intake_core_approved_audit_pending_ineffective() {
    let mut r = record();
    r.decision = IntakeState::Approved;
    r.decision_audit = Some(DecisionAudit::Pending);
    assert_eq!((is_effective(&r),), (false,));
}

#[test]
fn f1_intake_core_approved_no_audit_marker_ineffective() {
    let mut r = record();
    r.decision = IntakeState::Approved;
    assert_eq!((is_effective(&r),), (false,));
}

#[test]
fn f1_intake_core_non_approved_never_effective() {
    let mut r = record();
    r.decision_audit = Some(DecisionAudit::Durable);
    for decision in [
        IntakeState::Pending,
        IntakeState::Denied,
        IntakeState::Expired,
        IntakeState::Revoked,
    ] {
        r.decision = decision;
        assert_eq!((is_effective(&r),), (false,));
    }
}

#[test]
fn f1_stale_expiry_one_millisecond_below_now() {
    let mut r = record();
    let now = r.expires_at;
    r.expires_at = now - Duration::from_millis(1);
    assert_eq!((is_stale_pending(&r, 30, now),), (true,));
}

#[test]
fn f1_intake_core_stale_pending_at_expiry_instant() {
    let r = record();
    assert_eq!((is_stale_pending(&r, 30, r.expires_at),), (true,));
}

#[test]
fn f1_stale_expiry_one_millisecond_above_now() {
    let mut r = record();
    let now = r.expires_at;
    r.expires_at = now + Duration::from_millis(1);
    assert_eq!((is_stale_pending(&r, 30, now),), (false,));
}

#[test]
fn f1_stale_expiry_at_unix_epoch() {
    let mut r = record();
    r.expires_at = UNIX_EPOCH;
    assert_eq!((is_stale_pending(&r, 30, UNIX_EPOCH),), (true,));
}

#[test]
fn f1_stale_expiry_before_unix_epoch() {
    let mut r = record();
    r.expires_at = UNIX_EPOCH - Duration::from_secs(1);
    assert_eq!((is_stale_pending(&r, 30, UNIX_EPOCH),), (true,));
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;
use wefton_state_ports::{audit, credentials, filesystem, store};

type Result<T> = std::result::Result<T, WeftonError>;
fn unused<T>() -> Result<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: String::new(),
        details: BTreeMap::new(),
    })
}
#[derive(Default)]
struct Fake {
    events: Mutex<Vec<JsonValue>>,
    stored: Mutex<Option<store::StoredRecord>>,
    collections: Mutex<Vec<String>>,
    lock_release_failure: Mutex<bool>,
}
impl store::StatePorts for Fake {
    fn store(&self) -> &dyn store::StorePort {
        self
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        unused()
    }
}
impl audit::AuditPort for Fake {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn append(
        &self,
        event: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        self.events
            .lock()
            .unwrap()
            .push(audit::sanitized_audit_event_value(event).clone());
        Ok(audit::AuditRecord {
            seq: 1,
            ts: SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        unused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        unused()
    }
}
impl store::StorePort for Fake {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<store::StoredRecord>> {
        self.collections.lock().unwrap().push(collection.into());
        Ok(self
            .stored
            .lock()
            .unwrap()
            .clone()
            .filter(|r| (collection == "skills" || collection == "mcp-servers") && r.id == id))
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        unused()
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        unused()
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut stored = self.stored.lock().unwrap();
        let record = stored.as_mut().unwrap();
        assert!(matches!(collection, "skills" | "mcp-servers"));
        assert_eq!(record.id, id);
        assert_eq!(Some(record.version), expected);
        mutator(record)?;
        record.version += 1;
        Ok(store::DurableCommit {
            value: record.clone(),
        })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        unused()
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<store::DurableCommit<bool>> {
        unused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        unused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        unused()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        Ok(Box::new(FakeLock(
            *self.lock_release_failure.lock().unwrap(),
        )))
    }
}
impl filesystem::FilesystemPort for Fake {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &Path) -> Result<filesystem::EntryStat> {
        unused()
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf> {
        unused()
    }
    fn readable_dir(&self, _: &Path) -> Result<bool> {
        unused()
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn filesystem::PinnedEntry>> {
        unused()
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        unused()
    }
}
impl credentials::CredentialPort for Fake {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        unused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        unused()
    }
}

struct FakeLock(bool);
impl store::AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<()> {
        if self.0 {
            return unused();
        }
        Ok(())
    }
}

struct FakeAgents;
impl wefton_feature_ports::agents::AgentService for FakeAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>> {
        unused()
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>> {
        Ok(Some("leader".into()))
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>> {
        unused()
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>> {
        unused()
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>> {
        unused()
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>> {
        unused()
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn resolve_agent_id(&self, _reference: &str, _project_id: Option<&str>) -> Result<String> {
        unused()
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue> {
        unused()
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue> {
        unused()
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue> {
        unused()
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn wait_run(&self, _run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue> {
        unused()
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn request_status(&self, _project_id: &str, _request_message_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue> {
        unused()
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize> {
        unused()
    }
}

#[test]
fn f1_intake_core_complete_evidence_emits_once() {
    use wefton_service::intake_core::{IntakeCollection, complete_decision_evidence, intake_core};
    let mut r = record();
    r.decision = IntakeState::Approved;
    r.decided_by = Some("human:A".into());
    r.decision_audit = Some(DecisionAudit::Pending);
    r.decision_event_id = Some("evt_1".into());
    r.decision_action = Some("skill.decide".into());
    let string = |s: &str| JsonValue::String(s.into());
    let fields = BTreeMap::from([
        ("projectId".into(), string("p1")),
        ("name".into(), string("skill")),
        ("decision".into(), string("APPROVED")),
        ("proposedBy".into(), string("agent:a")),
        ("decidedBy".into(), string("human:A")),
        ("expiresAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("createdAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("updatedAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("decisionEventId".into(), string("evt_1")),
        ("decisionAction".into(), string("skill.decide")),
        ("decisionAudit".into(), string("pending")),
    ]);
    let fake = Arc::new(Fake::default());
    *fake.stored.lock().unwrap() = Some(store::StoredRecord {
        id: r.id.clone(),
        version: 1,
        fields,
    });
    let core = intake_core(
        fake.clone(),
        Arc::new(FakeAgents),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let result = complete_decision_evidence(&core, IntakeCollection::Skills, &r).unwrap();
    r.decision_audit = Some(DecisionAudit::Durable);
    assert_eq!(result, r);
    assert_eq!(
        fake.stored
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .fields
            .get("decisionAudit"),
        Some(&string("durable"))
    );
    {
        let events = fake.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        let JsonValue::Object(event) = &events[0] else {
            panic!("event shape")
        };
        assert_eq!(event.get("action"), Some(&string("skill.decide")));
        let Some(JsonValue::Object(data)) = event.get("data") else {
            panic!("data shape")
        };
        assert_eq!(data.get("decisionEventId"), Some(&string("evt_1")));
    }
    let second = complete_decision_evidence(&core, IntakeCollection::Skills, &result).unwrap();
    assert_eq!(second, result);
    assert_eq!(fake.events.lock().unwrap().len(), 1);
}

fn operation_fixture(decision: &str) -> (Arc<Fake>, wefton_service::intake_core::IntakeCore) {
    let string = |s: &str| JsonValue::String(s.into());
    let fake = Arc::new(Fake::default());
    *fake.stored.lock().unwrap() = Some(store::StoredRecord {
        id: "s1".into(),
        version: 1,
        fields: BTreeMap::from([
            ("projectId".into(), string("p1")),
            ("name".into(), string("skill")),
            ("decision".into(), string(decision)),
            ("proposedBy".into(), string("agent:a")),
            ("expiresAt".into(), string("1970-01-12T13:48:20.000Z")),
            ("createdAt".into(), string("1970-01-12T13:46:40.000Z")),
            ("updatedAt".into(), string("1970-01-12T13:46:40.000Z")),
        ]),
    });
    let core = wefton_service::intake_core::intake_core(
        fake.clone(),
        Arc::new(FakeAgents),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    (fake, core)
}

#[test]
fn m1_decider_human_and_current_leader_pass() {
    let (_, core) = operation_fixture("PENDING");
    for principal in ["human:A", "agent:leader", "human:é"] {
        assert_eq!(
            wefton_service::intake_core::require_decider(&core, "p1", principal, "skill.decide"),
            Ok(())
        );
    }
    assert!(
        wefton_service::intake_core::require_decider(&core, "p1", "model:atlas", "skill.decide")
            .is_err()
    );
}

#[test]
fn m1_decider_refuses_nonleader_and_invalid_principal() {
    let (_, core) = operation_fixture("PENDING");
    let err =
        wefton_service::intake_core::require_decider(&core, "p1", "agent:worker", "skill.decide")
            .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        err.details.get("agentId"),
        Some(&JsonValue::String("worker".into()))
    );
    let err = wefton_service::intake_core::require_decider(&core, "p1", "invalid", "skill.decide")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    for principal in ["", "   "] {
        let err =
            wefton_service::intake_core::require_decider(&core, "p1", principal, "skill.decide")
                .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn m1_rationale_boundary_passes() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    for rationale in [None, Some(""), Some("valid"), Some("   "), Some("é")] {
        let (_, core) = operation_fixture("PENDING");
        let result = decide_intake(
            &core,
            IntakeCollection::Skills,
            "s1",
            "human:A",
            IntakeState::Approved,
            rationale,
            UNIX_EPOCH + Duration::from_secs(1_000_000),
        );
        assert_eq!(result.unwrap().rationale.as_deref(), rationale);
    }
    let (_, core) = operation_fixture("PENDING");
    let limit = "x".repeat(1999);
    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some(&limit),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .unwrap();
    assert_eq!(result.rationale.as_deref(), Some(limit.as_str()));
    let (_, core) = operation_fixture("PENDING");
    let limit = "x".repeat(2000);
    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some(&limit),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .unwrap();
    assert_eq!(result.rationale.as_deref(), Some(limit.as_str()));
}

#[test]
fn m1_rationale_over_limit_is_invalid() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (_, core) = operation_fixture("PENDING");
    let note = "x".repeat(2001);
    let err = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some(&note),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.details, BTreeMap::new());
}

fn expected_operation(state: IntakeState, action: &str, event_id: String) -> IntakeRecord {
    let mut expected = record();
    expected.expires_at += Duration::from_secs(100);
    expected.decision = state;
    expected.decided_by = Some("human:A".into());
    expected.decided_at = Some(UNIX_EPOCH + Duration::from_secs(1_000_000));
    expected.rationale = Some("reason".into());
    expected.decision_event_id = Some(event_id);
    expected.decision_action = Some(action.into());
    expected.decision_audit = Some(DecisionAudit::Durable);
    expected
}

fn expected_fields(decision: &str, action: &str, event_id: &str) -> BTreeMap<String, JsonValue> {
    let s = |value: &str| JsonValue::String(value.into());
    BTreeMap::from([
        ("projectId".into(), s("p1")),
        ("name".into(), s("skill")),
        ("decision".into(), s(decision)),
        ("proposedBy".into(), s("agent:a")),
        ("expiresAt".into(), s("1970-01-12T13:48:20.000Z")),
        ("createdAt".into(), s("1970-01-12T13:46:40.000Z")),
        ("updatedAt".into(), s("1970-01-12T13:46:40.000Z")),
        ("decidedBy".into(), s("human:A")),
        ("decidedAt".into(), s("1970-01-12T13:46:40.000Z")),
        ("rationale".into(), s("reason")),
        ("decisionEventId".into(), s(event_id)),
        ("decisionAction".into(), s(action)),
        ("decisionAudit".into(), s("durable")),
    ])
}

#[test]
fn m1_decide_returns_and_stores_approved_record() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (fake, core) = operation_fixture("PENDING");
    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .unwrap();
    let event_id = result.decision_event_id.clone().unwrap();
    assert!(event_id.starts_with("evt_"));
    assert_eq!(
        result,
        expected_operation(IntakeState::Approved, "skill.decide", event_id.clone())
    );
    let stored = fake.store().get("skills", "s1").unwrap().unwrap();
    assert_eq!(stored.id, "s1");
    assert_eq!(stored.version, 3);
    assert_eq!(
        stored.fields,
        expected_fields("APPROVED", "skill.decide", &event_id)
    );
}

#[test]
fn m1_revoke_returns_and_stores_revoked_record() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (fake, core) = operation_fixture("APPROVED");
    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .unwrap();
    let event_id = result.decision_event_id.clone().unwrap();
    assert!(event_id.starts_with("evt_"));
    assert_eq!(
        result,
        expected_operation(IntakeState::Revoked, "skill.revoke", event_id.clone())
    );
    let stored = fake.store().get("skills", "s1").unwrap().unwrap();
    assert_eq!(stored.id, "s1");
    assert_eq!(stored.version, 3);
    assert_eq!(
        stored.fields,
        expected_fields("REVOKED", "skill.revoke", &event_id)
    );
}

#[test]
fn m1_names_select_collections_and_actions() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    for (collection, expected_collection, expected_action) in [
        (IntakeCollection::Skills, "skills", "skill.decide"),
        (IntakeCollection::McpServers, "mcp-servers", "mcp.decide"),
    ] {
        let (fake, core) = operation_fixture("PENDING");
        let result = decide_intake(
            &core,
            collection,
            "s1",
            "human:A",
            IntakeState::Approved,
            None,
            UNIX_EPOCH + Duration::from_secs(1_000_000),
        )
        .unwrap();
        assert_eq!(result.decision_action.as_deref(), Some(expected_action));
        assert!(
            fake.collections
                .lock()
                .unwrap()
                .iter()
                .all(|name| name == expected_collection)
        );
    }
}

#[test]
fn project_lock_release_failure_wins_over_intake_body_result() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    for principal in ["caller", "human:A"] {
        let (fake, core) = operation_fixture("PENDING");
        *fake.lock_release_failure.lock().unwrap() = true;
        let error = decide_intake(
            &core,
            IntakeCollection::Skills,
            "s1",
            principal,
            IntakeState::Approved,
            None,
            UNIX_EPOCH + Duration::from_secs(1_000_000),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("lock_release_failed".into()))
        );
    }
}

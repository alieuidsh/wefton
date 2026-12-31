use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::approval_rules::ApprovalOutcome;
use wefton_policy_rules::final_deny::{FinalDenyContext, GuardDecision};
use wefton_service::guarded_write::*;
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
    log: Mutex<Vec<String>>,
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
    fn get(&self, _: &str, _: &str) -> Result<Option<store::StoredRecord>> {
        unused()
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
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        unused()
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
        unused()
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
struct Guard {
    state: Arc<Fake>,
    name: &'static str,
    outcome: Option<ApprovalOutcome>,
}
impl FinalDenyGuard for Guard {
    fn evaluate(&self, _: &FinalDenyContext) -> Result<GuardDecision> {
        self.state.log.lock().unwrap().push(self.name.to_string());
        Ok(GuardDecision {
            outcome: self.outcome.clone(),
        })
    }
}
struct ErrorGuard;
impl FinalDenyGuard for ErrorGuard {
    fn evaluate(&self, _: &FinalDenyContext) -> Result<GuardDecision> {
        unused()
    }
}
struct Entry {
    state: Arc<Fake>,
    calls: usize,
    bytes: Vec<u8>,
    permissions: u32,
    fail: bool,
}
impl wefton_state_ports::filesystem::RenameDestination for Entry {}

impl filesystem::OwnedEntry for Entry {
    fn identity(&self) -> filesystem::EntryIdentity {
        filesystem::EntryIdentity {
            device: 0,
            inode: 0,
            birth_time: SystemTime::UNIX_EPOCH,
            kind: filesystem::EntryKind::File,
        }
    }
    fn write(&mut self, bytes: &[u8], permissions: u32) -> Result<()> {
        self.state.log.lock().unwrap().push("entry.write".into());
        self.calls += 1;
        if self.fail {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: String::new(),
                details: BTreeMap::from([("reason".into(), JsonValue::String("EUNSAFE".into()))]),
            });
        }
        self.bytes = bytes.to_vec();
        self.permissions = permissions;
        Ok(())
    }
    fn rename(
        &mut self,
        _: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<()> {
        unused()
    }
    fn remove(self: Box<Self>) -> Result<()> {
        unused()
    }
}
fn context() -> FinalDenyContext {
    FinalDenyContext {
        action: "write".into(),
        scope: None,
        session_id: None,
        session_generation: None,
        latched_denial: false,
        session_denial: false,
    }
}
fn audit_entry() -> FileChangeAudit {
    FileChangeAudit {
        project_id: "P".into(),
        actor: "agent:w1".into(),
        agent_id: "w1".into(),
        approval_id: Some("appr_1".into()),
        paths: vec!["out/a.txt".into()],
        reason: Some("denied".into()),
    }
}
fn entry(state: &Arc<Fake>) -> Entry {
    Entry {
        state: state.clone(),
        calls: 0,
        bytes: Vec::new(),
        permissions: 0,
        fail: false,
    }
}
fn writer(state: &Arc<Fake>, guards: GuardRegistry) -> GuardedWriter {
    guarded_writer(
        state.clone(),
        guards,
        Arc::new(wefton_foundation::redact::held_value_registry()),
    )
}
fn add(
    registry: &mut GuardRegistry,
    state: &Arc<Fake>,
    name: &'static str,
    outcome: Option<ApprovalOutcome>,
) {
    register_guard(
        registry,
        Box::new(Guard {
            state: state.clone(),
            name,
            outcome,
        }),
    );
}
fn check_event(state: &Fake) {
    let events = state.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    let JsonValue::Object(event) = &events[0] else {
        panic!("event shape")
    };
    assert_eq!(
        event.get("actor"),
        Some(&JsonValue::String("agent:w1".into()))
    );
    assert_eq!(
        event.get("action"),
        Some(&JsonValue::String("session.write_outside_change".into()))
    );
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data shape")
    };
    assert_eq!(data.get("projectId"), Some(&JsonValue::String("P".into())));
    assert_eq!(data.get("agentId"), Some(&JsonValue::String("w1".into())));
    assert_eq!(
        data.get("approvalId"),
        Some(&JsonValue::String("appr_1".into()))
    );
    assert_eq!(
        data.get("paths"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            "out/a.txt".into()
        )]))
    );
    assert_eq!(
        data.get("reason"),
        Some(&JsonValue::String("denied".into()))
    );
}
#[test]
fn recheck_refusal_no_guards_unlatched() {
    let state = Arc::new(Fake::default());
    assert_eq!(
        recheck_refusal(&writer(&state, guard_registry()), &context()).unwrap(),
        wefton_policy_rules::final_deny::FinalDenyEvaluation {
            refused: false,
            latched: false,
        }
    );
}
#[test]
fn w226a_recheck_runs_every_guard_in_order() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(&mut guards, &state, "G1", None);
    add(&mut guards, &state, "G2", Some(ApprovalOutcome::Deny));
    add(&mut guards, &state, "G3", None);
    let result = recheck_refusal(&writer(&state, guards), &context()).unwrap();
    assert!(result.refused);
    assert_eq!(*state.log.lock().unwrap(), ["G1", "G2", "G3"]);
}
#[test]
fn w226d_keep_denied_write_written_and_audited_l13() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(&mut guards, &state, "guard", Some(ApprovalOutcome::Deny));
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guards),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0o600);
    check_event(&state);
}
#[test]
fn w226d_allowed_write_writes_bytes_once() {
    let state = Arc::new(Fake::default());
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guard_registry()),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0o600);
    check_event(&state);
}
#[test]
fn w226d_keep_guard_runs_before_write_l13() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(
        &mut guards,
        &state,
        "guard.evaluate",
        Some(ApprovalOutcome::Deny),
    );
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guards),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(
        *state.log.lock().unwrap(),
        ["guard.evaluate", "entry.write"]
    );
}
#[test]
fn w226d_write_error_propagates_eunsafe() {
    let state = Arc::new(Fake::default());
    let mut target = entry(&state);
    target.fail = true;
    assert_eq!(
        guarded_write(
            &writer(&state, guard_registry()),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: String::new(),
            details: BTreeMap::from([("reason".into(), JsonValue::String("EUNSAFE".into()))]),
        })
    );
    assert_eq!(target.calls, 1);
}

#[test]
fn guarded_write_registered_abstaining_guard_allows_write() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(&mut guards, &state, "guard.evaluate", None);
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guards),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(
        *state.log.lock().unwrap(),
        ["guard.evaluate", "entry.write"]
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0o600);
    check_event(&state);
}

#[test]
fn guarded_write_empty_bytes_are_forwarded() {
    let state = Arc::new(Fake::default());
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guard_registry()),
            &context(),
            &audit_entry(),
            &mut target,
            b"",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"");
    assert_eq!(target.permissions, 0o600);
}

#[test]
fn guarded_write_zero_permissions_are_forwarded() {
    let state = Arc::new(Fake::default());
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guard_registry()),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0);
}

#[test]
fn duplicate_registered_guards_each_run() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(&mut guards, &state, "guard", None);
    add(&mut guards, &state, "guard", None);
    let result = recheck_refusal(&writer(&state, guards), &context()).unwrap();
    assert!(!result.refused);
    assert_eq!(*state.log.lock().unwrap(), ["guard", "guard"]);
}

#[test]
fn guarded_write_duplicate_guards_each_run() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(&mut guards, &state, "guard", None);
    add(&mut guards, &state, "guard", None);
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guards),
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(
        *state.log.lock().unwrap(),
        ["guard", "guard", "entry.write"]
    );
    assert_eq!(target.calls, 1);
}

#[test]
fn w226d_latched_context_keeps_write_l13() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    add(
        &mut guards,
        &state,
        "guard",
        Some(ApprovalOutcome::AllowOnce),
    );
    let mut ctx = context();
    ctx.latched_denial = true;
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer(&state, guards),
            &ctx,
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0o600);
    check_event(&state);
}

#[test]
fn guard_error_abstains_and_keeps_write_l13() {
    let state = Arc::new(Fake::default());
    let mut guards = guard_registry();
    register_guard(&mut guards, Box::new(ErrorGuard));
    let writer = writer(&state, guards);
    let evaluation = recheck_refusal(&writer, &context()).unwrap();
    assert_eq!(
        evaluation,
        wefton_policy_rules::final_deny::FinalDenyEvaluation {
            refused: false,
            latched: false,
        }
    );
    let mut target = entry(&state);
    assert_eq!(
        guarded_write(
            &writer,
            &context(),
            &audit_entry(),
            &mut target,
            b"hello",
            0o600,
        ),
        Ok(())
    );
    assert_eq!(target.calls, 1);
    assert_eq!(target.bytes, b"hello");
    assert_eq!(target.permissions, 0o600);
    check_event(&state);
}

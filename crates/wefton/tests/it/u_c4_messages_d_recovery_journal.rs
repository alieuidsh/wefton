use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    CommittedRevision, EffectEvidence, RecoveryFlushRequest, RecoveryFlushStatus,
};
use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::tasks_messages::recovery_journal::{
    DispatchIntent, RecoveryJournal, StagedReply, commit_dispatch_intent, dispatch_intents,
    flush_bound_ms, flush_journal, local_write_bound_ms, record_effect, recovery_journal,
    stage_reply, staged_replies, suspend_flush_bound_ms,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

type Res<T> = Result<T, WeftonError>;
type Commit<T> = Res<DurableCommit<T>>;

const PROJECT: &str = "project-1";

fn failure(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn unsupported() -> WeftonError {
    failure(ErrorCode::IoError, "fake port does not serve this call")
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct FakeStore {
    records: Mutex<BTreeMap<String, StoredRecord>>,
    refused_writes: Mutex<u32>,
    refusal: Mutex<String>,
    commits: Mutex<u32>,
}

impl FakeStore {
    fn refuse(&self, writes: u32, message: &str) {
        *locked(&self.refused_writes) = writes;
        *locked(&self.refusal) = message.to_string();
    }

    fn count(&self) -> usize {
        locked(&self.records).len()
    }

    fn commits(&self) -> u32 {
        *locked(&self.commits)
    }

    fn version_of(&self, id: &str) -> Option<u64> {
        locked(&self.records).get(id).map(|rec| rec.version)
    }

    fn check_write(&self) -> Res<()> {
        let mut left = locked(&self.refused_writes);
        if *left > 0 {
            *left -= 1;
            let message = locked(&self.refusal).clone();
            return Err(failure(ErrorCode::IoError, &message));
        }
        Ok(())
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Commit<()> {
        use wefton_state_ports::store::{AuditedChange, validate_audited_batch};
        validate_audited_batch(changes, obligations)?;
        self.check_write()?;
        let mut records = locked(&self.records);
        let mut next = records.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { record, .. } => {
                    if next.contains_key(&record.id) {
                        return Err(failure(ErrorCode::Conflict, "record exists"));
                    }
                    next.insert(
                        record.id.clone(),
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { record, .. } => {
                    let old = next
                        .get(&record.id)
                        .ok_or_else(|| failure(ErrorCode::NotFound, "record absent"))?;
                    if old.version != record.version {
                        return Err(failure(ErrorCode::Conflict, "revision conflict"));
                    }
                    let mut changed = record.clone();
                    changed.version += 1;
                    next.insert(changed.id.clone(), changed);
                }
                _ => return Err(unsupported()),
            }
        }
        for obligation in obligations {
            if next.contains_key(&obligation.key) {
                return Err(failure(ErrorCode::Conflict, "audit key exists"));
            }
            next.insert(
                obligation.key.clone(),
                StoredRecord {
                    id: obligation.key.clone(),
                    version: 1,
                    fields: BTreeMap::from([
                        (
                            "event".into(),
                            wefton_state_ports::audit::sanitized_audit_event_value(
                                &obligation.event,
                            )
                            .clone(),
                        ),
                        (
                            "after_seq".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                0,
                            )),
                        ),
                    ]),
                },
            );
        }
        *records = next;
        *locked(&self.commits) += 1;
        Ok(DurableCommit { value: () })
    }
    // One batch, one commit, like the file store: the settlement stage
    // commits its row together with its open row, so the fake
    // must take a batch the same way or no test could stage at all.
    fn commit_batch(&self, changes: &[wefton_state_ports::store::AuditedChange]) -> Commit<()> {
        use wefton_state_ports::store::AuditedChange;
        self.check_write()?;
        let mut records = locked(&self.records);
        let mut next = records.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { record, .. } => {
                    if next.contains_key(&record.id) {
                        return Err(failure(ErrorCode::Conflict, "record exists"));
                    }
                    next.insert(
                        record.id.clone(),
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { record, .. } => {
                    let old = next
                        .get(&record.id)
                        .ok_or_else(|| failure(ErrorCode::NotFound, "record absent"))?;
                    if old.version != record.version {
                        return Err(failure(ErrorCode::Conflict, "revision conflict"));
                    }
                    let mut changed = record.clone();
                    changed.version += 1;
                    next.insert(changed.id.clone(), changed);
                }
                _ => return Err(unsupported()),
            }
        }
        *records = next;
        *locked(&self.commits) += 1;
        Ok(DurableCommit { value: () })
    }
    fn get(&self, _c: &str, id: &str) -> Res<Option<StoredRecord>> {
        Ok(locked(&self.records).get(id).cloned())
    }

    fn list(&self, _c: &str, keep: &dyn Fn(&StoredRecord) -> bool) -> Res<Vec<StoredRecord>> {
        let records = locked(&self.records);
        let kept = records.values().filter(|rec| keep(rec));
        Ok(kept.cloned().collect())
    }

    fn insert(&self, _c: &str, record: &InsertRecord) -> Commit<StoredRecord> {
        self.check_write()?;
        let mut records = locked(&self.records);
        if records.contains_key(&record.id) {
            return Err(failure(ErrorCode::Conflict, "record already exists"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(record.id.clone(), stored.clone());
        *locked(&self.commits) += 1;
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        _c: &str,
        id: &str,
        expected: Option<u64>,
        mutate: &mut dyn FnMut(&mut StoredRecord) -> Res<Option<StoredRecord>>,
    ) -> Commit<StoredRecord> {
        self.check_write()?;
        let mut records = locked(&self.records);
        let Some(current) = records.get(id).cloned() else {
            return Err(failure(ErrorCode::NotFound, "record is absent"));
        };
        if expected.is_some_and(|v| v != current.version) {
            return Err(failure(ErrorCode::Conflict, "revision conflict"));
        }
        let mut working = current.clone();
        let replacement = mutate(&mut working)?;
        let mut next = replacement.unwrap_or(working);
        next.version = current.version + 1;
        records.insert(id.to_string(), next.clone());
        *locked(&self.commits) += 1;
        Ok(DurableCommit { value: next })
    }

    fn update_many(&self, _c: &str, _p: &[VersionedPatch]) -> Commit<Vec<StoredRecord>> {
        Err(unsupported())
    }

    fn delete(&self, _c: &str, _id: &str, _expected_version: Option<u64>) -> Commit<bool> {
        Err(unsupported())
    }

    fn prune(&self, _c: &str, _p: &dyn Fn(&StoredRecord) -> bool, _dry: bool) -> Res<Vec<String>> {
        Err(unsupported())
    }

    fn archive_and_prune(
        &self,
        _c: &str,
        _a: &str,
        _p: &dyn Fn(&StoredRecord) -> bool,
        _s: &mut dyn FnMut(&StoredRecord) -> Res<InsertRecord>,
    ) -> Commit<Vec<String>> {
        Err(unsupported())
    }

    fn acquire_file_lock(&self, _f: &Path, _o: &LockOptions) -> Res<Box<dyn AdvisoryLock>> {
        Ok(Box::new(wefton_testkit::FakeAdvisoryLock::new()))
    }
}

struct FakeAudit;

impl AuditPort for FakeAudit {
    fn read_tail(&self, _n: usize, _r: &mut dyn FnMut(u64)) -> Res<Vec<AuditRecord>> {
        Err(unsupported())
    }

    fn read_since(&self, _s: u64, _r: &mut dyn FnMut(u64)) -> Res<Vec<AuditRecord>> {
        Err(unsupported())
    }

    fn append(&self, _e: &SanitizedAuditEvent, _r: &mut dyn FnMut(u64)) -> Res<AuditRecord> {
        Err(unsupported())
    }

    fn verify(&self, _o: &AuditVerifyOptions, _r: &mut dyn FnMut(u64)) -> Res<AuditVerification> {
        Err(unsupported())
    }

    fn archive(
        &self,
        _q: &AuditArchiveRequest,
        _r: &mut dyn FnMut(u64),
    ) -> Res<AuditArchiveResult> {
        Err(unsupported())
    }
}

struct FakeFilesystem;

impl FilesystemPort for FakeFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _p: &Path) -> Res<EntryStat> {
        Err(unsupported())
    }

    fn real_path(&self, _p: &Path) -> Res<PathBuf> {
        Err(unsupported())
    }

    fn readable_dir(&self, _p: &Path) -> Res<bool> {
        Err(unsupported())
    }

    fn checked_path(&self, _p: &Path, _missing: bool) -> Res<Box<dyn PinnedEntry>> {
        Err(unsupported())
    }

    fn acquire(&self, _r: &AcquisitionRequest) -> Res<Box<dyn FilesystemBoundary>> {
        Err(unsupported())
    }
}

struct FakeCredentials;

impl CredentialPort for FakeCredentials {
    fn save(&self, _c: &UsageLaunchContext, _v: &[u8]) -> Commit<CredentialReference> {
        Err(unsupported())
    }

    fn acquire(
        &self,
        _r: &CredentialReference,
        _c: &UsageLaunchContext,
    ) -> Res<Box<dyn CredentialLease>> {
        Err(unsupported())
    }
}

#[derive(Default)]
struct FakePorts {
    store: FakeStore,
}

impl StatePorts for FakePorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        &FakeAudit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &FakeFilesystem
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &FakeCredentials
    }

    fn project_store(&self, _project_id: &str) -> Res<&dyn StorePort> {
        Ok(&self.store)
    }
}

fn setup() -> (Arc<FakePorts>, RecoveryJournal) {
    let ports = Arc::new(FakePorts::default());
    let journal = recovery_journal(ports.clone());
    (ports, journal)
}

fn envelope(request_id: &str) -> Envelope {
    Envelope {
        schema_version: "1".to_string(),
        message_id: format!("msg-{request_id}"),
        project_id: PROJECT.to_string(),
        from: "agent-a".to_string(),
        to: "agent-b".to_string(),
        message_type: MessageType::Answer,
        body: BTreeMap::new(),
        idempotency_key: format!("idem-{request_id}"),
        task_id: Some("task-1".to_string()),
        thread_id: None,
        correlation_id: Some(request_id.to_string()),
        priority: MessagePriority::Normal,
        response_required: false,
        context_policy: Some(ContextPolicy::Continue),
    }
}

fn staged(request_id: &str, owner_epoch: u64) -> StagedReply {
    StagedReply {
        reply: envelope(request_id),
        request_id: request_id.to_string(),
        run_id: format!("run-{request_id}"),
        owner_epoch,
        finalized: false,
    }
}

fn error_code<T>(result: Res<T>) -> Option<ErrorCode> {
    result.err().map(|error| error.code)
}

fn revision_of(result: Res<CommittedRevision>) -> Option<u64> {
    result.ok().map(|rev| rev.revision)
}

fn staged_count(journal: &RecoveryJournal) -> Option<usize> {
    let list = staged_replies(journal, PROJECT).ok();
    list.map(|items| items.len())
}

fn intent_count(journal: &RecoveryJournal, work: &str) -> Option<usize> {
    let work_ids = vec![work.to_string()];
    let list = dispatch_intents(journal, &work_ids).ok();
    list.map(|items| items.len())
}

fn intent(attempt_id: &str) -> DispatchIntent {
    DispatchIntent {
        message_id: "msg-1".to_string(),
        request_id: "req-1".to_string(),
        run_id: "run-1".to_string(),
        turn_id: "turn-1".to_string(),
        attempt_id: attempt_id.to_string(),
        owner_epoch: 1,
        revisions: Vec::new(),
        effect: EffectEvidence::NotSent,
        requested: Default::default(),
    }
}

#[test]
fn f8_retry_staged_reply() {
    let (ports, journal) = setup();
    let reply = staged("req-8", 3);
    let io = Some(ErrorCode::IoError);
    ports.store.refuse(1, "lock_timeout");
    let refused = error_code(stage_reply(&journal, &reply));
    assert_eq!(refused, io);
    assert_eq!(staged_count(&journal), Some(0));
    assert_eq!(ports.store.count(), 0);
    let revision = revision_of(stage_reply(&journal, &reply));
    assert_eq!(revision, Some(1));
    let listed = staged_replies(&journal, PROJECT).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == reply, "original ids kept");
    assert_eq!(ports.store.commits(), 1);
    assert_eq!(intent_count(&journal, "req-8"), Some(0));
}

#[test]
fn f11_interrupted_intent_write() {
    let (ports, journal) = setup();
    let io = Some(ErrorCode::IoError);
    let kill = "killed before write-intent-bytes";

    let first = staged("req-new", 1);
    ports.store.refuse(1, kill);
    let killed = error_code(stage_reply(&journal, &first));
    assert_eq!(killed, io);
    assert_eq!(ports.store.count(), 0);
    assert_eq!(staged_count(&journal), Some(0));

    let old = staged("req-old", 1);
    assert_eq!(revision_of(stage_reply(&journal, &old)), Some(1));
    ports.store.refuse(1, kill);
    let newer = staged("req-old", 2);
    let killed = error_code(stage_reply(&journal, &newer));
    assert_eq!(killed, io);
    let listed = staged_replies(&journal, PROJECT).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == old, "old valid record survives");
    assert_eq!(ports.store.version_of("staged:req-old"), Some(1));

    assert_eq!(revision_of(stage_reply(&journal, &newer)), Some(2));
    let listed = staged_replies(&journal, PROJECT).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == newer, "retry leaves the new valid record");

    ports.store.refuse(1, kill);
    let killed = error_code(commit_dispatch_intent(&journal, &intent("attempt-1")));
    assert_eq!(killed, io);
    assert_eq!(intent_count(&journal, "req-1"), Some(0));
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    let listed = dispatch_intents(&journal, &["req-1".to_string()]).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].attempt_id, "attempt-1");
    assert_eq!(listed[0].owner_epoch, 1);
    ports.store.refuse(1, kill);
    assert_eq!(
        error_code(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        io
    );
    assert_eq!(intent_count(&journal, "req-1"), Some(1));
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(2)
    );
    assert_eq!(intent_count(&journal, "req-1"), Some(1));
}

#[test]
fn f11_suspend_flush_bound() {
    assert_eq!(suspend_flush_bound_ms(), 1_000);
}

#[test]
fn f11_flush_bound() {
    assert_eq!(flush_bound_ms(), 2_000);
}

#[test]
fn f11_local_write_bound() {
    assert_eq!(local_write_bound_ms(), 2_000);
}

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "flush".into(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

fn flush_request(ids: &[&str]) -> RecoveryFlushRequest {
    RecoveryFlushRequest {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "flush-req".into(),
        scope: PlatformScope {
            os: "test".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        reason_code: "normal".into(),
        event_id: "event".into(),
        owner_epoch: 1,
        work_ids: ids.iter().map(|id| (*id).to_string()).collect(),
        stop_intent_revision: 0,
        notice_deadline: None,
        deadline: deadline(5_000),
        cancel_ref: "cancel".into(),
    }
}

#[test]
fn stage_reply_other_project_same_request_refused() {
    let (_, journal) = setup();
    let first = staged("req-x", 1);
    assert_eq!(revision_of(stage_reply(&journal, &first)), Some(1));
    let mut other = first.clone();
    other.reply.project_id = "project-2".into();
    assert_eq!(
        error_code(stage_reply(&journal, &other)),
        Some(ErrorCode::Conflict)
    );
    let listed = staged_replies(&journal, PROJECT).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == first);
}

#[test]
fn stage_reply_empty_project_refused() {
    let (_, journal) = setup();
    let mut reply = staged("req-x", 1);
    reply.reply.project_id.clear();
    assert_eq!(
        error_code(stage_reply(&journal, &reply)),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn stage_reply_stale_epoch_refused() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(stage_reply(&journal, &staged("req-x", 2))),
        Some(1)
    );
    assert_eq!(
        error_code(stage_reply(&journal, &staged("req-x", 1))),
        Some(ErrorCode::Conflict)
    );
    let listed = staged_replies(&journal, PROJECT).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].owner_epoch, 2);
}

#[test]
fn commit_dispatch_intent_keeps_accepted_effect() {
    let (_, journal) = setup();
    let item = intent("attempt-1");
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &item)),
        Some(1)
    );
    assert_eq!(
        revision_of(record_effect(
            &journal,
            "attempt-1",
            EffectEvidence::Accepted
        )),
        Some(2)
    );
    assert_eq!(
        error_code(commit_dispatch_intent(&journal, &item)),
        Some(ErrorCode::Conflict)
    );
    assert_eq!(
        error_code(record_effect(
            &journal,
            "attempt-1",
            EffectEvidence::NotSent
        )),
        Some(ErrorCode::Conflict)
    );
    let listed = dispatch_intents(&journal, &["req-1".into()]).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].effect, EffectEvidence::Accepted);
}

#[test]
fn invalid_ids_and_missing_intent_have_typed_errors() {
    let (_, journal) = setup();
    assert_eq!(
        error_code(commit_dispatch_intent(&journal, &intent(""))),
        Some(ErrorCode::InvalidInput)
    );
    assert_eq!(
        error_code(record_effect(&journal, "", EffectEvidence::NotSent)),
        Some(ErrorCode::InvalidInput)
    );
    assert_eq!(
        error_code(record_effect(&journal, "absent", EffectEvidence::NotSent)),
        Some(ErrorCode::NotFound)
    );
    assert_eq!(
        error_code(stage_reply(&journal, &staged("", 1))),
        Some(ErrorCode::InvalidInput)
    );
    assert_eq!(
        error_code(staged_replies(&journal, "")),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn corrupt_dispatch_field_is_rejected() {
    let (ports, journal) = setup();
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    if let Some(row) = locked(&ports.store.records).get_mut("dispatch:attempt-1") {
        row.fields.remove("message_id");
    }
    assert_eq!(
        error_code(dispatch_intents(&journal, &["req-1".into()])),
        Some(ErrorCode::IntegrityFailure)
    );
}

#[test]
fn corrupt_context_policy_is_rejected() {
    let (ports, journal) = setup();
    assert_eq!(
        revision_of(stage_reply(&journal, &staged("req-x", 1))),
        Some(1)
    );
    if let Some(row) = locked(&ports.store.records).get_mut("staged:req-x")
        && let Some(JsonValue::Object(env)) = row.fields.get_mut("envelope")
    {
        env.insert("context_policy".into(), JsonValue::String("bogus".into()));
    }
    assert_eq!(
        error_code(staged_replies(&journal, PROJECT)),
        Some(ErrorCode::IntegrityFailure)
    );
}

#[test]
fn flush_reports_each_uncovered_id() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    let result = flush_journal(&journal, &flush_request(&["req-1", "missing"])).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Partial)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(1)
    );
    assert_eq!(
        result.as_ref().map(|r| r.pending_operation_ids.clone()),
        Some(vec!["missing".into()])
    );
    assert_eq!(
        revision_of(stage_reply(&journal, &staged("req-1", 1))),
        Some(1)
    );
    let mut request = flush_request(&["req-1", "missing"]);
    request.notice_deadline = Some(deadline(5_000));
    let result = flush_journal(&journal, &request).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Partial)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(2)
    );
    assert_eq!(
        result.as_ref().map(|r| r.pending_operation_ids.clone()),
        Some(vec!["missing".into()])
    );
}

#[test]
fn flush_expired_deadlines_are_pending() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    let mut request = flush_request(&["req-1"]);
    let control = flush_journal(&journal, &request).ok();
    assert_eq!(
        control.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Durable)
    );
    request.notice_deadline = Some(deadline(5_000));
    let notice_control = flush_journal(&journal, &request).ok();
    assert_eq!(
        notice_control.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Durable)
    );
    request.notice_deadline = Some(deadline(0));
    let result = flush_journal(&journal, &request).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Pending)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(0)
    );
    assert_eq!(
        result.as_ref().map(|r| r.pending_operation_ids.clone()),
        Some(vec!["flush:flush-req".into()])
    );
    request.notice_deadline = None;
    request.deadline = deadline(0);
    let result = flush_journal(&journal, &request).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Pending)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(0)
    );
    assert_eq!(
        result.as_ref().map(|r| r.pending_operation_ids.clone()),
        Some(vec!["flush:flush-req".into()])
    );
}

#[test]
fn flush_valid_and_empty_work_queries() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    assert_eq!(intent_count(&journal, "req-1"), Some(1));
    assert_eq!(
        dispatch_intents(&journal, &[]).ok().map(|v| v.len()),
        Some(0)
    );
    let mut request = flush_request(&["req-1"]);
    request.reason_code = "suspend".into();
    let result = flush_journal(&journal, &request).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Durable)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(1)
    );
    assert_eq!(
        result
            .as_ref()
            .map(|r| r.committed_revisions[0].owner_area.as_str()),
        Some("tasks-messages")
    );
    assert_eq!(
        result
            .as_ref()
            .map(|r| r.committed_revisions[0].record_ref.as_str()),
        Some("dispatch:attempt-1")
    );
}

#[test]
fn project_scoped_flush_rejects_unverifiable_dispatch() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(1)
    );
    let mut request = flush_request(&["req-1"]);
    request.scope.project_id = Some(PROJECT.into());
    assert_eq!(
        error_code(flush_journal(&journal, &request)),
        Some(ErrorCode::Forbidden)
    );
}

#[test]
fn edge_dispatch_intents_returns_named_work() {
    let (_, journal) = setup();
    let original = intent("attempt-1");
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &original)),
        Some(1)
    );
    let listed = dispatch_intents(&journal, &["req-1".to_string()]).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == original);
}

#[test]
fn stale_dispatch_owner_epoch_is_refused_without_write() {
    let (ports, journal) = setup();
    let mut newer = intent("attempt-1");
    newer.owner_epoch = 2;
    assert_eq!(
        revision_of(commit_dispatch_intent(&journal, &newer)),
        Some(1)
    );
    assert_eq!(
        error_code(commit_dispatch_intent(&journal, &intent("attempt-1"))),
        Some(ErrorCode::Conflict)
    );
    assert_eq!(ports.store.commits(), 1);
    let listed = dispatch_intents(&journal, &["req-1".into()]).unwrap_or_default();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].owner_epoch, 2);
}

#[test]
fn project_scoped_flush_accepts_matching_staged_reply() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(stage_reply(&journal, &staged("req-x", 1))),
        Some(1)
    );
    let mut request = flush_request(&["req-x"]);
    request.scope.project_id = Some(PROJECT.into());
    let result = flush_journal(&journal, &request).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.status),
        Some(&RecoveryFlushStatus::Durable)
    );
    assert_eq!(
        result.as_ref().map(|r| r.committed_revisions.len()),
        Some(1)
    );
}

struct CaseOnPanic(&'static str);

impl Drop for CaseOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case {}", self.0);
        }
    }
}

#[test]
fn project_scoped_flush_rejects_foreign_project_ids() {
    for (name, project_id) in [
        (
            "project_scoped_flush_rejects_other_project_staged_reply",
            "project-2",
        ),
        ("project_scoped_flush_whitespace_project_is_forbidden", " "),
        ("project_scoped_flush_zero_project_is_forbidden", "0"),
        (
            "project_scoped_flush_negative_text_project_is_forbidden",
            "-1",
        ),
        (
            "project_scoped_flush_non_ascii_project_is_forbidden",
            "项目",
        ),
    ] {
        let _case_on_panic = CaseOnPanic(name);
        let (_, journal) = setup();
        assert_eq!(
            revision_of(stage_reply(&journal, &staged("req-x", 1))),
            Some(1),
            "{name} stages one reply"
        );
        let mut request = flush_request(&["req-x"]);
        request.scope.project_id = Some(project_id.into());
        assert_eq!(
            error_code(flush_journal(&journal, &request)),
            Some(ErrorCode::Forbidden),
            "{name} rejects foreign project"
        );
    }
}

#[test]
fn project_scoped_flush_empty_project_is_invalid() {
    let (_, journal) = setup();
    assert_eq!(
        revision_of(stage_reply(&journal, &staged("req-x", 1))),
        Some(1)
    );
    let mut request = flush_request(&["req-x"]);
    request.scope.project_id = Some(String::new());
    assert_eq!(
        error_code(flush_journal(&journal, &request)),
        Some(ErrorCode::InvalidInput)
    );
}

struct SettlementClock;
impl wefton_execution_ports::clock::ClockPort for SettlementClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Res<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        Err(unsupported())
    }
}

#[test]
fn stages_same_bound_reply_once_and_refuses_mismatch() {
    use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement};
    let (ports, _) = setup();
    let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        ports.clone(),
        Arc::new(SettlementClock),
    );
    let mut reply = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: vec!["message".into()],
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            PROJECT,
            "agent",
            "message",
            "session",
            "turn",
            &["message".into()],
        )
        .unwrap(),
    };
    assert!(owner.stage_reply(&reply).is_ok());
    assert!(owner.stage_reply(&reply).is_ok());
    assert_eq!(ports.store.commits(), 1);
    reply.agent_id = "other".into();
    reply.audit = wefton_feature_ports::messages::reply_settlement_audit(
        PROJECT,
        "other",
        "message",
        "session",
        "turn",
        &["message".into()],
    )
    .unwrap();
    assert_eq!(
        owner.stage_reply(&reply).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(ports.store.commits(), 1);
}

fn settlement_reply() -> wefton_feature_ports::messages::ReplySettlement {
    wefton_feature_ports::messages::ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: vec!["message".into()],
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            PROJECT,
            "agent",
            "message",
            "session",
            "turn",
            &["message".into()],
        )
        .unwrap(),
    }
}

fn settlement_owner(
    ports: Arc<FakePorts>,
) -> wefton_messages::tasks_messages::recovery_settlement::RecoverySettlement {
    wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        ports,
        Arc::new(SettlementClock),
    )
}

#[test]
fn settled_reply_survives_owner_reopen() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (ports, _) = setup();
    let reply = settlement_reply();
    let owner = settlement_owner(ports.clone());
    owner.stage_reply(&reply).unwrap();
    owner.settle_reply(&reply).unwrap();
    drop(owner);
    let reopened = settlement_owner(ports.clone());
    reopened.settle_reply(&reply).unwrap();
    let stored = ports
        .store
        .get("settled-replies", "reply:7:sessionturn")
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("reply"),
        Some(&JsonValue::String("answer".into()))
    );
    assert_eq!(
        ports
            .store
            .get("reply-settlements", "7:sessionturn")
            .unwrap()
            .unwrap()
            .fields
            .get("settled"),
        Some(&JsonValue::Bool(true))
    );
    assert!(
        ports
            .store
            .get("audit-obligations", &reply.audit.key)
            .unwrap()
            .is_some()
    );
}

#[test]
fn second_settlement_writes_nothing() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (ports, _) = setup();
    let owner = settlement_owner(ports.clone());
    let reply = settlement_reply();
    owner.stage_reply(&reply).unwrap();
    owner.settle_reply(&reply).unwrap();
    let before = (ports.store.count(), ports.store.commits());
    owner.settle_reply(&reply).unwrap();
    assert_eq!((ports.store.count(), ports.store.commits()), before);
}

#[test]
fn settlement_without_stage_is_refused() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (ports, _) = setup();
    let owner = settlement_owner(ports.clone());
    assert_eq!(
        owner.settle_reply(&settlement_reply()).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(ports.store.commits(), 0);
}

#[test]
fn settlement_binding_mismatch_writes_nothing() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (ports, _) = setup();
    let owner = settlement_owner(ports.clone());
    let mut reply = settlement_reply();
    owner.stage_reply(&reply).unwrap();
    reply.reply = "different".into();
    assert_eq!(
        owner.settle_reply(&reply).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(ports.store.commits(), 1);
    // The stage and its open row commit as one (1 commit,
    // 2 rows); a refused binding still writes nothing at all.
    assert_eq!(ports.store.count(), 2);
}

#[test]
fn real_store_settlement_survives_reopen_and_refuses_mismatches() {
    use std::time::Duration;
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    const REAL_PROJECT: &str = "project_00000000000000000000000000000001";
    let root = std::env::temp_dir().join(format!("wefton-reply-settlement-{}", std::process::id()));
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let open = || {
        Arc::new(storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: root.clone(),
                lock_timeout: Duration::from_secs(2),
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: Duration::from_secs(2),
                max_segment_bytes: 5_242_880,
            }),
            Box::new(FakeFilesystem),
            Box::new(FakeCredentials),
        ))
    };
    let ports = open();
    ports
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: REAL_PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        ports.clone(),
        Arc::new(SettlementClock),
    );
    let mut reply = settlement_reply();
    reply.project_id = REAL_PROJECT.into();
    reply.audit = wefton_feature_ports::messages::reply_settlement_audit(
        REAL_PROJECT,
        "agent",
        "message",
        "session",
        "turn",
        &["message".into()],
    )
    .unwrap();
    assert_eq!(
        owner.settle_reply(&reply).unwrap_err().code,
        ErrorCode::NotFound
    );
    owner.stage_reply(&reply).unwrap();
    let mut mismatch = reply.clone();
    mismatch.reply = "different".into();
    assert_eq!(
        owner.settle_reply(&mismatch).unwrap_err().code,
        ErrorCode::Conflict
    );
    owner.settle_reply(&reply).unwrap();
    drop(owner);
    drop(ports);
    let ports = open();
    let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        ports.clone(),
        Arc::new(SettlementClock),
    );
    let project = ports.project_store(REAL_PROJECT).unwrap();
    let before = project
        .get("reply-settlements", "7:sessionturn")
        .unwrap()
        .unwrap();
    let stored = project
        .get("settled-replies", "reply:7:sessionturn")
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("reply"),
        Some(&JsonValue::String("answer".into()))
    );
    let audit = ports.audit().read_tail(10, &mut |_| {}).unwrap();
    owner.settle_reply(&reply).unwrap();
    assert_eq!(
        project
            .get("reply-settlements", "7:sessionturn")
            .unwrap()
            .unwrap(),
        before
    );
    assert_eq!(
        ports.audit().read_tail(10, &mut |_| {}).unwrap().len(),
        audit.len()
    );
    drop(owner);
    drop(ports);
    std::fs::remove_dir_all(root).unwrap();
}

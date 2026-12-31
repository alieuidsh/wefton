use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_execution_ports::clock::{ClockPort, PairedSample};
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_feature_ports::lifecycle_events::LifecycleClocks;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub type ResultOf<T> = Result<T, WeftonError>;

pub fn unsupported() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "fixture operation unsupported".into(),
        details: Default::default(),
    }
}

pub fn conflict() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: "fixture conflict".into(),
        details: Default::default(),
    }
}

#[derive(Default)]
pub struct FixedClock {
    clocks: Mutex<HashMap<String, OperationClock>>,
    pub millis: std::sync::atomic::AtomicU64,
}
impl FixedClock {
    fn evidence() -> ClockEvidence {
        ClockEvidence::VerifiedWithBaseline {
            boot_identity: "fixture-boot".into(),
            source: "LinuxBoottimeMonotonic".into(),
            sampled_utc: UNIX_EPOCH,
            awake_ms: 0,
            suspend_inclusive_ms: 0,
        }
    }
    fn reconcile(clock: &OperationClock) -> ClockReconcileResult {
        ClockReconcileResult {
            interface_revision: clock.interface_revision.clone(),
            schema_version: clock.schema_version,
            request_id: clock.request_id.clone(),
            scope: clock.scope.clone(),
            reason_code: "within_deadline".into(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: clock.remaining_ms,
            elapsed_awake_ms: clock.elapsed_awake_ms,
            elapsed_suspend_ms: clock.elapsed_suspend_ms,
            clock_evidence: clock.clock_evidence.clone(),
            evidence_ref: None,
        }
    }
}
impl ClockPort for FixedClock {
    fn deadline_after(&self, remaining: Duration) -> Option<std::time::Instant> {
        std::time::Instant::now().checked_add(remaining)
    }
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.millis.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {}
    fn boot_identity(&self) -> ResultOf<String> {
        Ok("fixture-boot".into())
    }
    fn paired_sample(&self) -> ResultOf<PairedSample> {
        Ok(PairedSample {
            source: "LinuxBoottimeMonotonic".into(),
            boot_identity: "fixture-boot".into(),
            awake_ms: 0,
            total_ms_incl_suspend: 0,
            wall_utc: UNIX_EPOCH,
            evidence: Self::evidence(),
        })
    }
    fn reconcile_clock(&self, clock: &OperationClock) -> ResultOf<ClockReconcileResult> {
        Ok(Self::reconcile(clock))
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        Box::new(|| Duration::ZERO)
    }
    fn boot_clock_evidence(
        &self,
        _: &str,
    ) -> ResultOf<(String, SystemTime, u64, u64, ClockEvidence)> {
        Ok(("fixture-boot".into(), UNIX_EPOCH, 0, 0, Self::evidence()))
    }
}
impl LifecycleClocks for FixedClock {
    fn start_clock(
        &self,
        id: &str,
        scope: &PlatformScope,
        epoch: u64,
        phase: &str,
        budget_ms: u64,
    ) -> ResultOf<OperationClock> {
        let clock = OperationClock {
            interface_revision: "v1".into(),
            schema_version: 1,
            request_id: id.into(),
            scope: scope.clone(),
            reason_code: "started".into(),
            operation_id: id.into(),
            boot_identity: "fixture-boot".into(),
            owner_epoch: epoch,
            started_utc: UNIX_EPOCH,
            remaining_ms: budget_ms,
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_millis(budget_ms)),
            phase: phase.into(),
            cancel_revision: 0,
            clock_evidence: Self::evidence(),
        };
        self.clocks.lock().unwrap().insert(id.into(), clock.clone());
        Ok(clock)
    }
    fn clock(&self, id: &str) -> ResultOf<OperationClock> {
        self.clocks
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "fixture clock not found".into(),
                details: Default::default(),
            })
    }
    fn reconcile_clock(&self, clock: &OperationClock) -> ResultOf<ClockReconcileResult> {
        Ok(Self::reconcile(clock))
    }
}

pub struct AllowAll;
impl EffectAuthorization for AllowAll {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &EffectScope,
    ) -> ResultOf<EffectEvidence> {
        if operation == "session.run" && scope.resource.is_some() {
            assert!(matches!(
                scope.run_id.as_deref(),
                Some("run1" | "run2" | "run3")
            ));
        }
        Ok(EffectEvidence {
            decision_id: "fixture-decision".into(),
            principal: principal.into(),
            operation: operation.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }
    fn with_effect(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &str,
        _: &EffectScope,
        effect: &mut dyn FnMut() -> ResultOf<()>,
    ) -> ResultOf<()> {
        effect()
    }
    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        spawn: &mut dyn FnMut() -> ResultOf<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        >,
    ) -> ResultOf<wefton_contracts::platform_tree_records::ProcessTreeIdentity> {
        spawn()
    }
}

pub struct Lifecycle;
impl wefton_feature_ports::lifecycle::LifecycleService for Lifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> ResultOf<u64> {
        Ok(0)
    }
    fn current_claim_epoch(&self, _: &PlatformScope, _: &str) -> ResultOf<u64> {
        Ok(0)
    }
    fn register_tree(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> ResultOf<wefton_contracts::platform_tree_records::TreeRegistrationResult> {
        if tree.lifecycle_claim_ref.is_empty()
            || tree.boot_identity.is_empty()
            || tree.root_pid == 0
            || tree.owner_epoch == 0
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid tree identity in lock-loss fixture".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("lifecycle_tree_identity_invalid".into()),
                )]
                .into(),
            });
        }
        Ok(
            wefton_contracts::platform_tree_records::TreeRegistrationResult {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: tree.request_id.clone(),
                scope: tree.scope.clone(),
                reason_code: tree.reason_code.clone(),
                status: wefton_contracts::platform_tree_records::TreeRegistrationStatus::Registered,
                tree: Some(tree.clone()),
            },
        )
    }
    fn deregister_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> ResultOf<bool> {
        Ok(true)
    }
    fn acquire_claim(
        &self,
        req: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> ResultOf<wefton_contracts::platform_tree_records::LifecycleClaimResult> {
        if req.owner_epoch == 0 || req.resource_identity.is_empty() {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid lifecycle claim in lock-loss fixture".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("lifecycle_claim_invalid".into()),
                )]
                .into(),
            });
        }
        Ok(
            wefton_contracts::platform_tree_records::LifecycleClaimResult {
                interface_revision: req.interface_revision.clone(),
                schema_version: req.schema_version,
                request_id: req.request_id.clone(),
                scope: req.scope.clone(),
                reason_code: req.reason_code.clone(),
                status: wefton_contracts::platform_tree_records::LifecycleClaimStatus::Acquired,
                claim: Some(wefton_contracts::platform_tree_records::LifecycleClaim {
                    interface_revision: req.interface_revision.clone(),
                    schema_version: req.schema_version,
                    request_id: req.request_id.clone(),
                    scope: req.scope.clone(),
                    reason_code: req.reason_code.clone(),
                    data_dir_identity: req.data_dir_identity.clone(),
                    owner_identity: req.owner_identity.clone(),
                    owner_epoch: req.owner_epoch,
                    fencing_revision: req.expected_fencing_revision + 1,
                    resource_identity: req.resource_identity.clone(),
                    claim_ref: format!("fixture-claim-{}", req.expected_fencing_revision + 1),
                }),
            },
        )
    }
    fn release_claim(
        &self,
        req: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> ResultOf<wefton_contracts::platform_tree_records::LifecycleClaimResult> {
        Ok(
            wefton_contracts::platform_tree_records::LifecycleClaimResult {
                interface_revision: req.interface_revision.clone(),
                schema_version: req.schema_version,
                request_id: req.request_id.clone(),
                scope: req.scope.clone(),
                reason_code: req.reason_code.clone(),
                status: wefton_contracts::platform_tree_records::LifecycleClaimStatus::Released,
                claim: None,
            },
        )
    }
    fn liveness(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> ResultOf<wefton_contracts::platform_tree_records::TreeLivenessResult> {
        Err(unsupported())
    }
    fn close(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> ResultOf<wefton_contracts::platform_tree_records::TreeCloseResult> {
        Err(unsupported())
    }
}

pub struct Usage;
#[rustfmt::skip]
impl wefton_feature_ports::usage::UsageService for Usage {
    fn notice_body(&self, _: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> ResultOf<String> { Err(unsupported()) }
    fn check(&self, _: &wefton_contracts::usage_check_records::CheckRequest, _: SystemTime) -> ResultOf<wefton_contracts::usage_check_records::UsageCheckResult> { Err(unsupported()) }
    fn collect_for_verification(&self, _: &[String], _: &wefton_contracts::usage_records::UsageLaunchContext) -> ResultOf<wefton_feature_ports::usage::VerificationUsageResult> { Err(unsupported()) }
    fn quota_before_turn(&self, _: &str, _: &str, _pool: &wefton_contracts::model_ids::SeatPool, _: bool, _: SystemTime) -> ResultOf<Option<wefton_feature_ports::usage::QuotaHold>> { Err(unsupported()) }
    fn budget_status(&self, _: &str, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Err(unsupported()) }
    fn usage_status(&self, _: &str, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Err(unsupported()) }
    fn admit_turn(&self, _: &wefton_feature_ports::usage::TurnReservationRequest, _: &str, _pool: &wefton_contracts::model_ids::SeatPool, _: bool, _: &wefton_feature_ports::usage::AdmissionToken, _: &wefton_state_ports::store::project_lock::ProjectLock) -> ResultOf<wefton_feature_ports::usage::PreTurnAdmission> {
        Ok(wefton_feature_ports::usage::PreTurnAdmission::Budget(wefton_feature_ports::usage::TurnReservation { ok: true, reservation_id: Some("fixture-reservation".into()), used: 0, max: None, window_start: None, window_ends: None, scope: None }))
    }
    fn refund_start_failure(&self, _: &wefton_feature_ports::usage::TurnReservationRequest, _: &str) -> ResultOf<bool> { Ok(true) }
}

#[derive(Default)]
pub struct Audit(Mutex<Vec<wefton_state_ports::audit::AuditRecord>>);
#[rustfmt::skip]
impl wefton_state_ports::audit::AuditPort for Audit {
    fn read_tail(&self, limit: usize, _: &mut dyn FnMut(u64)) -> ResultOf<Vec<wefton_state_ports::audit::AuditRecord>> { let rows = self.0.lock().unwrap(); Ok(rows[rows.len().saturating_sub(limit)..].to_vec()) }
    fn read_since(&self, after: u64, _: &mut dyn FnMut(u64)) -> ResultOf<Vec<wefton_state_ports::audit::AuditRecord>> { Ok(self.0.lock().unwrap().iter().filter(|r| r.seq > after).cloned().collect()) }
    fn append(&self, event: &wefton_state_ports::audit::SanitizedAuditEvent, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditRecord> {
        use wefton_foundation::core_error::JsonValue;
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event);
        let JsonValue::Object(fields) = value else { return Err(unsupported()) };
        let string = |key: &str| match fields.get(key) { Some(JsonValue::String(s)) => Ok(s.clone()), _ => Err(unsupported()) };
        let mut rows = self.0.lock().unwrap();
        if let Some(row) = rows.iter().find(|row| &row.raw == value) { return Ok(row.clone()); }
        let record = wefton_state_ports::audit::AuditRecord { seq: rows.len() as u64 + 1, ts: UNIX_EPOCH, actor: string("actor")?, action: string("action")?, scope: fields.get("scope").cloned().ok_or_else(unsupported)?, correlation_id: fields.get("correlationId").cloned().ok_or_else(unsupported)?, data: fields.get("data").cloned().ok_or_else(unsupported)?, prev_hash: String::new(), hash: String::new(), raw: value.clone() };
        rows.push(record.clone()); Ok(record)
    }
    fn verify(&self, _: &wefton_state_ports::audit::AuditVerifyOptions, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditVerification> { Err(unsupported()) }
    fn archive(&self, _: &wefton_state_ports::audit::AuditArchiveRequest, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditArchiveResult> { Err(unsupported()) }
}

#[derive(Default)]
pub struct Store(Mutex<HashMap<(String, String), wefton_state_ports::store::StoredRecord>>);
pub struct Lock;
impl wefton_state_ports::store::AdvisoryLock for Lock {
    fn touch(&self) -> ResultOf<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> ResultOf<()> {
        Ok(())
    }
}
#[rustfmt::skip]
impl wefton_state_ports::store::StorePort for Store {
    fn get(&self, c: &str, id: &str) -> ResultOf<Option<wefton_state_ports::store::StoredRecord>> { Ok(self.0.lock().unwrap().get(&(c.into(), id.into())).cloned()) }
    fn list(&self, c: &str, predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool) -> ResultOf<Vec<wefton_state_ports::store::StoredRecord>> { Ok(self.0.lock().unwrap().iter().filter(|((name, _), row)| name == c && predicate(row)).map(|(_, row)| row.clone()).collect()) }
    fn insert(&self, c: &str, record: &wefton_state_ports::store::InsertRecord) -> ResultOf<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        let mut rows = self.0.lock().unwrap(); let key = (c.into(), record.id.clone()); if rows.contains_key(&key) { return Err(conflict()); }
        let row = wefton_state_ports::store::StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() }; rows.insert(key, row.clone()); Ok(wefton_state_ports::store::DurableCommit { value: row })
    }
    fn update(&self, c: &str, id: &str, version: Option<u64>, f: &mut dyn FnMut(&mut wefton_state_ports::store::StoredRecord) -> ResultOf<Option<wefton_state_ports::store::StoredRecord>>) -> ResultOf<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        let mut rows = self.0.lock().unwrap(); let key = (c.into(), id.into()); let old = rows.get(&key).ok_or_else(conflict)?; if version.is_some_and(|v| v != old.version) { return Err(conflict()); } let mut next = old.clone(); if let Some(row) = f(&mut next)? { next = row; } next.version = old.version + 1; rows.insert(key, next.clone()); Ok(wefton_state_ports::store::DurableCommit { value: next })
    }
    fn update_many(&self, _: &str, _: &[wefton_state_ports::store::VersionedPatch]) -> ResultOf<wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>> { Err(unsupported()) }
    fn delete(&self, c: &str, id: &str, version: Option<u64>) -> ResultOf<wefton_state_ports::store::DurableCommit<bool>> { let mut rows = self.0.lock().unwrap(); let key = (c.into(), id.into()); if let Some(row) = rows.get(&key) && version.is_some_and(|v| v != row.version) { return Err(conflict()); } Ok(wefton_state_ports::store::DurableCommit { value: rows.remove(&key).is_some() }) }
    fn prune(&self, _: &str, _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool, _: bool) -> ResultOf<Vec<String>> { Err(unsupported()) }
    fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool, _: &mut dyn FnMut(&wefton_state_ports::store::StoredRecord) -> ResultOf<wefton_state_ports::store::InsertRecord>) -> ResultOf<wefton_state_ports::store::DurableCommit<Vec<String>>> { Err(unsupported()) }
    fn commit_batch(&self, changes: &[wefton_state_ports::store::AuditedChange]) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> {
        use wefton_state_ports::store::{AuditedChange, DurableCommit};
        let mut rows = self.0.lock().unwrap(); let mut next = rows.clone();
        for change in changes {
            let AuditedChange::Replace { collection, record } = change else { return Err(unsupported()); };
            let key = (collection.clone(), record.id.clone());
            let old = next.get(&key).ok_or_else(conflict)?;
            if old.version != record.version { return Err(conflict()); }
            let mut updated = record.clone(); updated.version += 1; next.insert(key, updated);
        }
        *rows = next; Ok(DurableCommit { value: () })
    }
    fn commit_audited_at_head(&self, changes: &[wefton_state_ports::store::AuditedChange], obligations: &[wefton_state_ports::store::AuditObligation]) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> { self.commit_audited(changes, obligations) }
    fn commit_audited(&self, changes: &[wefton_state_ports::store::AuditedChange], obligations: &[wefton_state_ports::store::AuditObligation]) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> {
        use wefton_foundation::core_error::{JsonNumber, JsonValue as V};
        use wefton_state_ports::store::{AuditedChange as C, StoredRecord, DurableCommit, validate_audited_batch};
        validate_audited_batch(changes, obligations)?;
        let mut rows = self.0.lock().unwrap(); let mut next = rows.clone(); let mut sources = Vec::new();
        for change in changes {
            if matches!(change, C::Fence { .. }) { continue; }
            let (collection, id, operation, version) = match change {
                C::Insert { collection, record } => { let key = (collection.clone(), record.id.clone()); if next.contains_key(&key) { return Err(conflict()); } next.insert(key, StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() }); (collection, &record.id, "insert", 1) },
                C::Replace { collection, record } => { let key = (collection.clone(), record.id.clone()); if next.get(&key).map(|r| r.version) != Some(record.version) { return Err(conflict()); } let mut row = record.clone(); row.version += 1; let version = row.version; next.insert(key, row); (collection, &record.id, "replace", version) },
                C::Delete { collection, id, version } => { let key = (collection.clone(), id.clone()); if next.get(&key).map(|r| r.version) != Some(*version) { return Err(conflict()); } next.remove(&key); (collection, id, "delete", *version) },
                C::Fence { .. } => return Err(unsupported()),
            };
            sources.push(V::Object([( "collection".into(), V::String(collection.clone())), ("id".into(), V::String(id.clone())), ("operation".into(), V::String(operation.into())), ("version".into(), V::Number(JsonNumber::Unsigned(version)))].into()));
        }
        let keys: Vec<V> = obligations.iter().map(|o| V::String(o.key.clone())).collect();
        for (ordinal, obligation) in obligations.iter().enumerate() {
            let key = ("audit-obligations".into(), obligation.key.clone()); if next.contains_key(&key) { return Err(conflict()); }
            let fields = [("key".into(), V::String(obligation.key.clone())), ("batch_key".into(), keys[0].clone()), ("batch_keys".into(), V::Array(keys.clone())), ("ordinal".into(), V::Number(JsonNumber::Unsigned(ordinal as u64))), ("after_seq".into(), V::Number(JsonNumber::Unsigned(obligation.after_seq))), ("event".into(), wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event).clone()), ("sources".into(), V::Array(sources.clone()))].into();
            next.insert(key, StoredRecord { id: obligation.key.clone(), version: 1, fields });
        }
        *rows = next; Ok(DurableCommit { value: () })
    }
    fn acquire_file_lock(&self, _: &std::path::Path, _: &wefton_state_ports::store::LockOptions) -> ResultOf<Box<dyn wefton_state_ports::store::AdvisoryLock>> { Ok(Box::new(Lock)) }
}

pub struct State {
    pub global: Store,
    pub project: Store,
    pub project_id: String,
    pub audit: Audit,
    pub filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    pub credentials: std::sync::Arc<dyn wefton_state_ports::credentials::CredentialPort>,
}
impl wefton_state_ports::store::StatePorts for State {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.global
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.filesystem.as_ref()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.credentials.as_ref()
    }
    fn project_store(&self, project: &str) -> ResultOf<&dyn wefton_state_ports::store::StorePort> {
        if project == self.project_id {
            Ok(&self.project)
        } else {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "fixture project not found".into(),
                details: Default::default(),
            })
        }
    }
}

pub struct Owners {
    pub runtime: String,
    pub limits: std::sync::Arc<Mutex<wefton_foundation::core_error::JsonValue>>,
    pub routed: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub worktree: Mutex<String>,
    pub repo: Mutex<Option<String>>,
    pub sent: Mutex<Vec<wefton_contracts::proto_envelope::EnvelopeInput>>,
}
macro_rules! stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}
struct FixtureLock;
impl wefton_feature_ports::agents::AgentLockHandle for FixtureLock {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/locks/p1-a1".into()
    }
    fn token(&self) -> String {
        "fixture-token".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> ResultOf<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> ResultOf<()> {
        Ok(())
    }
}
#[rustfmt::skip]
impl wefton_feature_ports::projects::ProjectService for Owners {
    stubs! {
    fn worktrees(project_id: &str) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError>;
    fn select_environment(project_id: &str) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError>;
    fn set_sandbox(request: &wefton_feature_ports::projects::SandboxSetRequest, mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>)
        -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    fn open_project(name: &str, repo: Option<&str>, policy: Option<wefton_foundation::core_error::JsonValue>, actor: &str)
        -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;

    }
    fn get_project(&self, _: &str) -> ResultOf<wefton_feature_ports::projects::ProjectRecord> { Ok(wefton_feature_ports::projects::ProjectRecord { id: "p1".into(), name: "project".into(), repo: self.repo.lock().unwrap().clone(), policy: self.limits.lock().unwrap().clone(), created_at: UNIX_EPOCH }) }
    fn projects(&self) -> ResultOf<Vec<wefton_feature_ports::projects::ProjectRecord>> { Ok(vec![wefton_feature_ports::projects::ProjectRecord { id: "p1".into(), name: "project".into(), repo: self.repo.lock().unwrap().clone(), policy: wefton_foundation::core_error::JsonValue::Null, created_at: UNIX_EPOCH }]) }
    fn effective_project_limits(&self, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Ok(self.limits.lock().unwrap().clone()) }
}
#[rustfmt::skip]
impl wefton_feature_ports::agents::AgentService for Owners {
    stubs! {
    fn roster(project_id: &str) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError>;
    fn current_leader(project_id: &str) -> Result<Option<String>, WeftonError>;
    fn admitted_work(project_id: &str) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError>;
    fn bindings(project_id: &str) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all:
        bool) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError>;
    fn spawn_agent(_request: &wefton_feature_ports::agents::SpawnRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn retire_agent(_request: &wefton_feature_ports::agents::RetireRequest) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str,
        _expected_epoch: u64) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by:
        &[String], _min_sample: u64) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn say_agent(_request: &wefton_feature_ports::messages::SayRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn ask_agent(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn begin_ask(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>,
        _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<wefton_foundation::core_error::JsonValue>,
        WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn wait_agent_lock(&self, _: &wefton_feature_ports::agents::AgentLockRequest, _: std::time::Duration) -> ResultOf<Box<dyn wefton_feature_ports::agents::AgentLockHandle>> { Ok(Box::new(FixtureLock)) }
    fn get_agent(&self, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Ok(wefton_foundation::core_error::JsonValue::Object([("id".into(), wefton_foundation::core_error::JsonValue::String("a1".into())), ("status".into(), wefton_foundation::core_error::JsonValue::String("IDLE".into())), ("projectId".into(), wefton_foundation::core_error::JsonValue::String("p1".into())), ("runtimePluginId".into(), wefton_foundation::core_error::JsonValue::String(self.runtime.clone())), ("role".into(), wefton_foundation::core_error::JsonValue::String("worker".into())), ("worktree".into(), wefton_foundation::core_error::JsonValue::String(self.worktree.lock().unwrap().clone()))].into())) }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> ResultOf<String> { Ok("a1".into()) }
}
#[rustfmt::skip]
impl wefton_feature_ports::messages::MessageService for Owners {
    stubs! {
    fn tasks(project_id: &str) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError>;
    fn queued_tasks(project_id: &str) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError>;
    fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) ->
        Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError>;
    fn accept_notice(candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
    fn receipt(key: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
    fn escalate_wake(intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
    fn settle(task_id: &str) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError>;
    fn get_task(_task_id: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria:
        &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) ->
        Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn report_task(_task_id: &str, _actor: &str, _artifacts: &[wefton_foundation::core_error::JsonValue], _checks:
        &[wefton_foundation::core_error::JsonValue], _summary: Option<&str>) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn cancel_task(_task_id: &str, _actor: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn list_tasks(_project_id: &str) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError>;
    fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn say_agent(_request: &wefton_feature_ports::messages::SayRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    fn wait_for_events(_request: &wefton_feature_ports::messages::WaitRequest) -> Result<wefton_foundation::core_error::JsonValue, WeftonError>;
    }
    fn queue(&self, _: &str, _: &str, _: u64, _: u32) -> ResultOf<wefton_foundation::core_error::JsonValue> { if self.routed.as_ref().is_some_and(|v| v.load(std::sync::atomic::Ordering::SeqCst)) { return Ok(wefton_foundation::core_error::JsonValue::Object([("items".into(), wefton_foundation::core_error::JsonValue::Array(vec![])), ("nextCursor".into(), wefton_foundation::core_error::JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)))].into())); } Ok(wefton_foundation::core_error::JsonValue::Object([("items".into(), wefton_foundation::core_error::JsonValue::Array(vec![wefton_foundation::core_error::JsonValue::Object([("id".into(), wefton_foundation::core_error::JsonValue::String("m1".into())), ("status".into(), wefton_foundation::core_error::JsonValue::String("QUEUED".into())), ("consuming".into(), wefton_foundation::core_error::JsonValue::Bool(false))].into())])), ("nextCursor".into(), wefton_foundation::core_error::JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)))].into())) }
    fn advance_delivery(&self, _: &str, _: &str, _: wefton_contracts::proto_vocab::DeliveryState, _: Option<&str>) -> ResultOf<wefton_foundation::core_error::JsonValue> { if let Some(v) = &self.routed { v.store(true, std::sync::atomic::Ordering::SeqCst); } Ok(wefton_foundation::core_error::JsonValue::Null) }
    fn send(&self, input: &wefton_contracts::proto_envelope::EnvelopeInput) -> ResultOf<wefton_contracts::proto_envelope::Envelope> {
        self.sent.lock().unwrap().push(input.clone());
        Ok(wefton_contracts::proto_envelope::Envelope {
            schema_version: "1.0".into(),
            message_id: input.message_id.clone().unwrap_or_else(|| input.idempotency_key.clone()),
            project_id: input.project_id.clone(),
            from: input.from.clone(),
            to: input.to.clone(),
            message_type: input.message_type.clone(),
            body: input.body.clone(),
            idempotency_key: input.idempotency_key.clone(),
            task_id: input.task_id.clone(),
            thread_id: input.thread_id.clone(),
            correlation_id: input.correlation_id.clone(),
            priority: input.priority.clone().unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal),
            response_required: input.response_required.unwrap_or(false),
            context_policy: input.context_policy.clone(),
        })
    }
}
#[rustfmt::skip]
impl wefton_feature_ports::plugins::PluginService for Owners {
    fn manifest_inventory(&self) -> ResultOf<Vec<wefton_feature_ports::plugins::ManifestEntry>> { Ok(vec![wefton_feature_ports::plugins::ManifestEntry { id: self.runtime.clone(), state: wefton_contracts::proto_vocab::PluginState::Installed, path: None, plugin_version: "1".into(), digest: "fixture".into(), command: None, serve: false, report_tested_at: None, report_status: None, fixture: true, manifest: wefton_foundation::core_error::JsonValue::Object(Default::default()) }]) }
    fn approve(&self, _: &str) -> ResultOf<wefton_feature_ports::plugins::ManifestEntry> { Err(unsupported()) }
    fn probe(&self, _: &str) -> ResultOf<wefton_feature_ports::plugins::ProbeReport> { Err(unsupported()) }
}

#[derive(Default)]
pub struct InputFake {
    pub probe_paths: Mutex<std::collections::HashMap<std::path::PathBuf, bool>>,
    pub probe_errors: Mutex<std::collections::HashSet<std::path::PathBuf>>,

    pub files: Mutex<std::collections::HashMap<std::path::PathBuf, Vec<u8>>>,
    pub acquire_error: Mutex<Option<wefton_foundation::core_error::ErrorCode>>,
}

fn fake_identity() -> wefton_state_ports::filesystem::EntryIdentity {
    wefton_state_ports::filesystem::EntryIdentity {
        device: 0,
        inode: 7,
        birth_time: UNIX_EPOCH,
        kind: wefton_state_ports::filesystem::EntryKind::Directory,
    }
}

struct FakePinned {
    identity: wefton_state_ports::filesystem::EntryIdentity,
}

impl wefton_state_ports::filesystem::PinnedEntry for FakePinned {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        Some(self.identity.clone())
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakeBoundary {
    dir: std::path::PathBuf,
    identity: wefton_state_ports::filesystem::EntryIdentity,
    files: std::collections::HashMap<std::path::PathBuf, Vec<u8>>,
}

impl wefton_state_ports::filesystem::FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.identity.clone()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn stat(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        Err(fake_error())
    }
    fn list(&self, _relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        Err(fake_error())
    }
    fn read(&self, _relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        Err(fake_error())
    }
    fn read_bounded(
        &self,
        relative: &std::path::Path,
        max_bytes: usize,
    ) -> Result<Vec<u8>, WeftonError> {
        match self.files.get(&self.dir.join(relative)) {
            Some(bytes) => Ok(bytes[..bytes.len().min(max_bytes)].to_vec()),
            None => Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "fixture file not found".into(),
                details: Default::default(),
            }),
        }
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        Err(fake_error())
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn remove_tree(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(fake_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct ScopedInputFake {
    reference: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
fn cancellation_refused() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "invalid cancellation reference".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "cancellation_reference_invalid".into(),
            ),
        )]
        .into(),
    }
}
fn fake_error() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "unused fixture adapter".into(),
        details: Default::default(),
    }
}
#[rustfmt::skip]
impl wefton_state_ports::filesystem::FilesystemPort for InputFake {
    fn allocate_disposable_copy( &self, _source: &wefton_state_ports::filesystem::AcquisitionRequest, _cwd: &std::path::Path, _parent: &std::path::Path, ) -> Result< wefton_state_ports::filesystem::DisposableCopy, WeftonError, > { Err(fake_error()) }
    fn probe_path( &self, path: &std::path::Path, ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> { if self.probe_errors.lock().unwrap().contains(path) { return Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::IoError, message: "fixture probe error".to_string(), details: std::collections::BTreeMap::new(), }); } Ok(self.probe_paths.lock().unwrap().get(path).map(|is_dir| (path.to_path_buf(), *is_dir))) }
    fn entry_stat( &self, _path: &std::path::Path, ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> { Err(fake_error()) }
    fn real_path( &self, _path: &std::path::Path, ) -> Result<std::path::PathBuf, WeftonError> { Err(fake_error()) }
    fn readable_dir( &self, _path: &std::path::Path, ) -> Result<bool, WeftonError> { Err(fake_error()) }
    fn checked_path( &self, _path: &std::path::Path, _allow_missing: bool, ) -> Result< Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError, > { Ok(Box::new(FakePinned { identity: fake_identity() })) }
    fn acquire( &self, request: &wefton_state_ports::filesystem::AcquisitionRequest, ) -> Result< Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError, > {
        if let Some(code) = *self.acquire_error.lock().unwrap() {
            return Err(WeftonError { code, message: "fixture acquire refused".into(), details: Default::default() });
        }
        Ok(Box::new(FakeBoundary { dir: request.registered_source.clone(), identity: request.authorized_identity.clone(), files: self.files.lock().unwrap().clone() }))
    }
}
#[rustfmt::skip]
impl wefton_state_ports::filesystem::LocalFolderGuard for InputFake {
    fn assert_local_folder( &self, _folder: &std::path::Path, ) -> Result<(), WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::CredentialPort for InputFake {
    fn save( &self, _context: &wefton_contracts::usage_records::UsageLaunchContext, _value: &[u8], ) -> Result< wefton_state_ports::store::DurableCommit< wefton_state_ports::credentials::CredentialReference, >, WeftonError, > { Err(fake_error()) }
    fn acquire( &self, _reference: &wefton_state_ports::credentials::CredentialReference, _context: &wefton_contracts::usage_records::UsageLaunchContext, ) -> Result< Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::AgentTokenIssuer for InputFake {
    fn issue_agent_token( &self, _agent_id: &str, _project_id: &str, _ttl_seconds: u64, ) -> Result<String, WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::AgentTokenVerifier for InputFake {
    fn verify_agent_token( &self, _token: &str, ) -> Result< wefton_state_ports::credentials::AgentTokenClaims, WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::ProcessPort for InputFake {
    fn with_launch_cancellation( &self, reference: &str, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>, ) -> Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>> { if reference.is_empty() { return None; } Some(std::sync::Arc::new(ScopedInputFake { reference: reference.into(), cancelled })) }
    fn cancellation_requested( &self, _cancel_ref: &str, ) -> Result<bool, WeftonError> { Err(cancellation_refused()) }
    fn wait_exit( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _deadline: &wefton_contracts::platform_records::PlatformDeadline, ) -> Result< Option<wefton_execution_ports::process::ChildExit>, WeftonError, > { Err(fake_error()) }
    fn spawn_detached( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError, > { Err(fake_error()) }
    fn spawn( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_execution_ports::process::ChildHandle, WeftonError, > { Err(fake_error()) }
    fn check_fresh_identity( &self, _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError, > { Err(fake_error()) }
    fn sample_activity( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, ) -> Result< wefton_contracts::activity_event::ProcessActivitySample, WeftonError, > { Err(fake_error()) }
    fn close_tree( &self, _request: &wefton_contracts::platform_tree_records::TreeCloseRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::ProcessPort for ScopedInputFake {
    fn with_launch_cancellation( &self, _reference: &str, _cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>, ) -> Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>> { None }
    fn cancellation_requested( &self, cancel_ref: &str, ) -> Result<bool, WeftonError> { if cancel_ref == self.reference { Ok(self.cancelled.load(std::sync::atomic::Ordering::Acquire)) } else { Err(cancellation_refused()) } }
    fn wait_exit( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _deadline: &wefton_contracts::platform_records::PlatformDeadline, ) -> Result< Option<wefton_execution_ports::process::ChildExit>, WeftonError, > { Err(fake_error()) }
    fn spawn_detached( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError, > { Err(fake_error()) }
    fn spawn( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_execution_ports::process::ChildHandle, WeftonError, > { Err(fake_error()) }
    fn check_fresh_identity( &self, _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError, > { Err(fake_error()) }
    fn sample_activity( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, ) -> Result< wefton_contracts::activity_event::ProcessActivitySample, WeftonError, > { Err(fake_error()) }
    fn close_tree( &self, _request: &wefton_contracts::platform_tree_records::TreeCloseRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::LocalProbePort for InputFake {
    fn probe_local_executable( &self, _request: &wefton_execution_ports::process::LocalProbeRequest, ) -> Result< wefton_execution_ports::process::LocalProbeResult, WeftonError, > { Err(fake_error()) }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::isolation_backend::IsolationBackend for InputFake {
    fn engine_command( &self, _argv: &[String], _timeout: std::time::Duration, ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(fake_error()) }
    fn probe( &self, _request: &wefton_contracts::platform_records::BackendProbeRequest, ) -> Result< wefton_contracts::platform_records::BackendProbeResult, WeftonError, > { Err(fake_error()) }
    fn spawn( &self, request: &wefton_contracts::platform_records::BackendSpawnRequest, ) -> wefton_contracts::platform_records::BackendLaunchResult { wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new( wefton_contracts::platform_records::PlatformError { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported, reason_code: "fixture".into(), retryable: false, phase: "fixture".into(), deadline_exceeded: false, owned_identity: None, message_key: "fixture".into(), message_args: std::collections::BTreeMap::new(), remedy_key: "fixture".into(), }, )) }
    fn network_apply( &self, _request: &wefton_contracts::platform_records::NetworkApplyRequest, ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> { Err(fake_error()) }
    fn exec_bounded( &self, _request: &wefton_contracts::platform_records::BoundedExecRequest, ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::platform::RegistrationPort for InputFake {
    fn plan( &self, _request: &wefton_execution_ports::platform::RegistrationPlanRequest, ) -> Result<wefton_contracts::platform_recovery_records::RegistrationResult, WeftonError> { Err(fake_error()) }
    fn apply( &self, _request: &wefton_execution_ports::platform::RegistrationApplyRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result<wefton_contracts::platform_recovery_records::RegistrationResult, WeftonError> { Err(fake_error()) }
    fn disable( &self, _request: &wefton_execution_ports::platform::RegistrationDisableRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, WeftonError> { Err(fake_error()) }
    fn remove( &self, _request: &wefton_execution_ports::platform::RegistrationRemoveRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::http::HttpPort for InputFake {
    fn transfer_from_hosts( &self, _request: &wefton_execution_ports::http::HttpTransferRequest, _hosts: &[String], _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>, ) -> Result< wefton_execution_ports::http::HttpTransferResult, WeftonError, > { Err(fake_error()) }
    fn transfer( &self, _request: &wefton_execution_ports::http::HttpTransferRequest, ) -> Result< wefton_execution_ports::http::HttpTransferResult, WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::os_events::OsEventSource for InputFake {
    fn observe_clock( &self, _clock: &wefton_contracts::platform_policy_records::OperationClock, ) -> Result< wefton_contracts::platform_policy_records::OperationClock, WeftonError> { Err(fake_error()) }
    fn run( &self, _scope: &wefton_contracts::platform_records::PlatformScope, _deadline: &wefton_contracts::platform_records::PlatformDeadline, _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent), ) -> Result<(), WeftonError> { Err(fake_error()) }
}
pub struct FakeStatusExclusion;
#[rustfmt::skip]
impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status( &self, _repo: &std::path::Path, _entry: &str, 
_git: &wefton_foundation::git_repo::GitRepo) -> wefton_execution_ports::process::StatusExcludeOutcome { wefton_execution_ports::process::StatusExcludeOutcome::Skipped { reason: wefton_execution_ports::process::StatusExcludeSkipReason::ReadFailed } }
}
pub struct RefusingRuntimeProbeInput;
#[rustfmt::skip]
impl wefton_execution_ports::transport::RuntimeProbeInputPort for RefusingRuntimeProbeInput {
    fn context( &self, _runtime_id: &str, ) -> Result< wefton_contracts::usage_records::RuntimeProbeContextInput, WeftonError, > { Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "service dependency unavailable".to_string(), details: std::collections::BTreeMap::new(), }) }
}
pub struct TestRunnerHost;
#[rustfmt::skip]
impl wefton_execution_ports::runner_host::RunnerHostPort for TestRunnerHost {
    fn daemon_spawn_request( &self, _: &str, ) -> Result< wefton_execution_ports::process::ProcessSpawnRequest, WeftonError, > { Err(fake_error()) }
    fn self_pid(&self,) -> Result<u32, WeftonError> { Ok(4242) }
    fn process_start_identity( &self, _: u32, _: std::time::Duration, ) -> Result<Option<std::time::SystemTime>, WeftonError> { Err(fake_error()) }
    fn terminate_tree( &self, _: u32, _: Option<std::time::SystemTime>, _: wefton_execution_ports::runner_host::RunnerTerminationPolicy, _: std::time::Duration, ) -> Result< wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError, > { Err(fake_error()) }
}
pub struct FakeGitRun;
#[rustfmt::skip]
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git( &self, _cwd: &std::path::Path, _args: &[String], _env: &wefton_contracts::child_env::ChildEnvironment, _input: Option<&[u8]>, 
_repo: &wefton_foundation::git_repo::GitRepo) -> Result< wefton_execution_ports::process::GitRunOutput, WeftonError> { Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused Git runner".to_owned(), details: Default::default(), }) }
}

pub fn inputs(
    clock: std::sync::Arc<FixedClock>,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
    std::sync::Arc<State>,
    std::sync::Arc<InputFake>,
    tempfile::TempDir,
) {
    use std::sync::Arc;
    let fs = Arc::new(InputFake::default());
    let (state_inputs, execution_inputs, state, data) =
        inputs_with_ports(clock, transport, fs.clone(), Arc::new(FakeGitRun));
    (state_inputs, execution_inputs, state, fs, data)
}

pub fn inputs_with_ports(
    clock: std::sync::Arc<FixedClock>,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
    std::sync::Arc<State>,
    // wefton's data folder: the rig holds it, not the state, which a retry
    // thread may still hold when the test ends.
    tempfile::TempDir,
) {
    use std::sync::Arc;
    let f = Arc::new(InputFake::default());
    let state = Arc::new(State {
        global: Store::default(),
        project: Store::default(),
        project_id: "p1".into(),
        audit: Audit::default(),
        filesystem: filesystem.clone(),
        credentials: f.clone(),
    });
    let data = tempfile::tempdir().expect("fixture data folder");
    let fixture_data_dir = data.path().to_path_buf();
    let state_inputs = wefton_state_ports::compose::StateInputs {
        state: state.clone(),
        filesystem,
        folder_guard: f.clone(),
        token_issuer: f.clone(),
        token_verifier: f.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: fixture_data_dir.clone(),
    };
    let execution_inputs = wefton_execution_ports::compose::ExecutionInputs {
        process: f.clone(),
        probe: f.clone(),
        backend: f.clone(),
        retained_backend: None,
        verification_probe: None,
        registration: f.clone(),
        http: f.clone(),
        clock,
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "fixture".into(),
            data_dir_identity: fixture_data_dir.to_string_lossy().into_owned(),
            project_id: None,
        },
        transports: vec![transport],
        status_exclusion: Arc::new(FakeStatusExclusion),
        child_environment: Default::default(),
        git_run,
        runner_host: Arc::new(TestRunnerHost),
        runtime_probe_inputs: Arc::new(RefusingRuntimeProbeInput),
        os_events: f,
    };
    (state_inputs, execution_inputs, state, data)
}

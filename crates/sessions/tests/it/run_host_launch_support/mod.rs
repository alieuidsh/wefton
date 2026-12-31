pub(super) mod fixture_data_dir;
pub mod record_failing;

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_execution_ports::clock::{ClockPort, PairedSample};
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_feature_ports::lifecycle_events::LifecycleClocks;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type ResultOf<T> = Result<T, WeftonError>;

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
            started_utc: UNIX_EPOCH
                + Duration::from_millis(self.millis.load(std::sync::atomic::Ordering::SeqCst)),
            remaining_ms: budget_ms,
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            absolute_not_after_utc: Some(
                UNIX_EPOCH
                    + Duration::from_millis(
                        self.millis.load(std::sync::atomic::Ordering::SeqCst) + budget_ms,
                    ),
            ),
            phase: phase.into(),
            cancel_revision: 0,
            clock_evidence: ClockEvidence::VerifiedWithBaseline {
                boot_identity: "fixture-boot".into(),
                source: "LinuxBoottimeMonotonic".into(),
                sampled_utc: UNIX_EPOCH
                    + Duration::from_millis(self.millis.load(std::sync::atomic::Ordering::SeqCst)),
                awake_ms: 0,
                suspend_inclusive_ms: 0,
            },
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
            // Hand-set fixture runs keep exact ids; the poll loop pins fresh
            // production ids (`run_` + 32 hex) recorded in the runs
            // collection, which no fixture can name up front.
            let pinned = scope.run_id.as_deref().is_some_and(|id| {
                (id.len() == 36
                    && id.starts_with("run_")
                    && id.bytes().skip(4).all(|b| b.is_ascii_hexdigit()))
                    || id.starts_with("ask-")
            });
            assert!(
                matches!(
                    scope.run_id.as_deref(),
                    Some("run1" | "run2" | "run3" | "run4" | "run5" | "run6")
                ) || pinned,
                "unexpected run scope: {:?}",
                scope.run_id
            );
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

fn unsupported() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "fixture operation unsupported".into(),
        details: Default::default(),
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
                message: "invalid tree identity in session launch fixture".into(),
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
                message: "invalid lifecycle claim in session launch fixture".into(),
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
pub struct Audit {
    rows: Mutex<Vec<wefton_state_ports::audit::AuditRecord>>,
    pub on_session_run: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
#[rustfmt::skip]
impl wefton_state_ports::audit::AuditPort for Audit {
    fn read_tail(&self, limit: usize, _: &mut dyn FnMut(u64)) -> ResultOf<Vec<wefton_state_ports::audit::AuditRecord>> { let rows = self.rows.lock().unwrap(); Ok(rows[rows.len().saturating_sub(limit)..].to_vec()) }
    fn read_since(&self, after: u64, _: &mut dyn FnMut(u64)) -> ResultOf<Vec<wefton_state_ports::audit::AuditRecord>> { Ok(self.rows.lock().unwrap().iter().filter(|r| r.seq > after).cloned().collect()) }
    fn append(&self, event: &wefton_state_ports::audit::SanitizedAuditEvent, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditRecord> {
        use wefton_foundation::core_error::JsonValue;
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event);
        let JsonValue::Object(fields) = value else { return Err(unsupported()) };
        let string = |key: &str| match fields.get(key) { Some(JsonValue::String(s)) => Ok(s.clone()), _ => Err(unsupported()) };
        if fields.get("action") == Some(&JsonValue::String("session.run".into())) && let Some(action) = self.on_session_run.lock().unwrap().take() { action(); }
        let mut rows = self.rows.lock().unwrap();
        if let Some(row) = rows.iter().find(|row| &row.raw == value) { return Ok(row.clone()); }
        let record = wefton_state_ports::audit::AuditRecord { seq: rows.len() as u64 + 1, ts: UNIX_EPOCH, actor: string("actor")?, action: string("action")?, scope: fields.get("scope").cloned().ok_or_else(unsupported)?, correlation_id: fields.get("correlationId").cloned().ok_or_else(unsupported)?, data: fields.get("data").cloned().ok_or_else(unsupported)?, prev_hash: String::new(), hash: String::new(), raw: value.clone() };
        rows.push(record.clone()); Ok(record)
    }
    fn verify(&self, _: &wefton_state_ports::audit::AuditVerifyOptions, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditVerification> { Err(unsupported()) }
    fn archive(&self, _: &wefton_state_ports::audit::AuditArchiveRequest, _: &mut dyn FnMut(u64)) -> ResultOf<wefton_state_ports::audit::AuditArchiveResult> { Err(unsupported()) }
}

#[derive(Default)]
pub struct Store {
    rows: Mutex<HashMap<(String, String), wefton_state_ports::store::StoredRecord>>,
    pub fail_memory_list: std::sync::atomic::AtomicBool,
    failed_insert_collection: Mutex<Option<String>>,
    pub fail_selection_read: std::sync::atomic::AtomicBool,
    pub fail_audit_lock_on: std::sync::atomic::AtomicUsize,
    /// Inject one descriptive read failure after each staged answer.
    pub answer_read_fault: std::sync::atomic::AtomicU8,
    pub answer_read_armed: std::sync::atomic::AtomicBool,
    pub answer_read_hits: std::sync::atomic::AtomicUsize,
    pub steer_read_fail_at: std::sync::atomic::AtomicUsize,
    pub steer_read_calls: std::sync::atomic::AtomicUsize,
}
impl Store {
    fn answer_fault(&self, which: u8) -> ResultOf<()> {
        use std::sync::atomic::Ordering;
        if self.answer_read_fault.load(Ordering::SeqCst) == which
            && self.answer_read_armed.swap(false, Ordering::SeqCst)
        {
            self.answer_read_hits.fetch_add(1, Ordering::SeqCst);
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected descriptive read failure".into(),
                details: Default::default(),
            });
        }
        Ok(())
    }
    #[allow(dead_code)]
    pub fn fail_insert_once(&self, collection: &str) {
        *self.failed_insert_collection.lock().unwrap() = Some(collection.into());
    }

    /// Every insert into `collection` fails: a settlement is tried several
    /// times, so one refused insert no longer fails it.
    #[allow(dead_code)] // not every test binary that shares this file uses it
    pub fn fail_insert_always(&self, collection: &str) {
        *self.failed_insert_collection.lock().unwrap() = Some(format!("always:{collection}"));
    }

    fn check_insert(&self, collection: &str) -> ResultOf<()> {
        let mut failure = self.failed_insert_collection.lock().unwrap();
        let always = failure.as_deref().and_then(|c| c.strip_prefix("always:")) == Some(collection);
        if always || failure.as_deref() == Some(collection) {
            if !always {
                *failure = None;
            }
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: format!("fixture refused an insert into {collection}"),
                details: Default::default(),
            });
        }
        Ok(())
    }
}
struct Lock;
impl wefton_state_ports::store::AdvisoryLock for Lock {
    fn touch(&self) -> ResultOf<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> ResultOf<()> {
        Ok(())
    }
}
#[rustfmt::skip]
thread_local! {
    static BUSY_ORIGINAL: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static LAST_READS: std::cell::RefCell<[String; 2]> = Default::default();
}

/// While set, the look at a waking message's generation meets a busy store:
/// the read of its original that follows the look's two reads of the message.
/// Other readers of the original are served.
#[allow(dead_code)]
pub fn busy_generation_look(original: Option<&'static str>) {
    BUSY_ORIGINAL.with(|busy| busy.set(original));
}

fn busy_read(collection: &str, id: &str) -> ResultOf<()> {
    let key = format!("{collection}/{id}");
    let before = LAST_READS.with(|reads| {
        let mut reads = reads.borrow_mut();
        let before = reads.clone();
        *reads = [before[1].clone(), key.clone()];
        before
    });
    let original = BUSY_ORIGINAL.with(|busy| busy.get());
    if original.is_none_or(|original| key != format!("messages/{original}"))
        || before != ["messages/m1", "messages/m1"]
    {
        return Ok(());
    }
    // Leave the pattern in place for the tries that follow.
    LAST_READS.with(|reads| *reads.borrow_mut() = before);
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "lock wait timed out".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
        )]
        .into(),
    })
}

impl wefton_state_ports::store::StorePort for Store {
    /// All or nothing, as the store's commands are.
    fn run_project_command(
        &self,
        _project: &str,
        _review: bool,
        _decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> ResultOf<()>,
    ) -> ResultOf<()> {
        let before = self.rows.lock().unwrap().clone();
        let mut result = op();
        if result.is_ok() && conflicts_now(&before, &self.rows.lock().unwrap()) {
            result = Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "row version mismatch".into(),
                details: Default::default(),
            });
        }
        if result.is_err() {
            *self.rows.lock().unwrap() = before;
        }
        result
    }
    fn get(&self, c: &str, id: &str) -> ResultOf<Option<wefton_state_ports::store::StoredRecord>> {
        if c == "messages" && id == "steer-fault" {
            use std::sync::atomic::Ordering;
            let call = self.steer_read_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.steer_read_fail_at.load(Ordering::SeqCst) {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "injected carried steering read failure".into(),
                    details: Default::default(),
                });
            }
        }
        if c == "tasks" && id == "t1" {
            self.answer_fault(2)?;
        }
        if c == "tasks" && id == "other" {
            self.answer_fault(3)?;
        }
        if c == wefton_sessions::runtime_account_failover::SELECTION_COLLECTION
            && self
                .fail_selection_read
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(unsupported());
        }
        busy_read(c, id)?;
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(c.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        c: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> ResultOf<Vec<wefton_state_ports::store::StoredRecord>> {
        if c == "tasks" {
            self.answer_fault(1)?;
        }
        busy_task_list(c)?;
        if c == "project-memory"
            && self
                .fail_memory_list
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "project memory store unavailable".into(),
                details: [(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("memory_store_corrupt".into()),
                )]
                .into(),
            });
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), row)| name == c && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(
        &self,
        c: &str,
        record: &wefton_state_ports::store::InsertRecord,
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>>
    {
        self.check_insert(c)?;
        busy_record(c)?;
        hand_over(self, c, record);
        let mut rows = self.rows.lock().unwrap();
        let key = (c.into(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(conflict());
        }
        let row = wefton_state_ports::store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: as_seeded(c, record),
        };
        rows.insert(key, row.clone());
        if c == "reply-settlements" {
            self.answer_read_armed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(wefton_state_ports::store::DurableCommit { value: row })
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        version: Option<u64>,
        f: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> ResultOf<Option<wefton_state_ports::store::StoredRecord>>,
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>>
    {
        self.check_busy(c)?;
        let mut rows = self.rows.lock().unwrap();
        let key = (c.into(), id.into());
        let old = rows.get(&key).ok_or_else(conflict)?;
        if version.is_some_and(|v| v != old.version) {
            return Err(conflict());
        }
        let mut next = old.clone();
        if let Some(row) = f(&mut next)? {
            next = row;
        }
        unnamed(c, id, &mut next.fields);
        next.version = old.version + 1;
        rows.insert(key, next.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: next })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> ResultOf<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
    > {
        Err(unsupported())
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        version: Option<u64>,
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<bool>> {
        let mut rows = self.rows.lock().unwrap();
        let key = (c.into(), id.into());
        if let Some(row) = rows.get(&key)
            && version.is_some_and(|v| v != row.version)
        {
            return Err(conflict());
        }
        Ok(wefton_state_ports::store::DurableCommit {
            value: rows.remove(&key).is_some(),
        })
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: bool,
    ) -> ResultOf<Vec<String>> {
        Err(unsupported())
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> ResultOf<wefton_state_ports::store::InsertRecord>,
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<Vec<String>>> {
        Err(unsupported())
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> {
        use wefton_state_ports::store::{AuditedChange, DurableCommit, StoredRecord};
        for change in changes {
            if let AuditedChange::Replace { collection, .. } = change {
                self.check_busy(collection)?;
            }
        }
        // One row's side effects, exactly as its single write has them:
        // the handover lands before the rows lock (it takes the lock
        // itself), like the single insert that hands over before its
        // duplicate check, so a failing batch keeps the handed row too.
        for change in changes {
            if let AuditedChange::Insert { collection, record } = change {
                hand_over(self, collection, record);
            }
        }
        let mut rows = self.rows.lock().unwrap();
        let mut next = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.check_insert(collection)?;
                    busy_record(collection)?;
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(conflict());
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: as_seeded(collection, record),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    let old = next.get(&key).ok_or_else(conflict)?;
                    if old.version != record.version {
                        return Err(conflict());
                    }
                    let mut updated = record.clone();
                    unnamed(collection, &updated.id, &mut updated.fields);
                    updated.version += 1;
                    next.insert(key, updated);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next.get(&key).map(|r| r.version) != Some(*version) {
                        return Err(conflict());
                    }
                    next.remove(&key);
                }
                _ => return Err(unsupported()),
            }
        }
        *rows = next;
        drop(rows);
        // A staged answer arms the injected read fault, like the single
        // insert does: only a committed batch arms it, never a refused one.
        if changes.iter().any(|change| {
            matches!(change, AuditedChange::Insert { collection, .. } if collection == "reply-settlements")
        }) {
            self.answer_read_armed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(DurableCommit { value: () })
    }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> {
        self.commit_audited(changes, obligations)
    }
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> ResultOf<wefton_state_ports::store::DurableCommit<()>> {
        use wefton_foundation::core_error::{JsonNumber, JsonValue as V};
        use wefton_state_ports::store::{
            AuditedChange as C, DurableCommit, StoredRecord, validate_audited_batch,
        };
        validate_audited_batch(changes, obligations)?;
        for change in changes {
            if let C::Insert { collection, .. } | C::Replace { collection, .. } = change {
                self.check_busy(collection)?;
            }
        }
        let mut rows = self.rows.lock().unwrap();
        let mut next = rows.clone();
        let mut sources = Vec::new();
        for change in changes {
            if matches!(change, C::Fence { .. }) {
                continue;
            }
            let (collection, id, operation, version) = match change {
                C::Insert { collection, record } => {
                    self.check_insert(collection)?;
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(conflict());
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                    (collection, &record.id, "insert", 1)
                }
                C::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.get(&key).map(|r| r.version) != Some(record.version) {
                        return Err(conflict());
                    }
                    let mut row = record.clone();
                    row.version += 1;
                    let version = row.version;
                    next.insert(key, row);
                    (collection, &record.id, "replace", version)
                }
                C::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next.get(&key).map(|r| r.version) != Some(*version) {
                        return Err(conflict());
                    }
                    next.remove(&key);
                    (collection, id, "delete", *version)
                }
                C::Fence { .. } => return Err(unsupported()),
            };
            sources.push(V::Object(
                [
                    ("collection".into(), V::String(collection.clone())),
                    ("id".into(), V::String(id.clone())),
                    ("operation".into(), V::String(operation.into())),
                    ("version".into(), V::Number(JsonNumber::Unsigned(version))),
                ]
                .into(),
            ));
        }
        let keys: Vec<V> = obligations
            .iter()
            .map(|o| V::String(o.key.clone()))
            .collect();
        for (ordinal, obligation) in obligations.iter().enumerate() {
            let key = ("audit-obligations".into(), obligation.key.clone());
            if next.contains_key(&key) {
                return Err(conflict());
            }
            let fields = [
                ("key".into(), V::String(obligation.key.clone())),
                ("batch_key".into(), keys[0].clone()),
                ("batch_keys".into(), V::Array(keys.clone())),
                (
                    "ordinal".into(),
                    V::Number(JsonNumber::Unsigned(ordinal as u64)),
                ),
                (
                    "after_seq".into(),
                    V::Number(JsonNumber::Unsigned(obligation.after_seq)),
                ),
                (
                    "event".into(),
                    wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event)
                        .clone(),
                ),
                ("sources".into(), V::Array(sources.clone())),
            ]
            .into();
            next.insert(
                key,
                StoredRecord {
                    id: obligation.key.clone(),
                    version: 1,
                    fields,
                },
            );
        }
        *rows = next;
        Ok(DurableCommit { value: () })
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> ResultOf<Box<dyn wefton_state_ports::store::AdvisoryLock>> {
        use std::sync::atomic::Ordering::SeqCst;
        if path.ends_with("audit-obligations.lock")
            && self
                .fail_audit_lock_on
                .try_update(SeqCst, SeqCst, |count| count.checked_sub(1))
                == Ok(1)
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "fixture refused the audit lock".into(),
                details: [(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String(
                        "fixture_audit_lock_failed".into(),
                    ),
                )]
                .into(),
            });
        }
        Ok(Box::new(Lock))
    }
}
fn conflict() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: "fixture conflict".into(),
        details: Default::default(),
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RecoveryBinding {
    Fake,

    Production,
}

#[allow(dead_code)]
pub fn production_message_recovery(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery> {
    std::sync::Arc::new(
        wefton_messages::tasks_messages::recovery_settlement::production_settlement(state, clock),
    )
}

#[allow(dead_code)]
pub fn bound_message_recovery(
    binding: RecoveryBinding,
    fake: std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> (
    std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>,
    Option<std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>>,
) {
    match binding {
        RecoveryBinding::Fake => (fake, None),
        RecoveryBinding::Production => {
            let owner = production_message_recovery(state, clock);
            (owner.clone(), Some(owner))
        }
    }
}

#[allow(dead_code)]
pub struct State {
    pub global: Store,
    pub project: Store,
    pub project_b: Store,
    pub project_id: String,
    pub audit: Audit,
    pub filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    pub credentials: std::sync::Arc<dyn wefton_state_ports::credentials::CredentialPort>,
    pub(super) data_dir: fixture_data_dir::FixtureDataDir,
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
        } else if project == "p2" {
            Ok(&self.project_b)
        } else {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "fixture project not found".into(),
                details: Default::default(),
            })
        }
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub struct RetrySync {
    phase: Mutex<u8>,
    signal: Condvar,
}

#[allow(dead_code)]
impl RetrySync {
    pub fn set(&self, phase: u8) {
        *self.phase.lock().unwrap() = phase;
        self.signal.notify_all();
    }

    pub fn wait_for(&self, phase: u8, what: &str) {
        let (guard, outcome) = self
            .signal
            .wait_timeout_while(
                self.phase.lock().unwrap(),
                Duration::from_secs(10),
                |seen| *seen < phase,
            )
            .unwrap();
        assert!(
            *guard >= phase && !outcome.timed_out(),
            "the retry thread must signal {what} within the bound"
        );
    }
}

#[allow(dead_code)]
/// A scripted reply that stands for a turn stopped with no final answer.
pub const ENDED_WITHOUT_REPLY: &str = "fixture-ended-without-reply";
#[allow(dead_code)]
pub const ENDED_WITH_DRAFT: &str = "fixture-ended-with-draft: ";

#[allow(dead_code)]
/// Whether the scripted turn ended with an answer, and how it did not.
pub fn scripted_end(
    reply: &str,
) -> (
    bool,
    wefton_contracts::turn_contract::TurnStatus,
    Option<String>,
) {
    use wefton_contracts::turn_contract::TurnStatus;
    if reply == ENDED_WITHOUT_REPLY || reply.starts_with(ENDED_WITH_DRAFT) {
        (false, TurnStatus::Failed, Some("IncompleteReply".into()))
    } else {
        (true, TurnStatus::Completed, None)
    }
}

thread_local! {
    static BUSY_TASK_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[allow(dead_code)]
/// This test's store answers the next `count` task writes that follow a
/// settled reply with a lock held too long.
pub fn busy_task_writes_after_reply(count: usize) {
    BUSY_TASK_WRITES.with(|busy| busy.set(count));
}

impl Store {
    fn check_busy(&self, collection: &str) -> ResultOf<()> {
        let replied = || {
            let rows = self.rows.lock().unwrap();
            rows.keys()
                .any(|(name, _)| name == "settled-replies" || name == "reply-settlements")
        };
        if collection != "tasks" || BUSY_TASK_WRITES.with(|busy| busy.get()) == 0 || !replied() {
            return Ok(());
        }
        BUSY_TASK_WRITES.with(|busy| busy.set(busy.get() - 1));
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "lock wait timed out".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
            )]
            .into(),
        })
    }
}

thread_local! {
    static NOTE_TURN: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

#[allow(dead_code)]
/// This test's assignment message is seeded as a note that names no task, and
/// its task, past its first assignment, is held by `holder`.
pub fn turn_woken_by_a_note(holder: &'static str) {
    NOTE_TURN.with(|note| note.set(Some(holder)));
}

fn as_seeded(
    collection: &str,
    record: &wefton_state_ports::store::InsertRecord,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let mut fields = record.fields.clone();
    let Some(holder) = NOTE_TURN.with(|note| note.get()) else {
        return fields;
    };
    if collection == "messages" && record.id == "m1" {
        fields.remove("task_id");
    }
    if collection == "tasks" {
        fields.insert(
            "ownerEpoch".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        fields.insert("assignee".into(), JsonValue::String(holder.into()));
    }
    fields
}

/// The note names no task, however its row was written.
fn unnamed(
    collection: &str,
    id: &str,
    fields: &mut std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) {
    if NOTE_TURN.with(|note| note.get()).is_some() && collection == "messages" && id == "m1" {
        fields.remove("task_id");
    }
}

#[allow(dead_code)]
/// Whether every scripted turn ends with an answer.
pub fn ok_end(replies: &[String]) -> bool {
    !replies
        .iter()
        .any(|reply| reply.trim().is_empty() || !scripted_end(reply).0)
}

/// The host's own message that lets a turn without an answer go on.
#[allow(dead_code)]
pub fn is_continuation(
    body: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> bool {
    use wefton_foundation::core_error::JsonValue;
    body.get("kind") == Some(&JsonValue::String("worker_completion".into()))
        && body.get("continuation") == Some(&JsonValue::Bool(true))
}

thread_local! {
    static BUSY_RECORD_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Refuse the next `busy` writes of a turn checkpoint.
#[allow(dead_code)]
pub fn busy_turn_checkpoint_writes(busy: usize) {
    BUSY_RECORD_WRITES.with(|writes| writes.set(busy));
}

fn busy_record(collection: &str) -> ResultOf<()> {
    if collection != "turn-intents" || BUSY_RECORD_WRITES.with(|writes| writes.get()) == 0 {
        return Ok(());
    }
    BUSY_RECORD_WRITES.with(|writes| writes.set(writes.get() - 1));
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "lock wait timed out".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
        )]
        .into(),
    })
}

thread_local! {
    static BUSY_TASK_LISTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While set, this test's task listings meet a busy store.
#[allow(dead_code)]
pub fn busy_task_lists(busy: bool) {
    BUSY_TASK_LISTS.with(|flag| flag.set(busy));
}

fn busy_task_list(collection: &str) -> ResultOf<()> {
    if collection != "tasks" || !BUSY_TASK_LISTS.with(|flag| flag.get()) {
        return Ok(());
    }
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "lock wait timed out".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
        )]
        .into(),
    })
}

type Rows = HashMap<(String, String), wefton_state_ports::store::StoredRecord>;

thread_local! {
    static CONFLICT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static HANDED_OVER: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Another writer is first once: the next command that adds a row to the
/// collection commits nothing and is run again by the store.
#[allow(dead_code)]
pub fn another_writer_first(collection: &'static str) {
    CONFLICT.with(|conflict| conflict.set(Some(collection)));
}

fn conflicts_now(before: &Rows, after: &Rows) -> bool {
    CONFLICT.with(|conflict| {
        let added = conflict.get().is_some_and(|collection| {
            after
                .keys()
                .any(|key| key.0 == collection && !before.contains_key(key))
        });
        if added {
            conflict.set(None);
        }
        added
    })
}

/// The leader gives the writer this task just after its turn has answered.
#[allow(dead_code)]
pub fn handed_over_during_the_turn(task: &'static str) {
    HANDED_OVER.with(|handed| handed.set(Some(task)));
}

/// Made as the turn's record is written, at the time the turn ended.
fn hand_over(store: &Store, collection: &str, record: &wefton_state_ports::store::InsertRecord) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    if collection != "turn-intents" {
        return;
    }
    let Some(task) = HANDED_OVER.with(|handed| handed.take()) else {
        return;
    };
    let Some(JsonValue::Number(JsonNumber::Unsigned(ended))) = record.fields.get("atMs") else {
        return;
    };
    let at = wefton_messages::msg_send::message_time::format_time(
        UNIX_EPOCH + Duration::from_millis(*ended),
    )
    .expect("a printable time");
    let text = |value: &str| JsonValue::String(value.into());
    let row = wefton_state_ports::store::StoredRecord {
        id: task.into(),
        version: 1,
        fields: [
            ("projectId", text("p1")),
            ("assignee", text("a1")),
            ("state", text("ASSIGNED")),
            ("creator", text("leader")),
            ("description", text("a second brief")),
            ("assignedAt", text(&at)),
            ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(2))),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect(),
    };
    store
        .rows
        .lock()
        .unwrap()
        .insert(("tasks".into(), task.into()), row);
}

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{
    EffectEvidence, LifecycleEvent, LifecycleEventKind, RecoveryDisposition, RecoveryFlushRequest,
    RecoveryFlushResult, RecoveryFlushStatus, RecoveryItem, RecoveryReconcileRequest,
    RecoveryReconcileResult, RecoveryReconcileStatus, UnableToContinueReason,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::{held_value_registry, redacted_event_value, register_held_value};
use wefton_session_rules::recovery_decision::{RecoveryCompatibility, RecoveryDecision};
use wefton_sessions::notice_builder::NoticeLanguage;
use wefton_sessions::sessions::recovery_provider::{
    flush, localized_summary, persist_summary, reconcile, recovery_reason_key,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StorePort, StoredRecord, VersionedPatch,
};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "alice".into(),
        data_dir_identity: "data-1".into(),
        project_id: Some("s15-project".into()),
    }
}

fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-1".into(),
        phase: "recovery".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
        clock_evidence: ClockEvidence::Verified,
    }
}

fn base_request() -> RecoveryReconcileRequest {
    RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: scope(),
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: deadline(),
        cancel_ref: "cancel-1".into(),
    }
}

fn base_event() -> LifecycleEvent {
    LifecycleEvent {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "event-req".into(),
        scope: scope(),
        reason_code: "recovery".into(),
        event_id: "event-1".into(),
        event_sequence: 1,
        boot_identity: "boot-1".into(),
        login_session_identity: "login-1".into(),
        event: LifecycleEventKind::Resume,
        observed_at: UNIX_EPOCH,
        notice_deadline: None,
        clock_evidence: ClockEvidence::Verified,
        stop_intent_revision: 1,
        relaunch_attempt_ledger_ref: None,
    }
}

fn item(
    disposition: Option<RecoveryDisposition>,
    effect: EffectEvidence,
    reason: &str,
) -> RecoveryItem {
    RecoveryItem {
        work_identity_ref: "task-1".into(),
        disposition,
        lifecycle_state_ref: "lifecycle-1".into(),
        reason_code: reason.into(),
        checkpoint_ref: Some("checkpoint-1".into()),
        attempt_ref: Some("attempt-1".into()),
        effect_evidence: effect,
        idempotency_evidence_ref: None,
        safe_retry_after: None,
        human_action_key: None,
    }
}

fn json_str<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match value {
        JsonValue::Object(map) => match map.get(key) {
            Some(JsonValue::String(text)) => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn decision(status: RecoveryReconcileStatus, items: Vec<RecoveryItem>) -> RecoveryDecision {
    RecoveryDecision {
        result: RecoveryReconcileResult {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "s15-request-1".into(),
            scope: scope(),
            reason_code: "recovery".into(),
            status,
            items,
            summary_notice_id: "summary-1".into(),
        },
        compatibility: RecoveryCompatibility,
    }
}

#[derive(Default)]
struct FakeMessages {
    flush_calls: Mutex<usize>,
    settle_calls: Mutex<usize>,
    settled_ids: Mutex<Vec<String>>,
    fail_settle: bool,
    failures_remaining: Mutex<usize>,
}

impl wefton_feature_ports::messages::MessageRecovery for FakeMessages {
    fn flush_journal(
        &self,
        request: &RecoveryFlushRequest,
    ) -> Result<RecoveryFlushResult, WeftonError> {
        *self.flush_calls.lock().expect("fake lock") += 1;
        Ok(RecoveryFlushResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: RecoveryFlushStatus::Durable,
            flush_id: "flush-1".into(),
            committed_revisions: vec![],
            pending_operation_ids: vec![],
            unconfirmed_tree_ids: vec![],
            completed_at: Some(UNIX_EPOCH),
        })
    }

    fn settle_message(
        &self,
        task_id: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        if self.fail_settle {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "lock timeout".into(),
                details: BTreeMap::new(),
            });
        }
        let mut failures = self.failures_remaining.lock().expect("fake lock");
        if *failures > 0 {
            *failures -= 1;
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "lock timeout".into(),
                details: BTreeMap::new(),
            });
        }
        *self.settle_calls.lock().expect("fake lock") += 1;
        self.settled_ids
            .lock()
            .expect("fake lock")
            .push(task_id.to_string());
        Ok(wefton_feature_ports::messages::SettlementResult)
    }
}

#[derive(Default)]
struct FakeStore {
    rows: Mutex<BTreeMap<String, StoredRecord>>,
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let key = format!("{collection}:{id}");
        Ok(self.rows.lock().expect("fake lock").get(&key).cloned())
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(vec![])
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = format!("{collection}:{}", record.id);
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        let mut rows = self.rows.lock().expect("fake lock");
        if rows.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "duplicate".into(),
                details: BTreeMap::new(),
            });
        }
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = format!("{collection}:{id}");
        let mut rows = self.rows.lock().expect("fake lock");
        let row = rows.get_mut(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if let Some(expected) = expected_version
            && row.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version".into(),
                details: BTreeMap::new(),
            });
        }
        row.version += 1;
        if let Some(next) = mutator(row)? {
            *row = next;
        }
        Ok(DurableCommit { value: row.clone() })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit { value: false })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(vec![])
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }
}

#[test]
fn recovery_unknown_effect() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::Unknown,
            "work",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
    assert!(out.items[0].disposition.is_none());
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f1_resume_idempotent() {
    let messages = FakeMessages::default();
    let held = held_value_registry();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first");
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second");
    assert_eq!(first, second);
    assert_eq!(first.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(first.summary_notice_id, "summary-1");
    let summary = localized_summary(&first, NoticeLanguage::En, &held);
    let en = localized_summary(&first, NoticeLanguage::En, &held);
    let zh = localized_summary(&first, NoticeLanguage::ZhTw, &held);
    let en_body = json_str(redacted_event_value(&en), "body").unwrap_or("");
    let zh_body = json_str(redacted_event_value(&zh), "body").unwrap_or("");
    assert!(en_body.contains("resumed"));
    assert!(zh_body.contains("已繼續"));
    let store = FakeStore::default();
    let id1 = persist_summary(&first, &summary, &store).expect("persist");
    let id2 = persist_summary(&second, &summary, &store).expect("persist again");
    assert_eq!(id1, id2);
    assert_eq!(id1, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f1_verified_resume_idempotent() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first");
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second");
    assert_eq!(first, second);
    assert_eq!(
        first.items[0].disposition,
        Some(RecoveryDisposition::Resumed)
    );
    assert_eq!(first.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(first.status, RecoveryReconcileStatus::Complete);
    assert_eq!(first.summary_notice_id, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f2_unverified_resume() {
    let messages = FakeMessages::default();
    let held = held_value_registry();
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(
            Some(RecoveryDisposition::UnableToContinue(
                UnableToContinueReason::Transient,
            )),
            EffectEvidence::NotSent,
            "resume:unverified",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert_eq!(
        out.items[0].disposition,
        Some(RecoveryDisposition::UnableToContinue(
            UnableToContinueReason::Transient
        ))
    );
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("Retry recovery after the stated condition is resolved."));
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f2_unverified_resume_held() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(
            Some(RecoveryDisposition::UnableToContinue(
                UnableToContinueReason::Transient,
            )),
            EffectEvidence::NotSent,
            "resume:unverified",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert_eq!(
        out.items[0].disposition,
        Some(RecoveryDisposition::UnableToContinue(
            UnableToContinueReason::Transient
        ))
    );
    let held = held_value_registry();
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("Retry recovery after the stated condition is resolved."));
}

#[test]
fn f3_safe_fallback_once() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    let mut replacement = item(
        Some(RecoveryDisposition::Restarted),
        EffectEvidence::NotSent,
        "fallback",
    );
    replacement.attempt_ref = Some("attempt-2".into());
    let d = decision(RecoveryReconcileStatus::Complete, vec![replacement]);
    let first = reconcile(&request, &base_event(), &d, &messages).expect("first");
    request.checkpoint_revision = 2;
    let second = reconcile(&request, &base_event(), &d, &messages).expect("second");
    let third = reconcile(&request, &base_event(), &d, &messages).expect("third");
    assert_eq!(first, second);
    assert_eq!(second, third);
    assert_eq!(
        first.items[0].disposition,
        Some(RecoveryDisposition::Restarted)
    );
    assert_eq!(first.items[0].attempt_ref.as_deref(), Some("attempt-2"));
    assert_eq!(first.summary_notice_id, "summary-1");
    assert_eq!(first.request_id, request.request_id);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f3_safe_fallback_once_output() {
    let messages = FakeMessages::default();
    let mut replacement = item(
        Some(RecoveryDisposition::Restarted),
        EffectEvidence::NotSent,
        "fallback",
    );
    replacement.attempt_ref = Some("attempt-2".into());
    let d = decision(RecoveryReconcileStatus::Complete, vec![replacement]);
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first");
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second");
    let third = reconcile(&base_request(), &base_event(), &d, &messages).expect("third");
    assert_eq!(first, second);
    assert_eq!(second, third);
    assert_eq!(
        first.items[0].disposition,
        Some(RecoveryDisposition::Restarted)
    );
    assert_eq!(first.items[0].attempt_ref.as_deref(), Some("attempt-2"));
    assert_eq!(first.summary_notice_id, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f3_unknown_effect_blocks_fallback() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Restarted),
            EffectEvidence::Unknown,
            "fallback",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f3_unknown_effect_no_fallback() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Blocked,
        vec![item(None, EffectEvidence::Unknown, "fallback")],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
    assert_eq!(out.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn unable_is_blocked_without_checkpoint() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.checkpoint_revision = 0;
    let mut no_checkpoint = item(
        Some(RecoveryDisposition::UnableToContinue(
            UnableToContinueReason::UncertainEffect,
        )),
        EffectEvidence::Unknown,
        "checkpoint:none",
    );
    no_checkpoint.checkpoint_ref = None;
    let d = decision(RecoveryReconcileStatus::Pending, vec![no_checkpoint]);
    let out = reconcile(&request, &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(
        out.items[0].disposition,
        Some(RecoveryDisposition::UnableToContinue(
            UnableToContinueReason::UncertainEffect
        ))
    );
    assert!(out.items[0].checkpoint_ref.is_none());
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("Reconcile the external operation with the provider, then retry."));
}

#[test]
fn f4_no_checkpoint_unknown_effect() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.checkpoint_revision = 0;
    let mut no_checkpoint = item(None, EffectEvidence::Unknown, "checkpoint:none");
    no_checkpoint.checkpoint_ref = None;
    let d = decision(RecoveryReconcileStatus::Pending, vec![no_checkpoint]);
    let out = reconcile(&request, &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(
        out.items[0].disposition,
        Some(RecoveryDisposition::UnableToContinue(
            UnableToContinueReason::UncertainEffect
        ))
    );
    assert!(out.items[0].checkpoint_ref.is_none());
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
    assert_eq!(out.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    let held = held_value_registry();
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert_eq!(out.summary_notice_id, "summary-1");
    assert!(body.contains("Reconcile the external operation with the provider, then retry."));
}

#[test]
fn f5_expired_clock() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(None, EffectEvidence::NotSent, "clock:expired")],
    );
    let request = base_request();
    let out = reconcile(&request, &base_event(), &d, &messages).expect("first");
    let second = reconcile(&request, &base_event(), &d, &messages).expect("second");
    assert_eq!(out, second);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("clock:expired"));
}

#[test]
fn f5_unconfirmed_clock() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::NotSent, "clock:unconfirmed")],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    let held = held_value_registry();
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("clock:unconfirmed"));
    assert_eq!(out.summary_notice_id, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f5_unconfirmed_clock_holds() {
    let messages = FakeMessages::default();
    let held = held_value_registry();
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::NotSent, "clock:unconfirmed")],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("clock:unconfirmed"));
    let store = FakeStore::default();
    let id = persist_summary(&out, &summary, &store).expect("persist");
    assert_eq!(id, "summary-1");
}

#[test]
fn f6_foreign_identity() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(None, EffectEvidence::NotSent, "foreign_identity")],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert!(out.items[0].disposition.is_none());
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f9_cancel_wins() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.stop_intent_revision = 4;
    let mut event = base_event();
    event.stop_intent_revision = 5;
    event.event = LifecycleEventKind::IntentionalStop;
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(None, EffectEvidence::NotSent, "task:cancelled")],
    );
    let err = reconcile(&request, &event, &d, &messages).expect_err("stale");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains("cancellation"));
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f9_newer_cancellation_wins() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.stop_intent_revision = 4;
    let mut event = base_event();
    event.stop_intent_revision = 5;
    event.event = LifecycleEventKind::IntentionalStop;
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::NotSent, "task:cancelled")],
    );
    let err = reconcile(&request, &event, &d, &messages).expect_err("conflict");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f10_after_remote_acceptance() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Restarted),
            EffectEvidence::Accepted,
            "cut:post_acceptance",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f10_after_local_commit() {
    let messages = FakeMessages::default();
    let held = held_value_registry();
    let mut d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::Settled,
            "cut:local_commit",
        )],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first");
    d.result = first.clone();
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second");
    assert_eq!(first, second);
    assert_eq!(second.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(
        second.items[0].disposition,
        Some(RecoveryDisposition::Resumed)
    );
    assert_eq!(second.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(second.request_id, base_request().request_id);
    assert_eq!(second.summary_notice_id, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    let summary = localized_summary(&first, NoticeLanguage::En, &held);
    let store = FakeStore::default();
    persist_summary(&first, &summary, &store).expect("persist");
    persist_summary(&second, &summary, &store).expect("persist");
}

#[test]
fn f10_remote_acceptance_no_replay() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::Unknown,
            "cut:post_acceptance",
        )],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first");
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second");
    assert_eq!(first, second);
    assert_eq!(first.status, RecoveryReconcileStatus::Blocked);
    assert!(first.items[0].disposition.is_none());
    assert_eq!(first.items[0].effect_evidence, EffectEvidence::Unknown);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f11_interrupted_write_valid_record() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::Unknown,
            "write:intent",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(out.items[0].effect_evidence, EffectEvidence::Unknown);
    assert_eq!(out.items[0].work_identity_ref, "task-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn edge_recovery_reason_key() {
    let provider = wefton_sessions::sessions::recovery_provider::RecoveryProvider;
    assert_eq!(provider.clone(), provider);
    assert_eq!(
        recovery_reason_key(&UnableToContinueReason::UncertainEffect),
        "recovery.reason.uncertain_effect"
    );
}

#[test]
fn edge_flush_valid() {
    let messages = FakeMessages::default();
    let request = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "flush-req".into(),
        scope: scope(),
        reason_code: "flush".into(),
        event_id: "event-1".into(),
        owner_epoch: 1,
        work_ids: vec!["task-1".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "cancel".into(),
    };
    let result = flush(&request, &messages).expect("flush");
    assert_eq!(result.status, RecoveryFlushStatus::Durable);
    assert_eq!(*messages.flush_calls.lock().expect("fake lock"), 1);
}

#[test]
fn edge_flush_zero_owner_epoch() {
    let messages = FakeMessages::default();
    let request = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "flush-req".into(),
        scope: scope(),
        reason_code: "flush".into(),
        event_id: "event-1".into(),
        owner_epoch: 0,
        work_ids: vec!["task-1".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "cancel".into(),
    };
    let result = flush(&request, &messages).expect("flush");
    assert_eq!(result.status, RecoveryFlushStatus::Durable);
    assert_eq!(*messages.flush_calls.lock().expect("fake lock"), 1);
}

#[test]
fn edge_flush_empty_event_id() {
    let messages = FakeMessages::default();
    let request = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "flush-req".into(),
        scope: scope(),
        reason_code: "flush".into(),
        event_id: String::new(),
        owner_epoch: 1,
        work_ids: vec!["task-1".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "cancel".into(),
    };
    let err = flush(&request, &messages).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_flush_empty_work_ids() {
    let messages = FakeMessages::default();
    let request = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "flush-req".into(),
        scope: scope(),
        reason_code: "flush".into(),
        event_id: "event-1".into(),
        owner_epoch: 1,
        work_ids: vec![],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "cancel".into(),
    };
    let err = flush(&request, &messages).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_reconcile_valid_idempotency_evidence() {
    let messages = FakeMessages::default();
    let mut work = item(
        Some(RecoveryDisposition::Resumed),
        EffectEvidence::Unknown,
        "work",
    );
    work.idempotency_evidence_ref = Some("evidence-1".into());
    let d = decision(RecoveryReconcileStatus::Complete, vec![work]);
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("valid");
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
    assert_eq!(out.items[0].disposition, Some(RecoveryDisposition::Resumed));
}

#[test]
fn edge_reconcile_empty_idempotency_evidence() {
    let messages = FakeMessages::default();
    let mut work = item(
        Some(RecoveryDisposition::Resumed),
        EffectEvidence::Unknown,
        "work",
    );
    work.idempotency_evidence_ref = Some(String::new());
    let d = decision(RecoveryReconcileStatus::Complete, vec![work]);
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("held");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert!(out.items[0].disposition.is_none());
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile")
    );
}

#[test]
fn edge_reconcile_equal_stop_revision() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.stop_intent_revision = 5;
    let mut event = base_event();
    event.stop_intent_revision = 5;
    event.event = LifecycleEventKind::IntentionalStop;
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let out = reconcile(&request, &event, &d, &messages).expect("equal revisions");
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
}

#[test]
fn edge_reconcile_valid() {
    let messages = FakeMessages::default();
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("valid");
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
}

#[test]
fn edge_reconcile_zero_owner_epoch() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.owner_epoch = 0;
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let err = reconcile(&request, &base_event(), &d, &messages).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "reconcile owner epoch missing");
}

#[test]
fn edge_reconcile_empty_recovery_id() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.recovery_id.clear();
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let err = reconcile(&request, &base_event(), &d, &messages).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_reconcile_empty_work_ids() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.work_ids.clear();
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let err = reconcile(&request, &base_event(), &d, &messages).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_localized_summary_en() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("resumed"));
}

#[test]
fn edge_localized_distinct_languages() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    let en_summary = localized_summary(&out, NoticeLanguage::En, &held);
    let zh_summary = localized_summary(&out, NoticeLanguage::ZhTw, &held);
    let en = json_str(redacted_event_value(&en_summary), "body").unwrap_or("");
    let zh = json_str(redacted_event_value(&zh_summary), "body").unwrap_or("");
    assert_ne!(en, zh);
}

#[test]
fn edge_localized_pending_lines() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::NotSent, "clock:unconfirmed")],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(body.contains("clock:unconfirmed"));
}

#[test]
fn edge_persist_idempotent() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let store = FakeStore::default();
    let first = persist_summary(&out, &summary, &store).expect("persist");
    let second = persist_summary(&out, &summary, &store).expect("again");
    assert_eq!(first, second);
    assert_eq!(first, "summary-1");
}

#[test]
fn edge_persist_empty_summary_id() {
    let held = held_value_registry();
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Resumed),
            EffectEvidence::NotSent,
            "work",
        )],
    );
    let mut out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    let summary = localized_summary(&out, NoticeLanguage::En, &held);
    let store = FakeStore::default();
    out.summary_notice_id.clear();
    let err = persist_summary(&out, &summary, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "summary notice id required");
}

#[test]
fn edge_stale_epoch_blocked() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.owner_epoch = 8;
    let mut event = base_event();
    event.stop_intent_revision = 1;
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![
            item(
                Some(RecoveryDisposition::Restarted),
                EffectEvidence::NotSent,
                "stale_epoch",
            ),
            item(
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::NotSent,
                "work",
            ),
        ],
    );
    let out = reconcile(&request, &event, &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert!(out.items[0].disposition.is_none());
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.retry")
    );
    assert_eq!(out.items[1].disposition, Some(RecoveryDisposition::Resumed));
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f8_staged_reply_retry() {
    let messages = FakeMessages {
        failures_remaining: Mutex::new(1),
        ..FakeMessages::default()
    };
    let mut d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::Accepted, "finalization:staged")],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first poll");
    assert_eq!(first.status, RecoveryReconcileStatus::Pending);
    assert_eq!(first.items[0].effect_evidence, EffectEvidence::Accepted);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    d.result = first;
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second poll");
    assert_eq!(second.status, RecoveryReconcileStatus::Complete);
    assert!(second.items[0].human_action_key.is_none());
    assert_eq!(second.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(second.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(second.request_id, base_request().request_id);
    assert_eq!(second.summary_notice_id, "summary-1");
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 1);
}

#[test]
fn f8_finalization_exhaustion() {
    let messages = FakeMessages {
        fail_settle: true,
        ..FakeMessages::default()
    };
    let d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(
            None,
            EffectEvidence::Accepted,
            "finalization:exhausted",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.items[0].effect_evidence, EffectEvidence::Accepted);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert_eq!(
        out.items[0].human_action_key.as_deref(),
        Some("recovery.human.retry")
    );
}

#[test]
fn f7_unaddressed_injection_not_acked() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![
            item(
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::Settled,
                "message:r1",
            ),
            item(None, EffectEvidence::NotSent, "message:r2:unaddressed"),
        ],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(out.items[0].disposition, Some(RecoveryDisposition::Resumed));
    assert_eq!(out.items[1].effect_evidence, EffectEvidence::NotSent);
    assert!(out.items[1].disposition.is_none());
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f7_unaddressed_steer() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![
            item(
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::Settled,
                "message:r1",
            ),
            item(None, EffectEvidence::NotSent, "message:r2:unaddressed"),
        ],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(out.items[0].disposition, Some(RecoveryDisposition::Resumed));
    assert_eq!(out.items[1].effect_evidence, EffectEvidence::NotSent);
    assert!(out.items[1].disposition.is_none());
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
}

#[test]
fn f8_finalization_retry() {
    let messages = FakeMessages {
        failures_remaining: Mutex::new(1),
        ..FakeMessages::default()
    };
    let mut d = decision(
        RecoveryReconcileStatus::Pending,
        vec![item(None, EffectEvidence::Accepted, "finalization:staged")],
    );
    let first = reconcile(&base_request(), &base_event(), &d, &messages).expect("first poll");
    assert_eq!(first.status, RecoveryReconcileStatus::Pending);
    assert_eq!(first.items[0].effect_evidence, EffectEvidence::Accepted);
    assert_eq!(
        first.items[0].human_action_key.as_deref(),
        Some("recovery.human.retry")
    );
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 0);
    d.result = first;
    let second = reconcile(&base_request(), &base_event(), &d, &messages).expect("second poll");
    assert_eq!(second.status, RecoveryReconcileStatus::Complete);
    assert!(second.items[0].human_action_key.is_none());
    assert_eq!(second.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(second.items[0].attempt_ref.as_deref(), Some("attempt-1"));
    assert_eq!(second.summary_notice_id, "summary-1");
    assert_eq!(second.request_id, base_request().request_id);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 1);
    d.result = second;
    let third = reconcile(&base_request(), &base_event(), &d, &messages).expect("third poll");
    assert_eq!(third.items[0].effect_evidence, EffectEvidence::Settled);
    assert_eq!(*messages.settle_calls.lock().expect("fake lock"), 1);
}

#[test]
fn edge_finalize_distinct_work_ids() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.work_ids.push("task-2".into());
    let first = item(None, EffectEvidence::Accepted, "finalization:staged");
    let mut second = first.clone();
    second.work_identity_ref = "task-2".into();
    let d = decision(RecoveryReconcileStatus::Pending, vec![first, second]);
    let out = reconcile(&request, &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(
        *messages.settled_ids.lock().expect("fake lock"),
        vec!["task-1", "task-2"]
    );
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
}

#[test]
fn edge_foreign_identity_isolated() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![
            item(
                Some(RecoveryDisposition::Restarted),
                EffectEvidence::NotSent,
                "foreign_identity",
            ),
            item(
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::NotSent,
                "work",
            ),
        ],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert!(out.items[0].disposition.is_none());
    assert_eq!(out.items[1].disposition, Some(RecoveryDisposition::Resumed));
}

#[test]
fn edge_unconfirmed_clock_holds_launch() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::Restarted),
            EffectEvidence::NotSent,
            "clock:unconfirmed",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Pending);
    assert!(out.items[0].disposition.is_none());
}

#[test]
fn edge_unconfirmed_clock_preserves_blocked() {
    let messages = FakeMessages::default();
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![
            item(
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::Unknown,
                "work",
            ),
            item(
                Some(RecoveryDisposition::Restarted),
                EffectEvidence::NotSent,
                "clock:unconfirmed",
            ),
        ],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
    assert!(out.items[1].disposition.is_none());
}

#[test]
fn edge_f4_all_incoming_statuses() {
    let messages = FakeMessages::default();
    for status in [
        RecoveryReconcileStatus::Blocked,
        RecoveryReconcileStatus::Unconfirmed,
    ] {
        let mut work = item(None, EffectEvidence::Unknown, "checkpoint:none");
        work.checkpoint_ref = None;
        let d = decision(status, vec![work]);
        let out = reconcile(&base_request(), &base_event(), &d, &messages).expect("reconcile");
        assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
        assert_eq!(
            out.items[0].disposition,
            Some(RecoveryDisposition::UnableToContinue(
                UnableToContinueReason::UncertainEffect
            ))
        );
    }
}

#[test]
fn edge_flush_suspend_notice() {
    let messages = FakeMessages::default();
    let mut request = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "flush-req".into(),
        scope: scope(),
        reason_code: "flush".into(),
        event_id: "event-1".into(),
        owner_epoch: 1,
        work_ids: vec!["task-1".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "cancel".into(),
    };
    let control = flush(&request, &messages).expect("control");
    request.notice_deadline = Some(deadline());
    let suspended = flush(&request, &messages).expect("suspend");
    assert_eq!(control.status, RecoveryFlushStatus::Durable);
    assert_eq!(suspended.status, RecoveryFlushStatus::Partial);
    assert_eq!(*messages.flush_calls.lock().expect("fake lock"), 2);
}

#[test]
fn edge_persist_advances_one_record() {
    let held = held_value_registry();
    let store = FakeStore::default();
    let mut result = decision(RecoveryReconcileStatus::Pending, vec![]).result;
    let summary = localized_summary(&result, NoticeLanguage::En, &held);
    assert_eq!(
        persist_summary(&result, &summary, &store).expect("insert"),
        "summary-1"
    );
    result.status = RecoveryReconcileStatus::Complete;
    assert_eq!(
        persist_summary(&result, &summary, &store).expect("update"),
        "summary-1"
    );
    let rows = store.rows.lock().expect("fake lock");
    assert_eq!(rows.len(), 1);
    let stored = rows
        .get("recovery_summary_notices:summary-1")
        .expect("record");
    assert_eq!(stored.version, 2);
    assert_eq!(
        stored.fields.get("status"),
        Some(&JsonValue::String("Complete".into()))
    );
    assert_eq!(
        stored.fields.get("requestId"),
        Some(&JsonValue::String(result.request_id.clone()))
    );
}

#[test]
fn edge_reconcile_whitespace_recovery_id() {
    let messages = FakeMessages::default();
    let mut request = base_request();
    request.recovery_id = "   ".into();
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let out = reconcile(&request, &base_event(), &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
}

#[test]
fn edge_localized_held_id_redacted() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "private-id-123");
    let mut work = item(
        Some(RecoveryDisposition::Resumed),
        EffectEvidence::NotSent,
        "work",
    );
    work.work_identity_ref = "private-id-123".into();
    let result = decision(RecoveryReconcileStatus::Complete, vec![work]).result;
    let summary = localized_summary(&result, NoticeLanguage::En, &held);
    let body = json_str(redacted_event_value(&summary), "body").unwrap_or("");
    assert!(!body.contains("private-id-123"));
}

#[test]
fn edge_owner_epoch_values() {
    let messages = FakeMessages::default();
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    for epoch in [6, 7, 8] {
        let mut request = base_request();
        request.owner_epoch = epoch;
        let out = reconcile(&request, &base_event(), &d, &messages).expect("reconcile");
        assert_eq!(out.status, RecoveryReconcileStatus::Complete);
    }
}

#[test]
fn edge_stop_revision_below_request() {
    let messages = FakeMessages::default();
    let request = base_request();
    let mut event = base_event();
    event.stop_intent_revision = 0;
    event.event = LifecycleEventKind::IntentionalStop;
    let d = decision(RecoveryReconcileStatus::Complete, vec![]);
    let out = reconcile(&request, &event, &d, &messages).expect("reconcile");
    assert_eq!(out.status, RecoveryReconcileStatus::Complete);
}

#[test]
fn unable_is_blocked_even_with_no_effect() {
    let d = decision(
        RecoveryReconcileStatus::Complete,
        vec![item(
            Some(RecoveryDisposition::UnableToContinue(
                UnableToContinueReason::PermanentFailure,
            )),
            EffectEvidence::NotSent,
            "resume:failed",
        )],
    );
    let out = reconcile(&base_request(), &base_event(), &d, &FakeMessages::default()).unwrap();
    assert_eq!(out.status, RecoveryReconcileStatus::Blocked);
}

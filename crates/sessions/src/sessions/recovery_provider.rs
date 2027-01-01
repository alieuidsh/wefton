use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_recovery_records::{
    RecoveryItem, RecoveryReconcileRequest, RecoveryReconcileResult,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::JsonNumber;
use wefton_messages::tasks_messages::{recovery_ops, recovery_settlement::production_settlement};
use wefton_session_rules::recovery_decision::{
    RecoveryAction, RecoveryCompatibility, RecoveryDecision, RecoveryEvidence, RecoveryObservation,
    SendState, decide_recovery,
};
use wefton_state_ports::store::{
    AuditedChange, InsertRecord, StatePorts, StoredRecord, project_lock::ProjectLock,
};

use std::collections::BTreeMap;

use wefton_contracts::platform_recovery_records::{
    EffectEvidence, LifecycleEventKind, RecoveryDisposition, RecoveryFlushStatus,
    RecoveryReconcileStatus, UnableToContinueReason,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::{RedactionDestination, redact_for_sink};
const HUMAN_RECONCILE: &str = "recovery.human.reconcile";
const HUMAN_RETRY: &str = "recovery.human.retry";
const SUMMARY_COLLECTION: &str = "recovery_summary_notices";

static EMBEDDED_LOCALES: &str = include_str!("../../../../assets/locales/recovery.json");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryProvider;

#[derive(Clone)]
pub struct BoundRecoveryProvider {
    state: Option<std::sync::Arc<dyn StatePorts>>,
    data_dir: std::path::PathBuf,
    observations: BTreeMap<String, RecoveryObservation>,
    clock: Option<std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>>,
    messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>,
}

impl BoundRecoveryProvider {
    pub fn new(
        messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>,
    ) -> Self {
        Self {
            messages,
            state: None,
            data_dir: Default::default(),
            observations: BTreeMap::new(),
            clock: None,
        }
    }

    pub fn with_clock(
        mut self,
        clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Self {
        self.clock = Some(clock);
        self
    }
}

impl wefton_feature_ports::recovery::RecoveryService for BoundRecoveryProvider {
    fn flush(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    > {
        validate_flush(request)?;
        let Some(notice) = &request.notice_deadline else {
            return self.messages.flush_journal(request);
        };
        let elapsed = self.clock.as_ref().map(|clock| clock.elapsed_origin());
        let mut result = self.messages.flush_journal(request)?;
        let expired = [notice, &request.deadline].iter().any(|deadline| {
            deadline.clock_evidence
                == wefton_contracts::platform_records::ClockEvidence::Unconfirmed
                || deadline.remaining_ms == 0
                || elapsed.as_ref().is_some_and(|used| {
                    used() >= std::time::Duration::from_millis(deadline.remaining_ms)
                })
                || deadline.absolute_not_after_utc.is_some_and(|limit| {
                    self.clock.as_ref().is_none_or(|clock| clock.now() >= limit)
                })
        });
        let covered = !result.committed_revisions.is_empty()
            && result.pending_operation_ids.is_empty()
            && result.unconfirmed_tree_ids.is_empty();
        let idle = result.status == RecoveryFlushStatus::Pending
            && !result
                .pending_operation_ids
                .contains(&format!("flush:{}", request.request_id));
        if (expired && idle)
            || (result.status == RecoveryFlushStatus::Durable && (expired || !covered))
        {
            result.status = RecoveryFlushStatus::Partial;
        }
        Ok(result)
    }

    fn reconcile(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.run_pass(_request, false)
    }
}

impl wefton_feature_ports::recovery::RecoveryService for RecoveryProvider {
    fn flush(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported(
            "recovery flush requires MessageRecovery; call recovery_provider::flush",
        ))
    }

    fn reconcile(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refusal("recovery_evidence_missing"))
    }
}

pub fn recovery_line(reason: &str) -> String {
    static LINES: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let catalog =
        LINES.get_or_init(|| serde_json::from_str(EMBEDDED_LOCALES).expect("recovery catalog"));
    let line = |lang: &str| {
        catalog[lang][reason].as_str().unwrap_or_else(|| {
            catalog[lang]["recovery_evidence_missing"]
                .as_str()
                .expect("fallback")
        })
    };
    format!("{} / {}", line("en"), line("zh-TW"))
}

pub fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: recovery_line(reason),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn unsupported(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn invalid_input(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn conflict(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn validate_flush(
    request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
) -> Result<(), WeftonError> {
    if request.event_id.is_empty() || request.work_ids.is_empty() || request.request_id.is_empty() {
        return Err(invalid_input(
            "flush requires event id, work ids and request id",
        ));
    }
    Ok(())
}

fn validate_reconcile(
    request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
) -> Result<(), WeftonError> {
    if request.recovery_id.is_empty()
        || request.event_id.is_empty()
        || request.work_ids.is_empty()
        || request.request_id.is_empty()
    {
        return Err(invalid_input(
            "reconcile requires recovery, event, work ids and request id",
        ));
    }
    Ok(())
}

fn replay_withheld(effect: &EffectEvidence, idempotency_ref: &Option<String>) -> bool {
    matches!(effect, EffectEvidence::Accepted | EffectEvidence::Unknown)
        && idempotency_ref.as_deref().is_none_or(str::is_empty)
}

fn apply_replay_safety(
    result: &mut wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
) {
    let mut held = false;
    for item in &mut result.items {
        if item.reason_code.starts_with("finalization:")
            || (item.reason_code.starts_with("recovery_") && item.disposition.is_none())
        {
            continue;
        }
        if replay_withheld(&item.effect_evidence, &item.idempotency_evidence_ref) {
            if item.checkpoint_ref.is_none() && item.effect_evidence == EffectEvidence::Unknown {
                item.disposition = Some(RecoveryDisposition::UnableToContinue(
                    UnableToContinueReason::UncertainEffect,
                ));
                held = true;
            } else {
                item.disposition = None;
                held = true;
            }
            item.human_action_key = Some(HUMAN_RECONCILE.to_string());
        }
    }
    if held
        || (result.status == RecoveryReconcileStatus::Complete
            && result.items.iter().any(|item| {
                matches!(
                    item.disposition,
                    Some(RecoveryDisposition::UnableToContinue(_))
                )
            }))
    {
        result.status = RecoveryReconcileStatus::Blocked;
    }
}

fn stale_recovery_blocked(
    request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
) -> bool {
    request.stop_intent_revision < event.stop_intent_revision
        && matches!(
            event.event,
            LifecycleEventKind::IntentionalStop | LifecycleEventKind::SignOut
        )
}

fn finalize_settlement(
    result: &mut wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
    work_ids: &[String],
) -> Result<(), WeftonError> {
    let needs_finalization = result
        .items
        .iter()
        .any(|item| item.reason_code.starts_with("finalization:"));
    if !needs_finalization {
        return Ok(());
    }
    let mut settled = false;
    for item in &mut result.items {
        if item.reason_code == "finalization:staged"
            && item.effect_evidence != EffectEvidence::Settled
            && work_ids.contains(&item.work_identity_ref)
        {
            match messages.settle_message(&item.work_identity_ref) {
                Ok(_) => {
                    item.effect_evidence = EffectEvidence::Settled;
                    item.human_action_key = None;
                    settled = true;
                    if item.disposition.is_none() {
                        item.disposition = Some(RecoveryDisposition::Resumed);
                    }
                }
                Err(error) if error.code == ErrorCode::Conflict => {
                    result.status = RecoveryReconcileStatus::Pending;
                    item.human_action_key = Some(HUMAN_RETRY.to_string());
                }
                Err(error) => return Err(error),
            }
        }
        if item.reason_code == "finalization:exhausted" {
            result.status = RecoveryReconcileStatus::Pending;
            item.human_action_key = Some(HUMAN_RETRY.to_string());
        }
    }
    if settled
        && result.items.iter().all(|item| {
            item.disposition.is_some()
                && item.reason_code != "finalization:exhausted"
                && (item.reason_code != "finalization:staged"
                    || item.effect_evidence == EffectEvidence::Settled)
        })
    {
        result.status = RecoveryReconcileStatus::Complete;
    }
    Ok(())
}

pub fn flush(
    request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
) -> Result<
    wefton_contracts::platform_recovery_records::RecoveryFlushResult,
    wefton_foundation::core_error::WeftonError,
> {
    validate_flush(request)?;
    let mut flush = messages.flush_journal(request)?;
    if request.notice_deadline.is_some() && flush.status == RecoveryFlushStatus::Durable {
        flush.status = RecoveryFlushStatus::Partial;
    }
    Ok(flush)
}

pub fn reconcile<'a>(
    request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    event: impl Into<Option<&'a wefton_contracts::platform_recovery_records::LifecycleEvent>>,
    decision: &wefton_session_rules::recovery_decision::RecoveryDecision,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
) -> Result<
    wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    wefton_foundation::core_error::WeftonError,
> {
    validate_reconcile(request)?;
    if request.owner_epoch == 0 {
        return Err(invalid_input("reconcile owner epoch missing"));
    }
    let event = event.into();
    if event.is_some_and(|event| stale_recovery_blocked(request, event)) {
        return Err(conflict(
            "stale recovery stop intent is superseded by newer cancellation",
        ));
    }
    if event.is_some_and(|event| request.stop_intent_revision < event.stop_intent_revision)
        && decision
            .result
            .items
            .iter()
            .any(|i| i.reason_code == "task:cancelled")
    {
        return Err(conflict("task cancelled at newer stop revision"));
    }

    let mut result = decision.result.clone();
    result.request_id = request.request_id.clone();
    result.scope = request.scope.clone();
    result.reason_code = request.reason_code.clone();

    finalize_settlement(&mut result, messages, &request.work_ids)?;
    apply_replay_safety(&mut result);

    for item in &mut result.items {
        if item.reason_code == "stale_epoch" {
            item.disposition = None;
            item.human_action_key = Some(HUMAN_RETRY.to_string());
            result.status = RecoveryReconcileStatus::Blocked;
        } else if item.reason_code == "foreign_identity" || item.reason_code == "clock:unconfirmed"
        {
            item.disposition = None;
            if result.status != RecoveryReconcileStatus::Blocked {
                result.status = RecoveryReconcileStatus::Pending;
            }
        }
    }

    Ok(result)
}

pub fn recovery_reason_key(
    reason: &wefton_contracts::platform_recovery_records::UnableToContinueReason,
) -> String {
    match reason {
        UnableToContinueReason::Transient => "recovery.reason.transient".to_string(),
        UnableToContinueReason::Permission => "recovery.reason.permission".to_string(),
        UnableToContinueReason::Unsupported => "recovery.reason.unsupported".to_string(),
        UnableToContinueReason::UncertainEffect => "recovery.reason.uncertain_effect".to_string(),
        UnableToContinueReason::PermanentFailure => "recovery.reason.permanent_failure".to_string(),
    }
}

struct CatalogLine {
    en: &'static str,
    zh_tw: &'static str,
}

fn catalog_lines() -> BTreeMap<&'static str, CatalogLine> {
    let mut map = BTreeMap::new();
    map.insert(
        "recovery.resumed",
        CatalogLine {
            en: "Work {id} resumed.",
            zh_tw: "工作 {id} 已繼續。",
        },
    );
    map.insert(
        "recovery.restarted",
        CatalogLine {
            en: "Work {id} restarted from {boundary}.",
            zh_tw: "工作 {id} 已從 {boundary} 重新開始。",
        },
    );
    map.insert(
        "recovery.unable",
        CatalogLine {
            en: "Work {id} cannot continue: {reason}. {remedy}",
            zh_tw: "工作 {id} 無法繼續：{reason}。{remedy}",
        },
    );
    map.insert(
        "recovery.pending",
        CatalogLine {
            en: "Work {id} is pending: {reason}. {remedy}",
            zh_tw: "工作 {id} 等待處理：{reason}。{remedy}",
        },
    );
    map.insert(
        HUMAN_RECONCILE,
        CatalogLine {
            en: "Reconcile the external operation with the provider, then retry.",
            zh_tw: "請先與提供者協調外部作業，然後再試。",
        },
    );
    map.insert(
        HUMAN_RETRY,
        CatalogLine {
            en: "Retry recovery after the stated condition is resolved.",
            zh_tw: "請在所述條件解決後重試復原。",
        },
    );
    map
}

fn fill_template(template: &str, id: &str, reason: &str, remedy: &str, boundary: &str) -> String {
    template
        .replace("{id}", id)
        .replace("{reason}", reason)
        .replace("{remedy}", remedy)
        .replace("{boundary}", boundary)
}

fn line_for_item(
    item: &wefton_contracts::platform_recovery_records::RecoveryItem,
    language: &crate::notice_builder::NoticeLanguage,
) -> String {
    let catalog = catalog_lines();
    let id = item.work_identity_ref.as_str();
    let remedy = catalog
        .get(item.human_action_key.as_deref().unwrap_or(HUMAN_RETRY))
        .or_else(|| catalog.get(HUMAN_RETRY))
        .map(|entry| match *language {
            crate::notice_builder::NoticeLanguage::En => entry.en,
            crate::notice_builder::NoticeLanguage::ZhTw => entry.zh_tw,
        })
        .unwrap_or("");
    let reason = item.reason_code.as_str();
    let (key, boundary) = match &item.disposition {
        Some(RecoveryDisposition::Resumed) => ("recovery.resumed", ""),
        Some(RecoveryDisposition::Restarted) => (
            "recovery.restarted",
            item.checkpoint_ref.as_deref().unwrap_or("boundary"),
        ),
        Some(RecoveryDisposition::UnableToContinue(_)) => ("recovery.unable", ""),
        None => ("recovery.pending", ""),
    };
    let template = catalog.get(key).expect("catalog entry");
    let text = match *language {
        crate::notice_builder::NoticeLanguage::En => template.en,
        crate::notice_builder::NoticeLanguage::ZhTw => template.zh_tw,
    };
    fill_template(text, id, reason, remedy, boundary)
}

pub fn localized_summary(
    result: &wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    language: crate::notice_builder::NoticeLanguage,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> wefton_foundation::redact::RedactedEvent {
    let mut lines = Vec::new();
    for item in &result.items {
        lines.push(line_for_item(item, &language));
    }
    let lang = match language {
        crate::notice_builder::NoticeLanguage::En => "en",
        crate::notice_builder::NoticeLanguage::ZhTw => "zh-TW",
    };
    let body = lines.join("\n");
    let value = JsonValue::Object(BTreeMap::from([
        (
            "summaryNoticeId".to_string(),
            JsonValue::String(result.summary_notice_id.clone()),
        ),
        ("language".to_string(), JsonValue::String(lang.to_string())),
        ("body".to_string(), JsonValue::String(body)),
    ]));
    redact_for_sink(RedactionDestination::Ui, &value, held)
}

pub fn persist_summary(
    result: &wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    summary: &wefton_foundation::redact::RedactedEvent,
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::redact::redacted_event_value;
    use wefton_state_ports::store::{InsertRecord, StoredRecord};

    let summary_id = result.summary_notice_id.clone();
    if summary_id.is_empty() {
        return Err(invalid_input("summary notice id required"));
    }

    let mut fields = BTreeMap::new();
    fields.insert(
        "summaryNoticeId".to_string(),
        JsonValue::String(summary_id.clone()),
    );
    fields.insert(
        "requestId".to_string(),
        JsonValue::String(result.request_id.clone()),
    );
    fields.insert("body".to_string(), redacted_event_value(summary).clone());
    fields.insert(
        "status".to_string(),
        JsonValue::String(format!("{:?}", result.status)),
    );

    match store.get(SUMMARY_COLLECTION, &summary_id)? {
        None => {
            let record = InsertRecord {
                id: summary_id.clone(),
                fields,
            };
            store.insert(SUMMARY_COLLECTION, &record)?;
        }
        Some(existing) => {
            let mut mutate =
                |record: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
                    Ok(Some(StoredRecord {
                        id: record.id.clone(),
                        version: record.version,
                        fields: fields.clone(),
                    }))
                };
            store.update(
                SUMMARY_COLLECTION,
                &existing.id,
                Some(existing.version),
                &mut mutate,
            )?;
        }
    }
    Ok(summary_id)
}

pub const HOLDS: &str = "recovery-holds";

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}

fn hold_action(reason: &'static str) -> RecoveryAction {
    RecoveryAction::Hold {
        reason,
        human_action: HUMAN_RECONCILE,
    }
}

impl BoundRecoveryProvider {
    pub fn with_state(mut self, state: Arc<dyn StatePorts>, root: &std::path::Path) -> Self {
        self.data_dir = root.into();
        self.state = Some(state);
        self
    }

    pub fn with_observation(mut self, attempt: String, observation: RecoveryObservation) -> Self {
        self.observations.insert(attempt, observation);
        self
    }

    fn decide(
        &self,
        request: &RecoveryReconcileRequest,
        item: &RecoveryItem,
        claim: Option<&WorkIdentity>,
    ) -> RecoveryAction {
        let reason = item.reason_code.as_str();
        let mut observation = claim
            .and_then(|id| self.observations.get(&id.attempt_id))
            .cloned();
        if let Some(id) = claim {
            if id.owner_epoch != request.owner_epoch
                || reason == "recovery_owner_stale"
                || id.stop_intent_revision > request.stop_intent_revision
            {
                return hold_action("recovery_owner_stale");
            }
            if id.scope != request.scope || reason == "recovery_identity_foreign" {
                return hold_action("recovery_identity_foreign");
            }
            if let Some(o) = &mut observation {
                o.replay_safe &= item.attempt_ref.as_deref() == Some(&id.attempt_id);
                if o.current.scope != request.scope {
                    return hold_action("recovery_identity_foreign");
                }
                if id.runtime_id != o.launch.compatibility.runtime_identity
                    || id.mode != o.launch.compatibility.mode
                {
                    return hold_action("recovery_compat_changed");
                }
                if request.deadline.clock_evidence
                    == wefton_contracts::platform_records::ClockEvidence::Unconfirmed
                    || request.deadline.remaining_ms == 0
                    || request.deadline.absolute_not_after_utc.is_some_and(|end| {
                        self.clock.as_ref().is_none_or(|clock| clock.now() >= end)
                    })
                {
                    o.sample = wefton_contracts::platform_records::ClockEvidence::Unconfirmed;
                }
            }
        }
        let send_state = match reason {
            "intent" => SendState::Intent,
            "sending" => SendState::Sending,
            "accepted" => SendState::Accepted,
            "settled" => SendState::Settled,
            _ => SendState::Unknown,
        };
        let evidence = RecoveryEvidence {
            stored_epoch: claim.map(|id| id.owner_epoch),
            request_epoch: request.owner_epoch,
            claim_held: claim.is_some(),
            observation,
            journal_format: match reason {
                "recovery_journal_format_unknown" => Some(0),
                "unknown_work" | "recovery_evidence_missing" => None,
                _ => Some(2),
            },
            send_state,
            effect: item.effect_evidence.clone(),
            exercised_idempotency: item.idempotency_evidence_ref.clone(),
            staged: item
                .checkpoint_ref
                .iter()
                .filter(|_| reason == "staged")
                .cloned()
                .collect(),
            receipt: reason == "receipt",
        };
        decide_recovery(&evidence)
    }

    fn lock(&self, project: &str, dry: bool) -> Result<Option<ProjectLock>, WeftonError> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refusal("recovery_owner_missing"))?;
        if state.store().get("projects", project)?.is_none() {
            return Err(refusal("recovery_project_unknown"));
        }
        if dry {
            return Ok(None);
        }
        ProjectLock::acquire(state.store(), project)
            .map(Some)
            .map_err(|e| {
                if e.details.get("reason") == Some(&text("lock_timeout")) {
                    refusal("recovery_busy")
                } else {
                    e
                }
            })
    }

    pub fn run_pass(
        &self,
        request: &RecoveryReconcileRequest,
        dry: bool,
    ) -> Result<RecoveryReconcileResult, WeftonError> {
        validate_reconcile(request)?;
        if request.owner_epoch == 0 {
            return Err(refusal("recovery_owner_missing"));
        }
        let project = request
            .scope
            .project_id
            .as_deref()
            .ok_or_else(|| refusal("recovery_owner_missing"))?;
        let lock = self.lock(project, dry)?;
        let result = self.under_lock(request, project, dry);
        if let Some(lock) = lock {
            lock.release()?;
        }
        result
    }

    fn under_lock(
        &self,
        request: &RecoveryReconcileRequest,
        project: &str,
        dry: bool,
    ) -> Result<RecoveryReconcileResult, WeftonError> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refusal("recovery_owner_missing"))?;
        let store = state.project_store(project)?;
        let mut items = self.messages.reconcile_work(request)?;
        if items.len() != request.work_ids.len()
            || items
                .iter()
                .zip(&request.work_ids)
                .any(|(item, id)| item.work_identity_ref != *id || id.trim().is_empty())
        {
            return Err(refusal("recovery_evidence_missing"));
        }
        let mut status = RecoveryReconcileStatus::Complete;
        for item in &mut items {
            let work = &item.work_identity_ref;
            let claim = super::recovery_identity::recovery_claim(
                store,
                project,
                work,
                item.attempt_ref.as_deref(),
            )?;
            // A broken dispatch can be absent from a message-id lookup.
            // Its attempt still belongs to this claim. It may veto replay
            // or settlement, never supply its missing identity.
            if let Some(identity) = &claim
                && let Some(row) = store.get(
                    "tasks_messages_recovery",
                    &format!("dispatch:{}", identity.attempt_id),
                )?
                && field(&row, "message_id").is_none_or(|id| id.trim().is_empty())
            {
                item.reason_code = "recovery_evidence_missing".into();
                item.checkpoint_ref = None;
            }
            let action = self.decide(request, item, claim.as_ref());
            // A stale pass may record its own hold, never one for its successor.
            let epoch = request.owner_epoch;
            if let Some(held) = store.get(HOLDS, &format!("hold:{epoch}:{work}"))?
                && field(&held, "outcome").is_none()
            {
                item.reason_code = field(&held, "reason")
                    .unwrap_or("recovery_evidence_missing")
                    .into();
                item.attempt_ref = field(&held, "attemptRef").map(str::to_owned);
                item.disposition = None;
                item.human_action_key = Some(HUMAN_RECONCILE.into());
                if status != RecoveryReconcileStatus::Pending {
                    status = RecoveryReconcileStatus::Blocked;
                }
                if !dry {
                    self.save_hold(request, project, item, claim.as_ref())?;
                }
                continue;
            }
            if let Some(id) = &claim
                && id.owner_epoch == request.owner_epoch
            {
                item.attempt_ref = Some(id.attempt_id.clone());
            }
            item.human_action_key = None;
            item.disposition = None;
            match action {
                RecoveryAction::Resume => {
                    item.disposition = Some(RecoveryDisposition::Resumed);
                    item.reason_code = "recovery_resumed".into();
                }
                RecoveryAction::Settle { request_ids } => {
                    let identity = claim
                        .as_ref()
                        .ok_or_else(|| refusal("recovery_owner_missing"))?;
                    let clock = self
                        .clock
                        .clone()
                        .ok_or_else(|| refusal("recovery_clock_unconfirmed"))?;
                    if !dry
                        && let Err(e) = recovery_ops::settle_recovery(
                            &production_settlement(state.clone(), clock),
                            identity,
                            work,
                            &request_ids[0],
                            &request.recovery_id,
                        )
                    {
                        if e.code == ErrorCode::StaleEpoch {
                            return Err(e);
                        }
                        status = RecoveryReconcileStatus::Pending;
                        item.reason_code = "recovery_settlement_retry".into();
                        item.human_action_key = Some(HUMAN_RETRY.into());
                        continue;
                    }
                    item.effect_evidence = EffectEvidence::Settled;
                    item.disposition = Some(RecoveryDisposition::Resumed);
                    item.reason_code = if dry {
                        "recovery_would_settle"
                    } else {
                        "recovery_settled"
                    }
                    .into();
                }
                RecoveryAction::RestartOnce { .. } => {
                    status = RecoveryReconcileStatus::Pending;
                    item.reason_code = "recovery_restart_pending".into();
                    item.human_action_key = Some(HUMAN_RETRY.into());
                }
                RecoveryAction::Hold {
                    reason,
                    human_action,
                } => {
                    item.reason_code = reason.into();
                    item.human_action_key = Some(human_action.into());
                    if status != RecoveryReconcileStatus::Pending {
                        status = RecoveryReconcileStatus::Blocked;
                    }
                    if !dry {
                        self.save_hold(request, project, item, claim.as_ref())?;
                    }
                }
            }
        }
        let result = RecoveryReconcileResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            items,
            summary_notice_id: format!("recover:{project}:{}", request.recovery_id),
        };
        reconcile(
            request,
            None,
            &RecoveryDecision {
                result,
                compatibility: RecoveryCompatibility,
            },
            self.messages.as_ref(),
        )
    }

    fn save_hold(
        &self,
        request: &RecoveryReconcileRequest,
        project: &str,
        item: &RecoveryItem,
        claim: Option<&WorkIdentity>,
    ) -> Result<(), WeftonError> {
        use wefton_state_ports::leader_inbox::{Notice, enqueue};
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refusal("recovery_owner_missing"))?;
        let store = state.project_store(project)?;
        let clock = self
            .clock
            .as_ref()
            .ok_or_else(|| refusal("recovery_clock_unconfirmed"))?;
        let work = &item.work_identity_ref;
        let epoch = request.owner_epoch;
        let id = format!("hold:{epoch}:{work}");
        let previous = store.get(HOLDS, &id)?;
        let now = u64::try_from(
            clock
                .now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        )
        .unwrap_or(u64::MAX);
        let mut changes = Vec::new();
        if let Some(id) = claim
            && id.scope == request.scope
        {
            changes.push(recovery_ops::recovery_fence(id));
        }
        let mut fields = if let Some(row) = &previous {
            if field(row, "lastRecoveryId") == Some(&request.recovery_id)
                || field(row, "outcome").is_some()
            {
                return Ok(());
            }
            row.fields.clone()
        } else {
            changes.push(enqueue(
                store,
                project,
                Notice {
                    id: id.clone(),
                    kind: "recovery.hold".into(),
                    agent: claim
                        .filter(|id| id.owner_epoch == epoch)
                        .map_or("system:recovery", |id| &id.agent_id)
                        .into(),
                    text: format!(
                        "{work} {} {}",
                        item.reason_code,
                        recovery_line(&item.reason_code)
                    ),
                    at_ms: now,
                },
            )?);
            BTreeMap::from([
                ("work".into(), text(work)),
                ("epoch".into(), number(epoch)),
                ("since".into(), number(now)),
                ("firstRecoveryId".into(), text(&request.recovery_id)),
                ("releaseActor".into(), JsonValue::Null),
                ("outcome".into(), JsonValue::Null),
            ])
        };
        fields.extend([
            ("reason".into(), text(&item.reason_code)),
            ("action".into(), text("hold")),
            ("humanActionKey".into(), text(HUMAN_RECONCILE)),
            ("lastRecoveryId".into(), text(&request.recovery_id)),
            (
                "attemptRef".into(),
                item.attempt_ref.as_deref().map_or(JsonValue::Null, text),
            ),
            ("evidenceRef".into(), text(&item.lifecycle_state_ref)),
            (
                "effect".into(),
                text(&format!("{:?}", item.effect_evidence)),
            ),
        ]);
        let key = format!("{}:{id}", request.recovery_id);
        let audits = ["recovery.decision", "recovery.hold"]
            .into_iter()
            .map(|action| recovery_ops::recovery_audit(action, &key, project, fields.clone()))
            .collect::<Result<Vec<_>, _>>()?;
        changes.push(match previous {
            Some(row) => AuditedChange::Replace {
                collection: HOLDS.into(),
                record: StoredRecord { fields, ..row },
            },
            None => AuditedChange::Insert {
                collection: HOLDS.into(),
                record: InsertRecord { id, fields },
            },
        });
        store.commit_audited_at_head(&changes, &audits)?;
        let elapsed = clock.elapsed_origin();
        wefton_state_ports::audit::relay_audit_obligations(
            state.as_ref(),
            &self.data_dir.join("locks/audit-obligations.lock"),
            Some(project),
            &wefton_foundation::redact::held_value_registry(),
            &mut wefton_state_ports::audit::AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 64,
                max_steps: 512,
                max_elapsed: Duration::from_secs(10),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: Duration::ZERO,
            },
            elapsed.as_ref(),
        )
    }
}

// An unidentified row stays in the store and is reported again until
// repaired. It cannot have a releasable message hold: the row reference
// must never be passed to an operation that accepts a message id.
pub fn unidentified_evidence(result: &RecoveryReconcileResult) -> bool {
    result.reason_code == "recovery_evidence_missing"
}

fn unidentified_item(collection: &str, row: &StoredRecord) -> RecoveryItem {
    // A damaged record id may itself contain private or non-printing text.
    let reference = format!(
        "{collection}:{}",
        wefton_foundation::sha256_hex(row.id.as_bytes())
    );
    RecoveryItem {
        work_identity_ref: reference.clone(),
        lifecycle_state_ref: reference,
        reason_code: "recovery_evidence_missing".into(),
        disposition: None,
        effect_evidence: EffectEvidence::Unknown,
        checkpoint_ref: None,
        attempt_ref: None,
        idempotency_evidence_ref: None,
        safe_retry_after: None,
        human_action_key: Some(HUMAN_RECONCILE.into()),
    }
}

impl BoundRecoveryProvider {
    pub fn recover_project(
        &self,
        scope: wefton_contracts::platform_records::PlatformScope,
        session: Option<&str>,
        dry: bool,
    ) -> Result<Vec<RecoveryReconcileResult>, WeftonError> {
        use wefton_contracts::platform_records::{
            ClockEvidence, PlatformDeadline, interface_revision, schema_version,
        };
        use wefton_foundation::core_ids::{new_id, opaque_id_text};
        let project = scope
            .project_id
            .as_deref()
            .ok_or_else(|| refusal("recovery_project_unknown"))?;
        let lock = self.lock(project, dry)?;
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refusal("recovery_owner_missing"))?;
        let store = state.project_store(project)?;
        let read = |collection: &str, include: &dyn Fn(&StoredRecord) -> bool| {
            use wefton_state_ports::store::Bounded;
            match store.list_bounded(collection, include, 100_000, 1_000_000)? {
                Bounded::Complete(rows) => Ok(rows),
                Bounded::Exceeded { .. } => Err(refusal("recovery_evidence_missing")),
            }
        };
        let mut unknown = Vec::new();
        let mut work = BTreeMap::new();
        for row in read("recovery_dispatch_claims", &|row| {
            session.is_none_or(|id| field(row, "sessionId") == Some(id))
        })? {
            if let Some(id) = super::recovery_identity::decode_claim(&row)
                && id.project_id == project
                && id.attempt_id == row.id
                && super::recovery_identity::verify_claimed_work(&id, store)?
            {
                for message in id.request_message_ids {
                    work.insert(message, (id.owner_epoch, id.stop_intent_revision));
                }
            }
        }
        for (collection, key) in [
            ("tasks_messages_recovery", "run_id"),
            ("reply-settlements", "session_id"),
        ] {
            for row in read(collection, &|row| {
                row.fields.get("settled") != Some(&JsonValue::Bool(true))
                    && row.fields.get("staged_finalized") != Some(&JsonValue::Bool(true))
            })? {
                let Some(message) = field(&row, "message_id").filter(|id| !id.trim().is_empty())
                else {
                    if session.is_none_or(|id| {
                        field(&row, "session_id").or_else(|| field(&row, key)) == Some(id)
                    }) {
                        unknown.push(unidentified_item(collection, &row));
                    }
                    continue;
                };
                let claim = super::recovery_identity::recovery_claim(
                    store,
                    project,
                    message,
                    field(&row, "attempt_id"),
                )?;
                if let Some(filter) = session
                    && claim
                        .as_ref()
                        .map_or(field(&row, key) != Some(filter), |id| {
                            id.session_id != filter
                        })
                {
                    continue;
                }
                let recorded = match row.fields.get("owner_epoch") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
                    _ => 1,
                };
                let epoch = claim.as_ref().map_or(recorded, |id| id.owner_epoch);
                work.insert(
                    message.to_owned(),
                    (epoch, claim.map_or(0, |id| id.stop_intent_revision)),
                );
            }
        }
        let id = opaque_id_text(&new_id("recovery")?).to_owned();
        let mut results = Vec::new();
        if !unknown.is_empty() {
            results.push(RecoveryReconcileResult {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: id.clone(),
                scope: scope.clone(),
                reason_code: "recovery_evidence_missing".into(),
                status: RecoveryReconcileStatus::Blocked,
                items: unknown,
                summary_notice_id: format!("recover:{project}:{id}"),
            });
        }
        let receipts = read("settled-replies", &|row| {
            field(row, "message_id").is_some_and(|id| work.contains_key(id))
        })?;
        let settled = receipts
            .iter()
            .filter_map(|r| field(r, "message_id"))
            .collect::<std::collections::BTreeSet<_>>();
        for (message, (epoch, stop)) in work {
            if settled.contains(message.as_str()) {
                continue;
            }
            let request = RecoveryReconcileRequest {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: format!("{id}:{message}"),
                scope: scope.clone(),
                reason_code: "recovery".into(),
                recovery_id: id.clone(),
                event_id: id.clone(),
                owner_epoch: epoch,
                work_ids: vec![message],
                checkpoint_revision: 0,
                stop_intent_revision: stop,
                deadline: PlatformDeadline {
                    operation_id: id.clone(),
                    phase: "recover".into(),
                    remaining_ms: 10000,
                    absolute_not_after_utc: None,
                    clock_evidence: self
                        .clock
                        .as_ref()
                        .and_then(|c| c.paired_sample().ok())
                        .map_or(ClockEvidence::Unconfirmed, |s| s.evidence),
                },
                cancel_ref: id.clone(),
            };
            results.push(self.under_lock(&request, project, dry)?);
        }
        if let Some(lock) = lock {
            lock.release()?
        }
        Ok(results)
    }
}

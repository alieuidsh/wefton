use wefton_contracts::stall_zero::{
    DispatchClaimV1, EndClass, TurnEndEvidenceV1, TurnEndV1, TurnSourceV1,
};
use wefton_feature_ports::messages::{ReplySettlement, SettlementResult};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::stall_zero::{DispatchFinalizer, DispatchLedger, FinishChanges};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

#[derive(Clone)]
pub struct RecoverySettlement {
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _journal: crate::tasks_messages::recovery_journal::RecoveryJournal,
    pub(crate) _failures: crate::msg_failures::MessageFailures,
}

impl RecoverySettlement {
    pub(crate) fn scoped(
        &self,
        project_id: &str,
    ) -> Result<RecoverySettlement, wefton_foundation::core_error::WeftonError> {
        let state = crate::project_scope::scoped_state(&self._state, project_id)?;
        Ok(RecoverySettlement {
            _state: state.clone(),
            _journal: crate::tasks_messages::recovery_journal::recovery_journal(state)
                .scoped(project_id)?,
            _failures: self._failures.clone(),
        })
    }

    /// The journal bound to one project: every journal row the settlement
    /// touches lives in that project's store.
    pub(crate) fn journal_for(
        &self,
        project_id: &str,
    ) -> Result<
        crate::tasks_messages::recovery_journal::RecoveryJournal,
        wefton_foundation::core_error::WeftonError,
    > {
        self._journal.scoped(project_id)
    }

    /// One bound journal per project in the visible store. From a scoped
    /// settlement this is just the bound journal; from a global settlement
    /// every project is bound in turn so cross-project work is found.
    pub(crate) fn bound_journals(
        &self,
    ) -> Result<
        Vec<crate::tasks_messages::recovery_journal::RecoveryJournal>,
        wefton_foundation::core_error::WeftonError,
    > {
        let projects: Vec<String> = self
            ._state
            .store()
            .list("projects", &|_| true)
            .map(|rows| rows.iter().map(|row| row.id.clone()).collect())
            .unwrap_or_default();
        if projects.is_empty() {
            return Ok(vec![self._journal.clone()]);
        }
        projects
            .iter()
            .map(|project| self._journal.scoped(project))
            .collect()
    }
}

pub fn recovery_settlement(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _journal: crate::tasks_messages::recovery_journal::RecoveryJournal,
    _failures: crate::msg_failures::MessageFailures,
) -> crate::tasks_messages::recovery_settlement::RecoverySettlement {
    RecoverySettlement {
        _state,
        _journal,
        _failures,
    }
}

pub fn production_settlement(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::tasks_messages::recovery_settlement::RecoverySettlement {
    let journal = crate::tasks_messages::recovery_journal::recovery_journal(state.clone());
    let failures = crate::msg_failures::message_failures_store(state.clone(), clock);
    recovery_settlement(state, journal, failures)
}

fn checked_read_failures<'a>(
    failures: impl Iterator<Item = &'a str>,
) -> Result<std::collections::BTreeSet<String>, WeftonError> {
    let mut result = std::collections::BTreeSet::new();
    for fact in failures {
        if !matches!(fact, "open_task_count" | "task_description" | "task_exists") {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid turn read failure".into(),
                details: Default::default(),
            });
        }
        result.insert(fact.to_owned());
    }
    Ok(result)
}

fn stage_read_failures(
    stage: &StoredRecord,
) -> Result<std::collections::BTreeSet<String>, WeftonError> {
    match stage.fields.get("readFailures") {
        None => Ok(Default::default()),
        Some(JsonValue::Array(items)) => {
            let mut names = Vec::with_capacity(items.len().min(3));
            if items.len() > 3 {
                return Err(settlement_conflict());
            }
            for item in items {
                let JsonValue::String(name) = item else {
                    return Err(settlement_conflict());
                };
                names.push(name.as_str());
            }
            checked_read_failures(names.into_iter())
        }
        _ => Err(settlement_conflict()),
    }
}

fn read_failure_audit(reply: &ReplySettlement, fact: &str) -> Result<AuditObligation, WeftonError> {
    let id = format!(
        "turn.read_failed/{}:{}{}:{}{}:{fact}",
        reply.project_id.len(),
        reply.project_id,
        reply.runtime_session_id.len(),
        reply.runtime_session_id,
        reply.turn_id
    );
    let key = format!(
        "audit.obligation/{}",
        id.as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", reply.agent_id),
        "turn.read_failed",
        &JsonValue::String(reply.project_id.clone()),
        &JsonValue::String(reply.turn_id.clone()),
        &JsonValue::Object(
            [
                ("read".into(), JsonValue::String(fact.into())),
                ("status".into(), JsonValue::String("not known".into())),
                ("outboxKey".into(), JsonValue::String(key.clone())),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

impl wefton_feature_ports::messages::MessageRecovery for RecoverySettlement {
    fn flush_journal(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    > {
        super::recovery_ops::flush_journal(self, request)
    }
    fn settle_message(
        &self,
        task_id: &str,
    ) -> Result<
        wefton_feature_ports::messages::SettlementResult,
        wefton_foundation::core_error::WeftonError,
    > {
        super::recovery_ops::settle_task(self, task_id)
    }
    fn stage_reply(
        &self,
        reply: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<
        wefton_feature_ports::messages::SettlementResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.stage_reply_with_text(reply, &reply.reply)
    }

    fn stage_reply_with_text(
        &self,
        reply: &ReplySettlement,
        whole_reply: &str,
    ) -> Result<SettlementResult, WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::InsertRecord;
        reply.validate()?;
        let store = self._state.project_store(&reply.project_id)?;
        let id = format!(
            "{}:{}{}",
            reply.runtime_session_id.len(),
            reply.runtime_session_id,
            reply.turn_id
        );
        let mut fields = reply_fields(reply);
        fields.insert(
            "blocker".into(),
            blocker_line(whole_reply).map_or(JsonValue::Null, |line| {
                let held = wefton_foundation::redact::held_value_registry();
                let line = wefton_foundation::redact::scrub_secrets(line, &held);
                let limit = wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES;
                JsonValue::String(line[..line.floor_char_boundary(limit)].into())
            }),
        );
        let check = |current: &wefton_state_ports::store::StoredRecord| {
            if fields
                .iter()
                .all(|(key, value)| current.fields.get(key) == Some(value))
            {
                Ok(wefton_feature_ports::messages::SettlementResult)
            } else {
                Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "Reply stage binding mismatch".into(),
                    details: Default::default(),
                })
            }
        };
        // The stage and its open row commit as one, after the binding
        // check: a reader never sees the stage without its index entry
        // whatever the order of ids, and a refused binding writes
        // nothing at all.
        if let Some(current) = store.get("reply-settlements", &id)? {
            return check(&current);
        }
        use wefton_state_ports::store::open_index;
        let open_fields = std::collections::BTreeMap::from([
            (
                "messageId".into(),
                JsonValue::String(reply.message_id.clone()),
            ),
            ("stageId".into(), JsonValue::String(id.clone())),
        ]);
        match open_index::commit_row_with_open(
            store,
            "reply-settlements",
            &InsertRecord {
                id: id.clone(),
                fields: fields.clone(),
            },
            open_index::KIND_REPLY_STAGE,
            &reply.message_id,
            &id,
            open_fields,
        ) {
            Ok(_) => Ok(wefton_feature_ports::messages::SettlementResult),
            Err(error) if error.code == ErrorCode::Conflict => {
                match store.get("reply-settlements", &id)? {
                    Some(current) => check(&current),
                    None => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }
    fn stage_reply_read_failures(
        &self,
        reply: &ReplySettlement,
        failures: &[&str],
    ) -> Result<(), WeftonError> {
        reply.validate()?;
        let failures = checked_read_failures(failures.iter().copied())?;
        let store = self._state.project_store(&reply.project_id)?;
        let id = format!(
            "{}:{}{}",
            reply.runtime_session_id.len(),
            reply.runtime_session_id,
            reply.turn_id
        );
        let expected = reply_fields(reply);
        let row = store
            .get("reply-settlements", &id)?
            .ok_or_else(settlement_conflict)?;
        if !expected
            .iter()
            .all(|(key, value)| row.fields.get(key) == Some(value))
        {
            return Err(settlement_conflict());
        }
        let previous = stage_read_failures(&row)?;
        let mut combined = previous.clone();
        combined.extend(failures);
        if combined == previous {
            return Ok(());
        }
        if row.fields.get("settled") == Some(&JsonValue::Bool(true)) {
            return Err(settlement_conflict());
        }
        store.update("reply-settlements", &id, Some(row.version), &mut |stage| {
            stage.fields.insert(
                "readFailures".into(),
                JsonValue::Array(
                    combined
                        .iter()
                        .map(|item| JsonValue::String(item.clone()))
                        .collect(),
                ),
            );
            Ok(None)
        })?;
        Ok(())
    }
    fn settle_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.settle_door(
            reply,
            None,
            RecoveryBatch::default(),
            true,
            DoorSource::LiveTurn,
            None,
        )?;
        Ok(SettlementResult)
    }

    fn finish_dispatch_failure(
        &self,
        claim: &DispatchClaimV1,
        evidence: TurnEndEvidenceV1,
    ) -> Result<TurnEndV1, WeftonError> {
        use wefton_contracts::proto_vocab::DeliveryState;
        if evidence.class == EndClass::Done {
            return Err(settlement_conflict());
        }
        let dispatch = &claim.dispatch;
        let store = self._state.project_store(&dispatch.project)?;
        let ledger = DispatchLedger::new(store, &dispatch.project);
        if let Some(end) = ledger.end(&dispatch.dispatch_id)? {
            return Ok(end);
        }
        let snapshot = ledger
            .read_liveness_snapshot(&dispatch.dispatch_id)?
            .ok_or_else(settlement_conflict)?;
        if snapshot.dispatch.generation != dispatch.generation
            || snapshot.source.as_ref() != Some(&claim.source)
        {
            return Err(settlement_conflict());
        }
        let mut writes = Vec::new();
        if let Some(id) = &dispatch.message_id
            && let Some(mut row) = store.get("messages", id)?
        {
            let record = crate::msg_send::message_from_record(&row)?;
            if record.envelope.project_id != dispatch.project {
                return Err(settlement_conflict());
            }
            if matches!(
                record.delivery_state,
                DeliveryState::Queued | DeliveryState::Routed | DeliveryState::Injected
            ) {
                let JsonValue::Object(fields) = wefton_task_rules::msg_state::transition_delivery(
                    &JsonValue::Object(row.fields),
                    DeliveryState::Failed,
                    Some(&evidence.reason),
                    self._failures._clock.now(),
                )?
                else {
                    return Err(settlement_conflict());
                };
                row.fields = fields;
                writes.push(AuditedChange::Replace {
                    collection: "messages".into(),
                    record: row,
                });
            }
        }
        if let TurnSourceV1::Obligation { event_id } = &claim.source {
            writes.push(settle_wake(store, claim, event_id)?);
        }
        ledger.finish(
            &dispatch.dispatch_id,
            dispatch.generation,
            evidence,
            FinishChanges {
                writes,
                child: None,
                audience_owner: false,
            },
        )
    }

    fn settle_dispatch_reply(
        &self,
        reply: &ReplySettlement,
        claim: &DispatchClaimV1,
        evidence: TurnEndEvidenceV1,
    ) -> Result<TurnEndV1, WeftonError> {
        self.settle_door(
            reply,
            Some((claim, evidence)),
            RecoveryBatch::default(),
            false,
            DoorSource::LiveTurn,
            None,
        )?
        .end
        .ok_or_else(settlement_conflict)
    }
    fn reconcile_work(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<Vec<wefton_contracts::platform_recovery_records::RecoveryItem>, WeftonError> {
        if let Some(project) = &request.scope.project_id {
            let store = self._state.project_store(project)?;
            return request
                .work_ids
                .iter()
                .map(|work| {
                    super::recovery_ops::project_evidence(store, project, work, request.owner_epoch)
                })
                .collect();
        }
        super::recovery_ops::reconcile_work(
            self,
            &request.work_ids,
            request.owner_epoch,
            request.stop_intent_revision,
        )
    }
}

#[derive(Clone, Default)]
pub(crate) struct RecoveryBatch {
    pub changes: Vec<AuditedChange>,
    pub obligations: Vec<AuditObligation>,
    pub journal_stage: bool,
}

/// The claim one recovery settlement holds on its message: one row per
/// settled message, written in the same commit as the settlement itself.
/// Whoever commits it first settles the message; whoever finds it committed
/// does nothing. Recovery converges every attempt at one message into one
/// settlement; the session-and-turn receipts stay as detail. A live turn
/// writes no claim: each live turn's saying is a new effect and settles.
pub(crate) const SETTLED_MESSAGE_COLLECTION: &str = "settled-messages";

/// One row per settled request, keyed by the request's message id, written
/// in the same commit as the settlement itself by every path through the
/// door (live turns included). The session-and-turn receipts stay as
/// detail, but "is this request settled" never scans them: the project
/// collects one receipt per turn for years, and a scan breaks at its cap.
/// Unlike the recovery claim above, this row converges nothing: a second
/// settlement of the same request leaves the row as it found it.
pub const SETTLED_REQUEST_COLLECTION: &str = "settled-requests";

/// Proof that this call settled the reply through the door. Only the door
/// makes it: the field is private, so no path can forge a settlement that
/// did not go through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoorSeal {
    _sealed: (),
}

/// What the one settlement door did with a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorOutcome {
    /// This call settled the message.
    Settled(DoorSeal),
    /// Another path already settled it; this call did nothing.
    AlreadySettled,
}

/// The door's answer: the dispatch end for a canonical settle, and whether
/// this call settled or found the message settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DoorEnd {
    pub end: Option<TurnEndV1>,
    pub outcome: DoorOutcome,
}

enum SettledCheck {
    Settled(Box<DoorEnd>),
    OtherWon,
    Undecided,
}

/// Where the reply being settled was recorded. Every path stages its reply
/// before settling it, so the notice can always say the reply is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoorSource {
    LiveTurn,
    JournalStage,
    ProductionStage,
    KeptReply,
}

impl DoorSource {
    /// Recovery converges one message into one settlement, so every
    /// recovery path claims the message id. A live turn's saying settles on
    /// its own: two live turns that answer one message settle twice, and a
    /// repeated live turn converges on its stage flag instead.
    fn claims_message(&self) -> bool {
        !matches!(self, DoorSource::LiveTurn)
    }

    fn describe(&self) -> (&'static str, &'static str) {
        match self {
            DoorSource::LiveTurn => ("recorded turn reply", "回合回覆"),
            DoorSource::JournalStage => ("recorded journal-staged reply", "日誌暫存回覆"),
            DoorSource::ProductionStage => ("recorded production-stage reply", "正式暫存回覆"),
            DoorSource::KeptReply => (
                "recorded complete reply of the interrupted turn",
                "中斷回合的完整回覆",
            ),
        }
    }
}

/// One door for every settlement: journal, every production stage, kept
/// reply and live turn all call this one function. The recovery paths claim
/// the message id together with the settlement, so one message converges
/// into one settlement no matter how many attempts recorded a reply;
/// whoever comes second gets [`DoorOutcome::AlreadySettled`] and does
/// nothing. A live turn claims nothing: its saying is a new effect and
/// settles, while a repeated live turn converges on its stage flag.
///
/// A failing commit is tried [`SETTLE_TRIES`] times with growing pauses;
/// when every try fails the leader hears it once per saying and the error
/// is returned, so the message stays unsettled instead of being requeued as
/// new work. Only commit races and store errors are retried: a refusal that
/// another owner or another reply already decided fails fast, without a
/// notice.
const SETTLE_TRIES: usize = 5;
/// Pauses before tries 2..=5: growing, 1.5 s in total.
const SETTLE_PAUSES_MS: [u64; 4] = [100, 200, 400, 800];

impl RecoverySettlement {
    pub(crate) fn settle_door(
        &self,
        reply: &ReplySettlement,
        canonical: Option<(&DispatchClaimV1, TurnEndEvidenceV1)>,
        batch: RecoveryBatch,
        inline: bool,
        source: DoorSource,
        whole_reply: Option<&str>,
    ) -> Result<DoorEnd, WeftonError> {
        let outcome = self.settle_door_inner(reply, canonical, batch, inline, source, whole_reply);
        if outcome.is_ok() {
            // Every success path leaves the stage settled (or found it
            // so): its open row goes. After the commit, best effort; a
            // row left behind dangles, which readers skip and heal.
            if let Ok(store) = self._state.project_store(&reply.project_id) {
                use wefton_state_ports::store::open_index;
                let id = format!(
                    "{}:{}{}",
                    reply.runtime_session_id.len(),
                    reply.runtime_session_id,
                    reply.turn_id
                );
                let _ = open_index::remove_open_by_id(
                    store,
                    &open_index::open_id(open_index::KIND_REPLY_STAGE, &reply.message_id, &id),
                );
            }
        }
        outcome
    }

    fn settle_door_inner(
        &self,
        reply: &ReplySettlement,
        canonical: Option<(&DispatchClaimV1, TurnEndEvidenceV1)>,
        batch: RecoveryBatch,
        inline: bool,
        source: DoorSource,
        whole_reply: Option<&str>,
    ) -> Result<DoorEnd, WeftonError> {
        use wefton_feature_ports::messages::MessageRecovery;
        let _work = self
            ._state
            .project_store(&reply.project_id)?
            .begin_host_work(
                wefton_state_ports::host_work::WorkKind::Settlement,
                &reply.turn_id,
            )?;
        let claiming = source.claims_message();
        let mut last = None;
        for try_index in 0..SETTLE_TRIES {
            if try_index > 0 {
                self._failures._clock.sleep(SETTLE_PAUSES_MS[try_index - 1]);
            }
            let attempt = canonical
                .as_ref()
                .map(|(claim, evidence)| (*claim, evidence.clone()));
            // A kept reply lives outside any stage row, so each try stages
            // its bytes first; staging the same turn twice is idempotent.
            // Every other path settles a row that is already staged.
            let outcome = if let Some(whole_reply) = whole_reply {
                self.stage_reply_with_text(reply, whole_reply)
                    .and_then(|_| {
                        self.commit_claimed(reply, attempt, batch.clone(), inline, claiming)
                    })
            } else {
                self.commit_claimed(reply, attempt, batch.clone(), inline, claiming)
            };
            match outcome {
                Ok(end) => return Ok(end),
                Err(error) => {
                    if !matches!(error.code, ErrorCode::Conflict | ErrorCode::IoError) {
                        return Err(error);
                    }
                    match self.settled_already(
                        reply,
                        canonical.as_ref().map(|(claim, _)| *claim),
                        claiming,
                    ) {
                        Ok(SettledCheck::Settled(end)) => return Ok(*end),
                        Ok(SettledCheck::OtherWon) => return Err(error),
                        Ok(SettledCheck::Undecided)
                            if error.details.get("reason")
                                == Some(&JsonValue::String("dispatch_reply_fenced".into())) =>
                        {
                            return Err(error);
                        }
                        Ok(SettledCheck::Undecided) => last = Some(error),
                        Err(_) => last = Some(error),
                    }
                }
            }
        }
        let error = last.expect("five tries always leave an error");
        if let Err(notice) = notify_unsettled_once(self, reply, source, &error) {
            wefton_foundation::eprintln_clean!(
                "unsettled reply notice not recorded ({:?}: {})",
                notice.code,
                notice.message
            );
        }
        Err(error)
    }

    /// After a failed commit: whoever finds the message claimed does nothing.
    /// For a canonical settle the dispatch end is returned when it carries
    /// this very reply; when another reply won, the caller's error stands —
    /// this reply was not recorded, so the turn must fail instead of
    /// believing it settled. Undecided means no claim, or the claim could
    /// not be read, so the caller retries. A live turn writes no claim, so
    /// only its own dispatch end can converge it; anything else retries and
    /// the next try settles or meets the stage flag.
    fn settled_already(
        &self,
        reply: &ReplySettlement,
        claim: Option<&DispatchClaimV1>,
        claiming: bool,
    ) -> Result<SettledCheck, WeftonError> {
        let store = self._state.project_store(&reply.project_id)?;
        if claiming
            && !store
                .get(SETTLED_MESSAGE_COLLECTION, &reply.message_id)?
                .is_some()
        {
            return Ok(SettledCheck::Undecided);
        }
        let Some(claim) = claim else {
            if claiming {
                return Ok(SettledCheck::Settled(Box::new(DoorEnd {
                    end: None,
                    outcome: DoorOutcome::AlreadySettled,
                })));
            }
            return Ok(SettledCheck::Undecided);
        };
        let reply_ref = wefton_feature_ports::messages::settled_reply_id(
            &reply.runtime_session_id,
            &reply.turn_id,
        );
        let ledger = DispatchLedger::new(store, &reply.project_id);
        match ledger.end(&claim.dispatch.dispatch_id)? {
            Some(end)
                if end.evidence.class == EndClass::Done
                    && end.evidence.reply_ref.as_deref() == Some(reply_ref.as_str()) =>
            {
                Ok(SettledCheck::Settled(Box::new(DoorEnd {
                    end: Some(end),
                    outcome: DoorOutcome::AlreadySettled,
                })))
            }
            Some(_) => Ok(SettledCheck::OtherWon),
            // No end yet: a claiming path already saw the message claimed,
            // so another reply won; a live turn retries and the next try
            // writes the end or meets it.
            None if claiming => Ok(SettledCheck::OtherWon),
            None => Ok(SettledCheck::Undecided),
        }
    }

    fn commit_claimed(
        &self,
        reply: &ReplySettlement,
        canonical: Option<(&DispatchClaimV1, TurnEndEvidenceV1)>,
        batch: RecoveryBatch,
        inline: bool,
        claiming: bool,
    ) -> Result<DoorEnd, WeftonError> {
        reply.validate()?;
        let store = self._state.project_store(&reply.project_id)?;
        let id = format!(
            "{}:{}{}",
            reply.runtime_session_id.len(),
            reply.runtime_session_id,
            reply.turn_id
        );
        let fields = reply_fields(reply);
        let reply_ref = wefton_feature_ports::messages::settled_reply_id(
            &reply.runtime_session_id,
            &reply.turn_id,
        );
        if let Some((claim, evidence)) = &canonical {
            let source_matches = match &claim.source {
                TurnSourceV1::Message { message_id } => {
                    message_id == &reply.message_id
                        && claim.dispatch.message_id.as_ref() == Some(message_id)
                }
                TurnSourceV1::Obligation { event_id } => {
                    claim.dispatch.message_id.is_none()
                        && wefton_state_ports::stall_zero::wake_event_id(&reply.message_id)
                            == Some(event_id.as_str())
                }
                TurnSourceV1::Direct => false,
            };
            if claim.dispatch.project != reply.project_id
                || !source_matches
                || evidence.class != EndClass::Done
                || evidence.turn_id.as_deref() != Some(reply.turn_id.as_str())
                || evidence.agent.as_deref() != Some(reply.agent_id.as_str())
            {
                return Err(settlement_conflict());
            }
            let ledger = DispatchLedger::new(store, &reply.project_id);
            if let Some(end) = ledger.end(&claim.dispatch.dispatch_id)? {
                if end.evidence.class == EndClass::Done
                    && end.evidence.reply_ref.as_deref() == Some(reply_ref.as_str())
                    && store
                        .get("settled-replies", &reply_ref)?
                        .is_some_and(|row| {
                            fields
                                .iter()
                                .all(|(key, value)| row.fields.get(key) == Some(value))
                        })
                {
                    return Ok(DoorEnd {
                        end: Some(end),
                        outcome: DoorOutcome::AlreadySettled,
                    });
                }
                return Err(settlement_conflict());
            }
            let snapshot = ledger
                .read_liveness_snapshot(&claim.dispatch.dispatch_id)?
                .ok_or_else(settlement_conflict)?;
            if snapshot.dispatch != claim.dispatch
                || snapshot.source.as_ref() != Some(&claim.source)
            {
                return Err(settlement_conflict());
            }
        }
        let check = |row: &wefton_state_ports::store::StoredRecord| -> Result<bool, WeftonError> {
            if !fields
                .iter()
                .all(|(key, value)| row.fields.get(key) == Some(value))
            {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "Reply stage binding mismatch".into(),
                    details: Default::default(),
                });
            }
            match row.fields.get("settled") {
                None => Ok(false),
                Some(JsonValue::Bool(true)) => Ok(true),
                _ => Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "Invalid reply settlement marker".into(),
                    details: Default::default(),
                }),
            }
        };
        // Serialize the final fence with reassignment, including journal replay.
        let mut assignments = Vec::new();
        for id in std::iter::once(&reply.message_id).chain(&reply.addressed_message_ids) {
            if let Some(row) = store.get("messages", id)?
                && matches!(row.fields.get("type"), Some(JsonValue::String(kind)) if kind == "TASK_ASSIGN")
            {
                assignments.push(row);
            }
        }
        let managed = store
            .get("messages", &reply.message_id)?
            .is_some_and(|row| row.fields.contains_key(super::route_owner::ROUTE_TURN));
        let _lock = if assignments.is_empty() && !managed && !inline && canonical.is_none() {
            None
        } else {
            Some(
                wefton_state_ports::store::project_lock::ProjectLock::acquire(
                    store,
                    &reply.project_id,
                )?,
            )
        };
        for row in assignments {
            crate::msg_send::check_assignment(store, &row, &reply.agent_id)?;
        }
        let mut read_failures = std::collections::BTreeSet::new();
        let (stage_change, blocker) = match store.get("reply-settlements", &id)? {
            Some(mut stage) => {
                if check(&stage)? {
                    // The settlement is durable (the flag commits with it),
                    // so whoever settled it first won; this call does
                    // nothing, with or without a batch of its own.
                    return Ok(DoorEnd {
                        end: None,
                        outcome: DoorOutcome::AlreadySettled,
                    });
                }
                read_failures = stage_read_failures(&stage)?;
                stage.fields.insert("settled".into(), JsonValue::Bool(true));
                let blocker = match stage.fields.get("blocker") {
                    Some(JsonValue::String(line)) => Some(line.clone()),
                    _ => None,
                };
                (
                    AuditedChange::Replace {
                        collection: "reply-settlements".into(),
                        record: stage,
                    },
                    blocker,
                )
            }
            None if batch.journal_stage => {
                let mut stage = fields.clone();
                stage.insert("settled".into(), JsonValue::Bool(true));
                (
                    AuditedChange::Insert {
                        collection: "reply-settlements".into(),
                        record: InsertRecord {
                            id: id.clone(),
                            fields: stage,
                        },
                    },
                    blocker_line(&reply.reply).map(str::to_owned),
                )
            }
            None => {
                return Err(WeftonError {
                    code: ErrorCode::NotFound,
                    message: "Reply stage missing".into(),
                    details: Default::default(),
                });
            }
        };
        if let Some(message) = store.get("messages", &reply.message_id)? {
            super::route_owner::check_reply(&message, &reply.turn_id)?;
        }
        let mut settled_fields = fields.clone();
        if let Some(at) = crate::msg_send::message_time::format_time(self._failures._clock.now()) {
            settled_fields.insert("settled_at".into(), JsonValue::String(at));
        }
        let recovering = !batch.changes.is_empty();
        let mut changes = batch.changes;
        // A confirmation can be one of several addressed messages. Index
        // its first final answer atomically with the settlement, never an
        // interrupted attempt or a turn in a different conversation.
        if !reply.early {
            use wefton_feature_ports::review_freshness::{REPAIR_ANSWERS, repair_question_session};
            let requests = std::iter::once(&reply.message_id)
                .chain(&reply.addressed_message_ids)
                .filter(|id| id.starts_with("repair-confirm:"))
                .collect::<std::collections::BTreeSet<_>>();
            for request in requests {
                if let Some(message) = store.get("messages", request)?
                    && repair_question_session(&message) == Some(reply.runtime_session_id.as_str())
                    && message.fields.get("to") == fields.get("agent_id")
                    && store.get(REPAIR_ANSWERS, request)?.is_none()
                {
                    changes.push(AuditedChange::Insert {
                        collection: REPAIR_ANSWERS.into(),
                        record: InsertRecord {
                            id: request.clone(),
                            fields: [("reply".into(), JsonValue::String(reply_ref.clone()))].into(),
                        },
                    });
                }
            }
        }
        // Recovery claims the message id in the same commit as the
        // settlement; a live turn claims nothing and always settles its
        // own saying.
        if claiming {
            changes.push(AuditedChange::Insert {
                collection: SETTLED_MESSAGE_COLLECTION.into(),
                record: InsertRecord {
                    id: reply.message_id.clone(),
                    fields: std::collections::BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String(reply.message_id.clone()),
                    )]),
                },
            });
        }
        // The keyed receipt for this request. A second settlement of the
        // same request (two live turns answering one message settle twice)
        // leaves the row alone; a lost race retries and then sees it.
        if store
            .get(SETTLED_REQUEST_COLLECTION, &reply.message_id)?
            .is_none()
        {
            changes.push(AuditedChange::Insert {
                collection: SETTLED_REQUEST_COLLECTION.into(),
                record: InsertRecord {
                    id: reply.message_id.clone(),
                    fields: std::collections::BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String(reply.message_id.clone()),
                    )]),
                },
            });
        }
        changes.extend([
            AuditedChange::Insert {
                collection: "settled-replies".into(),
                record: InsertRecord {
                    id: reply_ref.clone(),
                    fields: settled_fields,
                },
            },
            stage_change,
        ]);
        // A settlement can also name a receipt-only marker. Only a
        // request that acquired a route owns a running reservation.
        if let Some(lock) = &_lock
            && store
                .get(wefton_contracts::request::COLLECTION, &reply.message_id)?
                .is_some()
            && let Some(message) = store.get("messages", &reply.message_id)?
        {
            crate::request::commit_request(
                store,
                lock,
                &message,
                wefton_contracts::request::Event::AnswerDigest(wefton_foundation::sha256_hex(
                    reply.reply.as_bytes(),
                )),
                wefton_state_ports::stall_zero_results::epoch_ms(self._failures._clock.now()),
                &mut changes,
            )?;
        }
        let mut obligations = batch.obligations;
        obligations.push(reply.audit.clone());
        for fact in read_failures {
            obligations.push(read_failure_audit(reply, &fact)?);
        }
        if let Some(line) = blocker
            && let Some(message) = store.get("messages", &reply.message_id)?
        {
            let task_id = match message.fields.get("task_id") {
                Some(JsonValue::String(id)) => Some(id),
                _ => match message.fields.get("body") {
                    Some(JsonValue::Object(body)) => {
                        match body.get("taskId").or_else(|| body.get("task_id")) {
                            Some(JsonValue::String(id)) => Some(id),
                            _ => None,
                        }
                    }
                    _ => None,
                },
            };
            if let Some(task_id) = task_id
                && let Some(mut task) = store.get("tasks", task_id)?
                && matches!(task.fields.get("assignee"), Some(JsonValue::String(id)) if id == &reply.agent_id)
                && matches!(task.fields.get("state"), Some(JsonValue::String(state)) if matches!(state.as_str(), "PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS" | "VERIFIED"))
            {
                let at = crate::msg_send::message_time::format_time(self._failures._clock.now())
                    .ok_or_else(|| WeftonError {
                        code: ErrorCode::InvalidInput,
                        message: "clock time is out of range".into(),
                        details: Default::default(),
                    })?;
                task.fields.insert("blocked".into(), JsonValue::Bool(true));
                task.fields.insert(
                    "lastBlocker".into(),
                    JsonValue::Object(std::collections::BTreeMap::from([
                        ("text".into(), JsonValue::String(line.clone())),
                        (
                            "messageId".into(),
                            JsonValue::String(reply.message_id.clone()),
                        ),
                        ("at".into(), JsonValue::String(at)),
                        ("replyRef".into(), JsonValue::String(reply_ref.clone())),
                    ])),
                );
                let scope = JsonValue::Object(std::collections::BTreeMap::from([
                    (
                        "projectId".into(),
                        JsonValue::String(reply.project_id.clone()),
                    ),
                    ("agentId".into(), JsonValue::String(reply.agent_id.clone())),
                    ("taskId".into(), JsonValue::String(task_id.clone())),
                    (
                        "messageId".into(),
                        JsonValue::String(reply.message_id.clone()),
                    ),
                ]));
                let event_id = format!("task.worker_blocked:{id}");
                let key = format!(
                    "audit.obligation/{}",
                    event_id
                        .as_bytes()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>()
                );
                let event = wefton_state_ports::audit::sanitize_audit_event(
                    &format!("agent:{}", reply.agent_id),
                    "task.worker_blocked",
                    &scope,
                    &JsonValue::Null,
                    &JsonValue::Object(std::collections::BTreeMap::from([(
                        "outboxKey".into(),
                        JsonValue::String(key.clone()),
                    )])),
                    &wefton_foundation::redact::held_value_registry(),
                )?;
                obligations.push(wefton_state_ports::store::AuditObligation {
                    key,
                    after_seq: 0,
                    event,
                });
                changes.push(AuditedChange::Replace {
                    collection: "tasks".into(),
                    record: task,
                });
            }
        }
        if let Some((claim, mut evidence)) = canonical {
            let addressed: std::collections::BTreeSet<_> =
                reply.addressed_message_ids.iter().collect();
            if addressed.len() != 1 || !addressed.contains(&reply.message_id) {
                return Err(settlement_conflict());
            }
            if let TurnSourceV1::Obligation { event_id } = &claim.source {
                changes.push(settle_wake(store, claim, event_id)?);
            } else {
                let row = store
                    .get("messages", &reply.message_id)?
                    .ok_or_else(settlement_conflict)?;
                acknowledge_with_leftover(
                    store,
                    row,
                    reply,
                    self._failures._clock.now(),
                    &mut changes,
                )?;
            }
            evidence.reply_ref = Some(reply_ref.clone());
            let store = AuditedDispatchStore {
                inner: store,
                obligations: &obligations,
            };
            let end = DispatchLedger::new(&store, &reply.project_id).finish(
                &claim.dispatch.dispatch_id,
                claim.dispatch.generation,
                evidence,
                FinishChanges {
                    writes: changes,
                    child: None,
                    audience_owner: false,
                },
            )?;
            if end.evidence.class != EndClass::Done
                || end.evidence.reply_ref.as_deref() != Some(reply_ref.as_str())
            {
                return Err(settlement_conflict());
            }
            return Ok(DoorEnd {
                end: Some(end),
                outcome: DoorOutcome::Settled(DoorSeal { _sealed: () }),
            });
        }
        if (inline || managed)
            && let Some(row) = store.get("messages", &reply.message_id)?
            && matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if state == "ROUTED" || state == "INJECTED")
        {
            acknowledge_with_leftover(
                store,
                row,
                reply,
                self._failures._clock.now(),
                &mut changes,
            )?;
        }
        match store.commit_audited_at_head(&changes, &obligations) {
            Ok(_) => Ok(DoorEnd {
                end: None,
                outcome: DoorOutcome::Settled(DoorSeal { _sealed: () }),
            }),
            Err(error) if !recovering && error.code == ErrorCode::Conflict => {
                if let Some(row) = store.get("reply-settlements", &id)?
                    && check(&row)?
                {
                    return Ok(DoorEnd {
                        end: None,
                        outcome: DoorOutcome::AlreadySettled,
                    });
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
}

/// One saying's identity for once-per-saying effects: the message plus the
/// staged reply's session and turn. Length-prefixed like the stage rows so
/// no id text can blur the joints; compared by exact match only, never
/// parsed.
fn saying_key(reply: &ReplySettlement) -> String {
    format!(
        "{}:{}:{}:{}{}",
        reply.message_id.len(),
        reply.message_id,
        reply.runtime_session_id.len(),
        reply.runtime_session_id,
        reply.turn_id
    )
}

/// Tells the leader's office, once per saying, that a recorded reply could
/// not be settled: the reason it failed and the command that shows the
/// stuck work. The notice and its once-flag commit atomically; when the flag
/// is there, another round already told them. A new saying is a new
/// effect: two turns stuck on one message are heard twice, each naming its
/// turn so the two notices never read as a duplicate.
const UNSETTLED_NOTICED_COLLECTION: &str = "recovery-unsettled-noticed";

fn notify_unsettled_once(
    settlement: &RecoverySettlement,
    reply: &ReplySettlement,
    source: DoorSource,
    error: &WeftonError,
) -> Result<(), WeftonError> {
    use wefton_state_ports::leader_inbox;
    let store = settlement._state.project_store(&reply.project_id)?;
    let saying = saying_key(reply);
    if store.get(UNSETTLED_NOTICED_COLLECTION, &saying)?.is_some() {
        return Ok(());
    }
    let Some(leader) = leader_inbox::leader_of_record(store, &reply.project_id)? else {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "no leader of record to tell".into(),
            details: Default::default(),
        });
    };
    let task_id =
        store
            .get("messages", &reply.message_id)?
            .and_then(|row| match row.fields.get("task_id") {
                Some(JsonValue::String(task)) if !task.is_empty() => Some(task.clone()),
                _ => None,
            });
    let actor = format!("agent:{leader}");
    let command = match task_id {
        Some(task) => wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .arg(&task)
            .flag("actor", &actor)
            .to_string(),
        None => wefton_foundation::next_command::PrintedCommand::wefton(&["inbox"])
            .flag("project", &reply.project_id)
            .flag("actor", &actor)
            .to_string(),
    };
    let reason = truncate_reason(&format!("{:?}: {}", error.code, error.message));
    let at_ms = settlement
        ._failures
        ._clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|span| u64::try_from(span.as_millis()).ok())
        .unwrap_or(0);
    let (source_en, source_zh) = source.describe();
    let build = || {
        let notice = leader_inbox::enqueue(
            store,
            &reply.project_id,
            leader_inbox::Notice {
                id: format!("reply-unsettled:{saying}"),
                kind: "recovery_reply_unsettled".into(),
                agent: reply.agent_id.clone(),
                text: format!(
                    "Message {} from {} (turn {}): its {source_en} could not be settled after {SETTLE_TRIES} tries ({reason}); the reply is recorded and the message stays unsettled — it is not requeued as new work. / 訊息 {}（來自 {}，回合 {}）：其已記錄的{source_zh}在 {SETTLE_TRIES} 次嘗試後仍無法結算（{reason}）；回覆已保留，訊息維持未結算——不會當作新工作重排。Next / 下一步  {command}\nRecovery tries again on its own; fix the store error and the message settles by itself. / 復原程序會自行重試；修好儲存錯誤後訊息會自行結算。",
                    reply.message_id,
                    reply.agent_id,
                    reply.turn_id,
                    reply.message_id,
                    reply.agent_id,
                    reply.turn_id,
                ),
                at_ms,
            },
        )?;
        let flag = AuditedChange::Insert {
            collection: UNSETTLED_NOTICED_COLLECTION.into(),
            record: InsertRecord {
                id: saying.clone(),
                fields: std::collections::BTreeMap::from([
                    ("reason".into(), JsonValue::String(reason.clone())),
                    ("command".into(), JsonValue::String(command.clone())),
                    ("turn_id".into(), JsonValue::String(reply.turn_id.clone())),
                ]),
            },
        };
        Ok(vec![flag, notice])
    };
    // Only the once-flag says that they were told; another notice does not.
    match leader_inbox::tell(store, build) {
        Err(error)
            if error.code == ErrorCode::Conflict
                && store.get(UNSETTLED_NOTICED_COLLECTION, &saying)?.is_some() =>
        {
            Ok(())
        }
        result => result,
    }
}

fn truncate_reason(reason: &str) -> String {
    const MAX: usize = 240;
    if reason.len() <= MAX {
        return reason.to_string();
    }
    let mut end = MAX.min(reason.len());
    while end > 0 && !reason.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &reason[..end])
}

fn settle_wake(
    store: &dyn StorePort,
    claim: &DispatchClaimV1,
    event_id: &str,
) -> Result<AuditedChange, WeftonError> {
    use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
    use wefton_state_ports::stall_zero::{WAKE_OBLIGATIONS, decode, replace};
    let row = store
        .get(WAKE_OBLIGATIONS, event_id)?
        .ok_or_else(settlement_conflict)?;
    let mut wake: WakeObligationV1 = decode(&row)?;
    if wake.project != claim.dispatch.project
        || !matches!(&wake.state, WakeState::Claimed { dispatch_id, generation }
            if dispatch_id == &claim.dispatch.dispatch_id && *generation == claim.dispatch.generation)
    {
        return Err(settlement_conflict());
    }
    wake.state = WakeState::Settled;
    replace(WAKE_OBLIGATIONS, &row, &wake)
}

fn settlement_conflict() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "dispatch reply binding mismatch".into(),
        details: [(
            "reason".into(),
            JsonValue::String("dispatch_reply_fenced".into()),
        )]
        .into(),
    }
}

fn acknowledge_with_leftover(
    store: &dyn StorePort,
    row: StoredRecord,
    reply: &ReplySettlement,
    now: std::time::SystemTime,
    changes: &mut Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    if let Some(text) = crate::task_message::leftover_words_notice(&row.fields) {
        let at_ms = now
            .duration_since(std::time::UNIX_EPOCH)
            .map(|span| u64::try_from(span.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        changes.push(wefton_state_ports::leader_inbox::enqueue(
            store,
            &reply.project_id,
            wefton_state_ports::leader_inbox::Notice {
                id: format!("carried-words-more:{}", reply.message_id),
                kind: "carried_words_more".into(),
                agent: reply.agent_id.clone(),
                text,
                at_ms,
            },
        )?);
    }
    // The host route and the queued assignment are separate records.
    // Complete the assignment in the reply transaction, including replay.
    // A later ask for the same task has its own message and must stay queued.
    use super::route_owner::{ROUTE_TURN, assigned_run, field};
    if !reply.early
        && field(&row, "type") == Some("TASK_ASSIGN")
        && field(&row, ROUTE_TURN) == Some(reply.turn_id.as_str())
        && let Some(run_id) = field(&row, ROUTE_RUN_ID)
        && let Some(task) = field(&row, "task_id")
        && let Some(mut run) = assigned_run(store, &row)?
        && field(&run, "runId") == Some(run_id)
        && field(&run, "projectId") == Some(reply.project_id.as_str())
        && field(&run, "requestMessageId") == Some(reply.message_id.as_str())
        && field(&run, "agentId") == Some(reply.agent_id.as_str())
        && field(&run, "taskId") == Some(task)
        && field(&run, "status") == Some("queued")
    {
        run.fields
            .insert("status".into(), JsonValue::String("completed".into()));
        changes.push(AuditedChange::Replace {
            collection: "runs".into(),
            record: run,
        });
    }
    changes.push(acknowledge_reply(row, reply, now)?);
    Ok(())
}

fn acknowledge_reply(
    row: StoredRecord,
    reply: &ReplySettlement,
    now: std::time::SystemTime,
) -> Result<AuditedChange, WeftonError> {
    super::route_owner::check_reply(&row, &reply.turn_id)?;
    let message = crate::msg_send::message_from_record(&row)?;
    if message.envelope.project_id != reply.project_id || message.envelope.to != reply.agent_id {
        return Err(settlement_conflict());
    }
    acknowledge_recovered(row, message.delivery_state, now)
}

pub(super) fn acknowledge_recovered(
    mut row: StoredRecord,
    state: wefton_contracts::proto_vocab::DeliveryState,
    now: std::time::SystemTime,
) -> Result<AuditedChange, WeftonError> {
    use wefton_contracts::proto_vocab::DeliveryState;
    use wefton_task_rules::msg_state::transition_delivery;
    let mut value = JsonValue::Object(row.fields);
    if state == DeliveryState::Routed {
        value = transition_delivery(&value, DeliveryState::Injected, None, now)?;
    } else if state != DeliveryState::Injected {
        return Err(settlement_conflict());
    }
    let JsonValue::Object(fields) =
        transition_delivery(&value, DeliveryState::Acknowledged, Some("done"), now)?
    else {
        return Err(settlement_conflict());
    };
    row.fields = fields;
    Ok(AuditedChange::Replace {
        collection: "messages".into(),
        record: row,
    })
}

pub(crate) fn audited_dispatch_store<'a>(
    store: &'a dyn StorePort,
    obligations: &'a [AuditObligation],
) -> impl StorePort + 'a {
    AuditedDispatchStore {
        inner: store,
        obligations,
    }
}

struct AuditedDispatchStore<'a> {
    inner: &'a dyn StorePort,
    obligations: &'a [AuditObligation],
}

type StoreResult<T> = Result<T, WeftonError>;
type UpdateRow<'a> = dyn FnMut(&mut StoredRecord) -> StoreResult<Option<StoredRecord>> + 'a;
type SelectRow<'a> = dyn Fn(&StoredRecord) -> bool + 'a;
type ArchiveRow<'a> = dyn FnMut(&StoredRecord) -> StoreResult<InsertRecord> + 'a;

macro_rules! delegate_store {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $result:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> StoreResult<$result> {
            self.inner.$name($($arg),*)
        })*
    };
}

impl StorePort for AuditedDispatchStore<'_> {
    delegate_store! {
        fn get(collection: &str, id: &str) -> Option<StoredRecord>;
        fn list(collection: &str, predicate: &SelectRow<'_>) -> Vec<StoredRecord>;
        fn insert(collection: &str, record: &InsertRecord) -> DurableCommit<StoredRecord>;
        fn update(collection: &str, id: &str, version: Option<u64>, update: &mut UpdateRow<'_>) -> DurableCommit<StoredRecord>;
        fn update_many(collection: &str, patches: &[VersionedPatch]) -> DurableCommit<Vec<StoredRecord>>;
        fn delete(collection: &str, id: &str, version: Option<u64>) -> DurableCommit<bool>;
        fn prune(collection: &str, predicate: &SelectRow<'_>, dry_run: bool) -> Vec<String>;
        fn archive_and_prune(collection: &str, archive: &str, predicate: &SelectRow<'_>, summarize: &mut ArchiveRow<'_>) -> DurableCommit<Vec<String>>;
        fn commit_audited(changes: &[AuditedChange], obligations: &[AuditObligation]) -> DurableCommit<()>;
        fn acquire_file_lock(path: &std::path::Path, options: &LockOptions) -> Box<dyn AdvisoryLock>;
    }

    fn commit_batch(&self, changes: &[AuditedChange]) -> StoreResult<DurableCommit<()>> {
        if self.obligations.is_empty() {
            self.inner.commit_batch(changes)
        } else {
            self.inner.commit_audited_at_head(changes, self.obligations)
        }
    }
}

fn reply_fields(
    reply: &wefton_feature_ports::messages::ReplySettlement,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::JsonValue;
    std::collections::BTreeMap::from([
        (
            "project_id".into(),
            JsonValue::String(reply.project_id.clone()),
        ),
        ("agent_id".into(), JsonValue::String(reply.agent_id.clone())),
        (
            "message_id".into(),
            JsonValue::String(reply.message_id.clone()),
        ),
        ("turn_id".into(), JsonValue::String(reply.turn_id.clone())),
        (
            "session_id".into(),
            JsonValue::String(reply.runtime_session_id.clone()),
        ),
        ("reply".into(), JsonValue::String(reply.reply.clone())),
        ("early".into(), JsonValue::Bool(reply.early)),
        (
            "addressed_message_ids".into(),
            JsonValue::Array(
                reply
                    .addressed_message_ids
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        ),
    ])
}

pub const ROUTE_RUN_ID: &str = "route_run_id";

pub fn advance_delivery(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
    to: wefton_contracts::proto_vocab::DeliveryState,
    outcome: Option<&str>,
) -> Result<crate::msg_send::MessageRecord, WeftonError> {
    advance_delivery_with_route(settlement, message_id, actor, to, outcome, None)
}

pub(crate) fn route_for_run(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
    run: &wefton_feature_ports::messages::RouteRun<'_>,
) -> Result<crate::msg_send::MessageRecord, WeftonError> {
    advance_delivery_with_route(
        settlement,
        message_id,
        actor,
        wefton_contracts::proto_vocab::DeliveryState::Routed,
        None,
        Some(run),
    )
}

fn advance_delivery_with_route(
    settlement: &crate::tasks_messages::recovery_settlement::RecoverySettlement,
    message_id: &str,
    actor: &str,
    to: wefton_contracts::proto_vocab::DeliveryState,
    outcome: Option<&str>,
    route_run: Option<&wefton_feature_ports::messages::RouteRun<'_>>,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::proto_vocab::DeliveryState;
    let error = |code, reason: &str| WeftonError {
        code,
        message: "message delivery is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    };
    if message_id.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "message_id_required"));
    }
    if route_run.is_some_and(|run| run.run_id.trim().is_empty()) {
        return Err(error(ErrorCode::InvalidInput, "message_route_run_invalid"));
    }

    let store = settlement._state.store();
    let initial = store
        .get("messages", message_id)?
        .ok_or_else(|| error(ErrorCode::NotFound, "message_not_found"))?;
    let record = crate::msg_send::message_from_record(&initial)?;
    let project = &record.envelope.project_id;
    if project.trim().is_empty() || project.contains(['/', '\\']) {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "message_project_invalid",
        ));
    }
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
        let mut current = store
            .get("messages", message_id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "message_not_found"))?;
        let record = crate::msg_send::message_from_record(&current)?;
        if record.envelope.project_id != *project {
            return Err(error(ErrorCode::Conflict, "message_project_changed"));
        }
        crate::msg_send::check_assignment(store, &current, &record.envelope.to)?;
        if to == DeliveryState::Routed
            && current
                .fields
                .contains_key(super::route_owner::PENDING_SEND)
        {
            return Err(error(ErrorCode::Conflict, "recovery_run_held"));
        }
        wefton_task_rules::msg_state::advance_delivery(
            record.delivery_state,
            to.clone(),
            actor,
            &record.envelope.to,
            outcome,
        )?;
        let changes_route = matches!(to, DeliveryState::Queued | DeliveryState::Routed);
        let changed = wefton_task_rules::msg_state::transition_delivery(
            &JsonValue::Object(current.fields.clone()),
            to.clone(),
            outcome,
            settlement._failures._clock.now(),
        )?;
        let JsonValue::Object(mut fields) = changed else {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "message_transition_invalid",
            ));
        };
        use wefton_contracts::request::Event;
        let mut writes = Vec::new();
        let event = if let Some(run) = route_run {
            // The reservation selected for this claim may be one of several
            // queued runs. Project only the owner of this route.
            current
                .fields
                .insert(ROUTE_RUN_ID.into(), JsonValue::String(run.run_id.into()));
            fields.insert(ROUTE_RUN_ID.into(), JsonValue::String(run.run_id.into()));
            fields.insert(
                super::route_owner::ROUTE_TURN.into(),
                JsonValue::String(run.turn_id.into()),
            );
            writes.push(AuditedChange::Insert {
                collection: super::route_owner::RUNS.into(),
                record: super::route_owner::run_record(run, message_id),
            });
            Some(Event::Started(run.turn_id.into()))
        } else {
            if changes_route {
                fields.remove(ROUTE_RUN_ID);
            }
            match to {
                DeliveryState::Acknowledged => Some(Event::Answered),
                DeliveryState::Expired | DeliveryState::Withdrawn => Some(Event::Unwanted),
                DeliveryState::Routed => Some(Event::Started(format!(
                    "{}:{}",
                    current.id, current.version
                ))),
                DeliveryState::Queued => Some(Event::Released),
                _ => None,
            }
        };
        if let Some(event) = event {
            crate::request::commit_with_worktree(
                store,
                settlement._state.root_store(),
                &lock,
                &current,
                event,
                wefton_state_ports::stall_zero_results::epoch_ms(settlement._failures._clock.now()),
                &mut writes,
            )?;
        }
        if !writes.iter().any(|change|matches!(change,AuditedChange::Replace{collection,..} if collection=="messages")) {
            let mut routed=current;
            routed.fields=fields;
            writes.push(AuditedChange::Replace{collection:"messages".into(),record:routed});
        }
        attempt.write(store.commit_batch(&writes))?;
        let updated = store
            .get("messages", message_id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "message_not_found"))?;
        let result = crate::msg_send::message_from_record(&updated)?;
        lock.release()?;
        Ok(result)
    })
}

pub fn release_route(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    super::route_release::release_route(
        settlement._state.as_ref(),
        message_id,
        actor,
        settlement._failures._clock.now(),
    )
}

pub fn withdraw_message(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
    _reason: &str,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    super::delivery_settlement::settle(
        settlement._state.as_ref(),
        &settlement._failures,
        message_id,
        actor,
        super::delivery_settlement::Operation::Withdraw,
    )
}

pub fn retry_message(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    super::delivery_settlement::settle(
        settlement._state.as_ref(),
        &settlement._failures,
        message_id,
        actor,
        super::delivery_settlement::Operation::Retry,
    )
}

pub fn settle_uncertain_message(
    settlement: &RecoverySettlement,
    message_id: &str,
    actor: &str,
    outcome: &str,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    use super::delivery_settlement::UncertainOutcome;
    let outcome = match outcome {
        "done" => UncertainOutcome::Done,
        "dropped" => UncertainOutcome::Dropped,
        _ => {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "message delivery is unavailable".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("message_outcome_required".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
    };
    super::delivery_settlement::settle_uncertain(
        settlement._state.as_ref(),
        &settlement._failures,
        message_id,
        actor,
        outcome,
    )
}

fn blocker_line(reply: &str) -> Option<&str> {
    use wefton_contracts::directive_lines::{fence_scan_of, normalize_directive_line};
    let scan = fence_scan_of(reply);
    let mut first = None;
    for (line, hidden) in reply.lines().zip(scan.hidden) {
        if hidden || line.trim().is_empty() {
            continue;
        }
        first.get_or_insert(line);
        if !line.contains("TASK_REPORT") {
            continue;
        }
        let directive = normalize_directive_line(line);
        if let Some(rest) = directive.trim_start().strip_prefix("TASK_REPORT")
            && !rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return None;
        }
    }
    first.filter(|line| {
        line.trim_start()
            .strip_prefix("BLOCKER")
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' '))
    })
}

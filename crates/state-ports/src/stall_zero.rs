use crate::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};
use serde::{Serialize, de::DeserializeOwned};
use wefton_contracts::stall_zero::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const DISPATCHES: &str = "stall-dispatches";
pub const REQUESTS: &str = "stall-requests";
pub const ENDS: &str = "stall-ends";
pub const EVENTS: &str = "stall-events";
pub const EVENT_HEAD: &str = "stall-event-head";
pub const WAKE_OBLIGATIONS: &str = "stall-wake-obligations";
pub const RUNNER_HEALTH: &str = "stall-runner-health";
pub const WATCHDOG_HOOK: &str = "stall-watchdog-hook";
pub const PRELAUNCH_REPLAY: &str = "stall-prelaunch-replay";
pub const REPLAY_CHILD: &str = "stall-replay-child";
pub const CONSUMPTION: &str = "stall-consumption";
pub const REVIEW_CLARIFICATIONS: &str = "stall-review-clarifications";

const HEAD: &str = "head";
const RETRIES: usize = 8;

pub fn stall_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: Default::default(),
    }
}

fn invalid(message: &str) -> WeftonError {
    stall_error(ErrorCode::InvalidInput, message)
}

fn conflict(message: &str) -> WeftonError {
    stall_error(ErrorCode::Conflict, message)
}

fn stale() -> WeftonError {
    stall_error(ErrorCode::StaleEpoch, "dispatch generation is stale")
}

pub fn encode<T: Serialize>(id: &str, value: &T) -> Result<InsertRecord, WeftonError> {
    let payload =
        serde_json::to_string(value).map_err(|_| invalid("invalid dispatch history record"))?;
    Ok(InsertRecord {
        id: id.into(),
        fields: [("payload".into(), JsonValue::String(payload))].into(),
    })
}

pub fn decode<T: DeserializeOwned>(row: &StoredRecord) -> Result<T, WeftonError> {
    if let Some(JsonValue::String(payload)) = row.fields.get("payload")
        && let Ok(value) = serde_json::from_str(payload)
    {
        return Ok(value);
    }
    Err(stall_error(
        ErrorCode::IntegrityFailure,
        "invalid stored dispatch history record",
    ))
}

pub fn insert<T: Serialize>(
    collection: &str,
    id: &str,
    value: &T,
) -> Result<AuditedChange, WeftonError> {
    Ok(AuditedChange::Insert {
        collection: collection.into(),
        record: encode(id, value)?,
    })
}

pub fn replace<T: Serialize>(
    collection: &str,
    row: &StoredRecord,
    value: &T,
) -> Result<AuditedChange, WeftonError> {
    Ok(AuditedChange::Replace {
        collection: collection.into(),
        record: StoredRecord {
            id: row.id.clone(),
            version: row.version,
            fields: encode(&row.id, value)?.fields,
        },
    })
}

pub fn read<T: DeserializeOwned>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
) -> Result<Option<T>, WeftonError> {
    store.get(collection, id)?.as_ref().map(decode).transpose()
}

fn request_key(requester: &str, request_id: &str) -> String {
    format!("{}:{requester}{request_id}", requester.len())
}

#[derive(Debug, Default)]
pub struct FinishChanges {
    pub writes: Vec<AuditedChange>,
    pub child: Option<DispatchV1>,
    pub audience_owner: bool,
}

pub trait DispatchFinalizer: Send + Sync {
    fn finish(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        evidence: TurnEndEvidenceV1,
        changes: FinishChanges,
    ) -> Result<TurnEndV1, WeftonError>;
}

pub struct DispatchLedger<'a> {
    store: &'a dyn StorePort,
    project: &'a str,
}

impl<'a> DispatchLedger<'a> {
    pub fn new(store: &'a dyn StorePort, project: &'a str) -> Self {
        Self { store, project }
    }

    fn check_project(&self, project: &str) -> Result<(), WeftonError> {
        if !project.is_empty() && self.project == project {
            Ok(())
        } else {
            Err(invalid("dispatch history record has the wrong project"))
        }
    }

    fn reservation(&self, dispatch: &DispatchV1) -> Result<[AuditedChange; 2], WeftonError> {
        self.check_project(&dispatch.project)?;
        if dispatch.dispatch_id.is_empty()
            || dispatch.request_id.is_empty()
            || dispatch.requester.is_empty()
            || dispatch.intent_digest.is_empty()
            || !matches!(
                dispatch.phase,
                DispatchPhase::Reserved | DispatchPhase::Queued
            )
            || dispatch.admit_by <= dispatch.created_at
            || dispatch.admit_by - dispatch.created_at > ADMISSION_MAX_MS
        {
            return Err(invalid("invalid dispatch reservation"));
        }
        let request = request_key(&dispatch.requester, &dispatch.request_id);
        let snapshot = LivenessSnapshotV1 {
            dispatch: dispatch.clone(),
            resolved: None,
            source: None,
            started_at: None,
            last_progress: None,
            lease_until: None,
            staged_timeout: None,
            continuation_id: None,
        };
        Ok([
            insert(REQUESTS, &request, &dispatch.dispatch_id)?,
            insert(DISPATCHES, &dispatch.dispatch_id, &snapshot)?,
        ])
    }

    pub fn reserve(
        &self,
        dispatch: DispatchV1,
        writes: Vec<AuditedChange>,
    ) -> Result<DispatchV1, WeftonError> {
        guard_side_effects(&writes)?;
        let mut batch = writes;
        batch.extend(self.reservation(&dispatch)?);
        match self.store.commit_batch(&batch) {
            Ok(_) => Ok(dispatch),
            Err(error) if error.code == ErrorCode::Conflict => {
                let selector = DispatchSelector::RequestId(dispatch.request_id.clone());
                let Some(existing) = self.lookup(&dispatch.requester, &selector)? else {
                    return Err(error);
                };
                if same_intent(&existing, &dispatch) {
                    Ok(existing)
                } else {
                    Err(conflict(
                        "request ID already binds different dispatch intent",
                    ))
                }
            }
            Err(error) => Err(error),
        }
    }

    pub fn lookup(
        &self,
        requester: &str,
        selector: &DispatchSelector,
    ) -> Result<Option<DispatchV1>, WeftonError> {
        let id = match selector {
            DispatchSelector::Dispatch(id) => id.clone(),
            DispatchSelector::RequestId(id) => {
                let Some(id) = read(self.store, REQUESTS, &request_key(requester, id))? else {
                    return Ok(None);
                };
                id
            }
        };
        Ok(self
            .read_liveness_snapshot(&id)?
            .map(|snapshot| snapshot.dispatch)
            .filter(|dispatch| dispatch.requester == requester))
    }

    pub fn read_liveness_snapshot(
        &self,
        dispatch_id: &str,
    ) -> Result<Option<LivenessSnapshotV1>, WeftonError> {
        self.load(dispatch_id)
            .map(|value| value.map(|(_, snapshot)| snapshot))
    }

    fn load(
        &self,
        dispatch_id: &str,
    ) -> Result<Option<(StoredRecord, LivenessSnapshotV1)>, WeftonError> {
        let Some(row) = self.store.get(DISPATCHES, dispatch_id)? else {
            return Ok(None);
        };
        let snapshot = dispatch_snapshot(&row, self.project, dispatch_id)?;
        Ok(Some((row, snapshot)))
    }

    fn active(
        &self,
        id: &str,
        expected_generation: u64,
    ) -> Result<(StoredRecord, LivenessSnapshotV1), WeftonError> {
        let (row, snapshot) = self
            .load(id)?
            .ok_or_else(|| stall_error(ErrorCode::NotFound, "dispatch not found"))?;
        if snapshot.dispatch.generation != expected_generation
            || snapshot.dispatch.phase == DispatchPhase::Ended
        {
            return Err(stale());
        }
        Ok((row, snapshot))
    }

    pub fn bind_resolved(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        resolved: ResolvedDispatchV1,
        run_id: &str,
    ) -> Result<LivenessSnapshotV1, WeftonError> {
        if resolved.agent_id.is_empty() || run_id.is_empty() {
            return Err(invalid("invalid resolved dispatch binding"));
        }
        let (row, mut snapshot) = self.active(dispatch_id, expected_generation)?;
        let dispatch = &mut snapshot.dispatch;
        if let Some(existing) = snapshot.resolved.as_ref() {
            return if *existing == resolved && dispatch.run_id.as_deref() == Some(run_id) {
                Ok(snapshot)
            } else {
                Err(conflict("resolved dispatch already bound"))
            };
        }
        if dispatch.phase != DispatchPhase::Reserved
            || dispatch.run_id.as_deref().is_some_and(|id| id != run_id)
            || dispatch
                .task_id
                .as_ref()
                .is_some_and(|id| Some(id) != resolved.task_id.as_ref())
        {
            return Err(conflict("dispatch is not available for resolved binding"));
        }
        dispatch.run_id = Some(run_id.into());
        snapshot.resolved = Some(resolved);
        self.store
            .commit_batch(&[replace(DISPATCHES, &row, &snapshot)?])?;
        Ok(snapshot)
    }

    pub fn compare_and_swap(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        update: &mut dyn FnMut(&mut LivenessSnapshotV1) -> Result<(), WeftonError>,
        writes: Vec<AuditedChange>,
    ) -> Result<LivenessSnapshotV1, WeftonError> {
        guard_side_effects(&writes)?;
        let (row, original) = self.active(dispatch_id, expected_generation)?;
        let mut next = original.clone();
        update(&mut next)?;
        if !same_intent(&original.dispatch, &next.dispatch)
            || next.resolved != original.resolved
            || next.dispatch.dispatch_id != original.dispatch.dispatch_id
            || next.dispatch.request_id != original.dispatch.request_id
            || next.dispatch.created_at != original.dispatch.created_at
            || next.dispatch.admit_by != original.dispatch.admit_by
            || next.dispatch.phase == DispatchPhase::Ended
            || next.dispatch.generation < expected_generation
            || next.dispatch.generation > expected_generation.saturating_add(1)
            || (original.dispatch.message_id.is_some()
                && next.dispatch.message_id != original.dispatch.message_id)
            || (original.dispatch.run_id.is_some()
                && next.dispatch.run_id != original.dispatch.run_id)
            || (original.source.is_some() && next.source != original.source)
            || (original.started_at.is_some() && next.started_at != original.started_at)
            || (phase_rank(&next.dispatch.phase) < phase_rank(&original.dispatch.phase)
                && next.dispatch.generation == expected_generation)
            || next.staged_timeout != original.staged_timeout
            || next.last_progress != original.last_progress
            || next.continuation_id != original.continuation_id
        {
            return Err(invalid("invalid dispatch CAS update"));
        }
        let mut batch = writes;
        batch.push(replace(DISPATCHES, &row, &next)?);
        self.store.commit_batch(&batch)?;
        Ok(next)
    }

    pub fn record_progress(&self, progress: ProgressV1) -> Result<bool, WeftonError> {
        let (row, mut snapshot) = self.active(&progress.dispatch_id, progress.generation)?;
        if snapshot.dispatch.phase != DispatchPhase::Running
            || snapshot.staged_timeout.is_some()
            || snapshot
                .started_at
                .is_none_or(|start| start > progress.observed_at)
        {
            return Err(stale());
        }
        if snapshot.last_progress.as_ref().is_some_and(|prior| {
            prior.generation == progress.generation
                && (prior.source_seq >= progress.source_seq
                    || prior.observed_at > progress.observed_at)
        }) {
            return Ok(false);
        }
        snapshot.last_progress = Some(progress);
        self.store
            .commit_batch(&[replace(DISPATCHES, &row, &snapshot)?])?;
        Ok(true)
    }

    pub fn stage_timeout(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        evidence: TurnEndEvidenceV1,
    ) -> Result<TurnEndEvidenceV1, WeftonError> {
        if evidence.class != EndClass::TimedOut {
            return Err(invalid("only a timeout may be staged"));
        }
        validate_end(&evidence)?;
        let (row, mut snapshot) = self.active(dispatch_id, expected_generation)?;
        if let Some(prior) = snapshot.staged_timeout {
            return Ok(prior);
        }
        snapshot.staged_timeout = Some(evidence.clone());
        self.store
            .commit_batch(&[replace(DISPATCHES, &row, &snapshot)?])?;
        Ok(evidence)
    }

    pub fn end(&self, dispatch_id: &str) -> Result<Option<TurnEndV1>, WeftonError> {
        let end: Option<TurnEndV1> = read(self.store, ENDS, dispatch_id)?;
        if let Some(end) = &end {
            if end.dispatch_id != dispatch_id {
                return Err(stall_error(
                    ErrorCode::IntegrityFailure,
                    "turn end identity mismatch",
                ));
            }
            self.check_project(&end.project)?;
        }
        Ok(end)
    }

    pub fn event_head(&self) -> Result<u64, WeftonError> {
        Ok(read(self.store, EVENT_HEAD, HEAD)?.unwrap_or(0))
    }

    pub fn read_events(
        &self,
        after: u64,
        through: u64,
        principal: &str,
        owner_authorized: bool,
    ) -> Result<Vec<ProjectEventV1>, WeftonError> {
        let mut events = Vec::new();
        for row in self.store.list(EVENTS, &|_| true)? {
            let event: ProjectEventV1 = decode(&row)?;
            self.check_project(&event.project)?;
            if event.project_seq > after
                && event.project_seq <= through
                && (event
                    .audience
                    .principals
                    .iter()
                    .any(|item| item == principal)
                    || (event.audience.owner && owner_authorized))
            {
                events.push(event);
            }
        }
        events.sort_unstable_by_key(|event| event.project_seq);
        Ok(events)
    }

    pub fn append_event(
        &self,
        mut event: ProjectEventV1,
        writes: &[AuditedChange],
    ) -> Result<ProjectEventV1, WeftonError> {
        self.check_project(&event.project)?;
        guard_side_effects(writes)?;
        if event.event_id.is_empty()
            || event.event_id.starts_with("turn-end:")
            || event.kind == ProjectEventKind::TurnEnd
        {
            return Err(invalid("invalid project event"));
        }
        for _ in 0..RETRIES {
            if let Some(existing) = read::<ProjectEventV1>(self.store, EVENTS, &event.event_id)? {
                event.project_seq = existing.project_seq;
                event.schema_version = SCHEMA_VERSION;
                return if existing == event {
                    Ok(existing)
                } else {
                    Err(conflict("event ID already binds different evidence"))
                };
            }
            let (seq, head) = self.next_sequence()?;
            event.project_seq = seq;
            event.schema_version = SCHEMA_VERSION;
            let mut batch = writes.to_vec();
            batch.extend([head, insert(EVENTS, &event.event_id, &event)?]);
            match self.store.commit_batch(&batch) {
                Ok(_) => return Ok(event),
                Err(error) if error.code == ErrorCode::Conflict => {
                    if self.event_head()? < seq
                        && self.store.get(EVENTS, &event.event_id)?.is_none()
                    {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(conflict("project event sequence contended"))
    }

    fn next_sequence(&self) -> Result<(u64, AuditedChange), WeftonError> {
        let head = self.store.get(EVENT_HEAD, HEAD)?;
        let seq = head
            .as_ref()
            .map(decode::<u64>)
            .transpose()?
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| stall_error(ErrorCode::LimitExceeded, "event sequence exhausted"))?;
        let change = match head {
            Some(row) => replace(EVENT_HEAD, &row, &seq)?,
            None => insert(EVENT_HEAD, HEAD, &seq)?,
        };
        Ok((seq, change))
    }
}

impl DispatchFinalizer for DispatchLedger<'_> {
    fn finish(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        evidence: TurnEndEvidenceV1,
        changes: FinishChanges,
    ) -> Result<TurnEndV1, WeftonError> {
        self.finish_or_prepare(dispatch_id, expected_generation, evidence, changes, None)
    }
}

impl DispatchLedger<'_> {
    /// Include the normal terminal event and sequence CAS in an enclosing
    /// audited transaction. An existing terminal event needs no new writes.
    pub fn prepare_end(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        evidence: TurnEndEvidenceV1,
    ) -> Result<Vec<AuditedChange>, WeftonError> {
        let mut batch = Vec::new();
        self.finish_or_prepare(
            dispatch_id,
            expected_generation,
            evidence,
            FinishChanges::default(),
            Some(&mut batch),
        )?;
        Ok(batch)
    }

    fn finish_or_prepare(
        &self,
        dispatch_id: &str,
        expected_generation: u64,
        evidence: TurnEndEvidenceV1,
        changes: FinishChanges,
        prepared: Option<&mut Vec<AuditedChange>>,
    ) -> Result<TurnEndV1, WeftonError> {
        guard_side_effects(&changes.writes)?;
        for _ in 0..RETRIES {
            if let Some(end) = self.end(dispatch_id)? {
                return Ok(end);
            }
            let (row, mut snapshot) = match self.active(dispatch_id, expected_generation) {
                Err(error) if error.code == ErrorCode::StaleEpoch => {
                    return self.end(dispatch_id)?.ok_or(error);
                }
                result => result?,
            };
            let terminal = match &snapshot.staged_timeout {
                Some(staged)
                    if evidence.class == EndClass::TimedOut && evidence.reason == staged.reason =>
                {
                    let mut staged = staged.clone();
                    staged.cleanup =
                        Some(evidence.cleanup.unwrap_or(CleanupV1::CleanupUnconfirmed));
                    staged
                }
                Some(_) => return Err(conflict("staged timeout owns terminal settlement")),
                None => evidence.clone(),
            };
            validate_end(&terminal)?;
            if let Some(child) = &changes.child
                && child.origin == DispatchOrigin::Continuation
            {
                let parent = &mut snapshot.dispatch;
                let receipt = self
                    .store
                    .get(PRELAUNCH_REPLAY, dispatch_id)?
                    .ok_or_else(stale)?;
                let proof: PrelaunchReplayV1 = decode(&receipt)?;
                if parent.parent_id.is_some()
                    || parent.origin == DispatchOrigin::Continuation
                    || snapshot.continuation_id.is_some()
                    || terminal.reason != "timeout_stall"
                    || terminal.class != EndClass::TimedOut
                    || terminal.cleanup != Some(CleanupV1::VerifiedStopped)
                    || parent.grant_requirement.is_some()
                    || child.grant_requirement.is_some()
                    || child.dispatch_id == parent.dispatch_id
                    || child.run_id.is_none()
                    || child.run_id == parent.run_id
                    || child.project != parent.project
                    || child.requester != parent.requester
                    || child.message_id != parent.message_id
                    || child.task_id != parent.task_id
                    || child.model != proof.model
                    || child.effort != proof.effort
                    || proof.dispatch_id != dispatch_id
                    || proof.project != parent.project
                    || proof.generation != expected_generation
                    || parent.message_id.as_deref() != Some(&proof.message_id)
                    || !changes.writes.iter().any(|change| matches!(change,
                        AuditedChange::Delete { collection, id, version }
                        if collection == PRELAUNCH_REPLAY && id == dispatch_id && *version == receipt.version))
                {
                    return Err(invalid("unsafe continuation binding"));
                }
                parent.generation = parent.generation.checked_add(1).ok_or_else(|| {
                    stall_error(ErrorCode::LimitExceeded, "dispatch generation exhausted")
                })?;
            }
            let (project_seq, head) = self.next_sequence()?;
            let dispatch = &mut snapshot.dispatch;
            dispatch.phase = DispatchPhase::Ended;
            let event_id = format!("turn-end:{dispatch_id}");
            let end = TurnEndV1 {
                event_id: event_id.clone(),
                project_seq,
                schema_version: SCHEMA_VERSION,
                project: self.project.into(),
                dispatch_id: dispatch_id.into(),
                requester: dispatch.requester.clone(),
                request_id: dispatch.request_id.clone(),
                message_id: dispatch.message_id.clone(),
                run_id: dispatch.run_id.clone(),
                task_id: snapshot
                    .resolved
                    .as_ref()
                    .and_then(|resolved| resolved.task_id.clone())
                    .or_else(|| dispatch.task_id.clone()),
                evidence: terminal,
            };
            let event = ProjectEventV1 {
                event_id,
                project_seq,
                schema_version: SCHEMA_VERSION,
                project: self.project.into(),
                observed_at: end.evidence.observed_at,
                kind: ProjectEventKind::TurnEnd,
                audience: EventAudienceV1 {
                    principals: vec![end.requester.clone()],
                    owner: changes.audience_owner,
                },
                dispatch_id: Some(dispatch_id.into()),
                result_id: end.evidence.result_ref.clone(),
                prompt_ref: None,
            };
            let mut batch = changes.writes.clone();
            if let Some(child) = &changes.child {
                if child.parent_id.as_deref() != Some(dispatch_id) {
                    return Err(invalid("child must bind the settled parent"));
                }
                if child.origin == DispatchOrigin::Continuation {
                    snapshot.continuation_id = Some(child.dispatch_id.clone());
                }
                batch.extend(self.reservation(child)?);
            }
            batch.extend([
                head,
                replace(DISPATCHES, &row, &snapshot)?,
                insert(ENDS, dispatch_id, &end)?,
                insert(EVENTS, &event.event_id, &event)?,
            ]);
            if let Some(prepared) = prepared {
                *prepared = batch;
                return Ok(end);
            }
            match self.store.commit_batch(&batch) {
                Ok(_) => return Ok(end),
                Err(error) if error.code == ErrorCode::Conflict => {
                    if let Some(end) = self.end(dispatch_id)? {
                        return Ok(end);
                    }
                    if self.event_head()? < project_seq {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(conflict("turn end sequence contended"))
    }
}

fn same_intent(a: &DispatchV1, b: &DispatchV1) -> bool {
    a.project == b.project
        && a.intent_digest == b.intent_digest
        && a.requester == b.requester
        && a.target == b.target
        && a.task_id == b.task_id
        && a.model == b.model
        && a.effort == b.effort
        && a.parent_id == b.parent_id
        && a.origin == b.origin
        && a.grant_requirement == b.grant_requirement
}

fn validate_end(evidence: &TurnEndEvidenceV1) -> Result<(), WeftonError> {
    let valid = evidence.observed_at >= evidence.ended_at
        && !evidence.reason.trim().is_empty()
        && match evidence.class {
            EndClass::Done => evidence.reply_ref.as_ref().is_some_and(|id| !id.is_empty()),
            EndClass::TimedOut => evidence.reason.starts_with("timeout_"),
            EndClass::Blocked => evidence.need.as_ref().is_some_and(|need| {
                [
                    &need.resource_or_decision,
                    &need.scope,
                    &need.authority,
                    &need.next_action,
                ]
                .iter()
                .all(|field| !field.trim().is_empty())
            }),
            EndClass::Failed => true,
        };
    if valid {
        Ok(())
    } else {
        Err(invalid("invalid terminal evidence"))
    }
}

fn phase_rank(phase: &DispatchPhase) -> u8 {
    match phase {
        DispatchPhase::Reserved => 0,
        DispatchPhase::Queued => 1,
        DispatchPhase::Claimed => 2,
        DispatchPhase::Running => 3,
        DispatchPhase::Ended => 4,
    }
}

fn guard_side_effects(writes: &[AuditedChange]) -> Result<(), WeftonError> {
    for write in writes {
        let collection = match write {
            AuditedChange::Insert { collection, .. }
            | AuditedChange::Replace { collection, .. }
            | AuditedChange::Delete { collection, .. } => collection.as_str(),
            AuditedChange::Fence { .. } => return Err(invalid("use dispatch generation CAS")),
        };
        if matches!(
            collection,
            DISPATCHES | REQUESTS | ENDS | EVENTS | EVENT_HEAD
        ) {
            return Err(invalid("dispatch ledger collections are not side effects"));
        }
    }
    Ok(())
}

const WAKE_PROMPT_PREFIX: &str = "stall-event:";

pub const MODEL_RETRY_EPOCH: &str = "modelRetryEpoch";
pub const MODEL_RETIREMENT_HOLD: &str = "modelRetirementHold";
pub const MODEL_RETIREMENT_LIST: &str = "modelRetirementCatalogRevision";
pub const MODEL_REQUEST_HOLD: &str = "modelRequestHold";
pub const RETRY_SEAT_MODEL: &str = "retrySeatModel";

/// The flags supplied for a single turn. A missing field uses the seat setting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelFlags {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl ModelFlags {
    pub fn named(&self) -> bool {
        self.model.is_some() || self.effort.is_some()
    }

    pub fn message_names_choice(fields: &std::collections::BTreeMap<String, JsonValue>) -> bool {
        ["requestedModel", "requestedEffort"]
            .iter()
            .any(|name| matches!(fields.get(*name), Some(JsonValue::String(_))))
    }

    pub fn from_record(record: &StoredRecord) -> Self {
        let field = |name| match record.fields.get(name) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        };
        Self {
            model: field("requestedModel"),
            effort: field("requestedEffort"),
        }
    }

    pub fn write_fields(&self, fields: &mut std::collections::BTreeMap<String, JsonValue>) {
        for (name, value) in [
            ("requestedModel", &self.model),
            ("requestedEffort", &self.effort),
        ] {
            if let Some(value) = value {
                fields.insert(name.into(), JsonValue::String(value.clone()));
            }
        }
    }

    pub fn label(&self) -> String {
        [
            self.model.as_ref().map(|value| format!("--model {value}")),
            self.effort
                .as_ref()
                .map(|value| format!("--effort {value}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
    }
}

/// A retired pin stops the seat. A refusal with no retirement evidence
/// suspends just this request until an explicit model change or resume.
pub fn model_request_hold<'a>(
    agent: &'a StoredRecord,
    message: &'a StoredRecord,
) -> Option<&'a str> {
    if ModelFlags::message_names_choice(&message.fields) {
        return None;
    }
    if let Some(JsonValue::String(reason)) = agent.fields.get(MODEL_RETIREMENT_HOLD) {
        return Some(reason);
    }
    let Some(JsonValue::Object(hold)) = message.fields.get(MODEL_REQUEST_HOLD) else {
        return None;
    };
    let epoch = agent
        .fields
        .get(MODEL_RETRY_EPOCH)
        .unwrap_or(&JsonValue::Null);
    if hold.get("epoch") == Some(epoch)
        && let Some(JsonValue::String(reason)) = hold.get("cause")
    {
        return Some(reason);
    }
    None
}

pub fn stamp_model_repair(agent: &mut StoredRecord, now: std::time::SystemTime) {
    use wefton_foundation::core_error::JsonNumber;
    let epoch_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    agent.fields.insert(
        MODEL_RETRY_EPOCH.into(),
        JsonValue::Object(
            [
                (
                    "version".into(),
                    JsonValue::Number(JsonNumber::Unsigned(agent.version)),
                ),
                (
                    "at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(
                        epoch_ms.min(u128::from(u64::MAX)) as u64
                    )),
                ),
            ]
            .into(),
        ),
    );
}

/// Park a refused request without spending its next admission window.
/// A recorded seat repair (including an authorized follower) can start
/// a fresh window for that request. Grants use their own expiry.
pub fn model_dispatch_admit_by(
    store: &dyn StorePort,
    dispatch: &DispatchV1,
) -> Result<Option<u64>, WeftonError> {
    let deadline = Some(dispatch.admit_by);
    let (request, target) = if let Some(id) = dispatch.message_id.as_deref() {
        let Some(row) = store.get("messages", id)? else {
            return Ok(deadline);
        };
        if row.fields.get("project_id") != Some(&JsonValue::String(dispatch.project.clone())) {
            return Ok(deadline);
        }
        let Some(JsonValue::String(target)) = row.fields.get("to") else {
            return Ok(deadline);
        };
        let target = target.clone();
        (row, target)
    } else if dispatch.origin == DispatchOrigin::WakeObligation
        && let Some(id) = dispatch.dispatch_id.strip_prefix("wake:")
        && let Some(row) = store.get(WAKE_OBLIGATIONS, id)?
    {
        let wake: WakeObligationV1 = decode(&row)?;
        if wake.project != dispatch.project
            || !matches!(wake.state, WakeState::Claimed { dispatch_id, generation } if dispatch_id == dispatch.dispatch_id && generation == dispatch.generation)
        {
            return Ok(deadline);
        }
        let leader = wake.leader.strip_prefix("agent:").unwrap_or(&wake.leader);
        (row, leader.to_owned())
    } else {
        return Ok(deadline);
    };
    if !request.fields.contains_key(MODEL_REQUEST_HOLD)
        && request.fields.get(RETRY_SEAT_MODEL) != Some(&JsonValue::Bool(true))
    {
        return Ok(deadline);
    }
    let Some(agent) = store.get("agents", &target)? else {
        return Ok(deadline);
    };
    Ok(model_admission_window(
        &agent,
        &request,
        dispatch.admit_by,
        dispatch.grant_requirement.is_none(),
    ))
}

pub fn model_admission_window(
    agent: &StoredRecord,
    request: &StoredRecord,
    deadline: u64,
    can_extend: bool,
) -> Option<u64> {
    if model_request_hold(agent, request).is_some() {
        return None;
    }
    if !can_extend
        || (!request.fields.contains_key(MODEL_REQUEST_HOLD)
            && request.fields.get(RETRY_SEAT_MODEL) != Some(&JsonValue::Bool(true)))
    {
        return Some(deadline);
    }
    let Some(JsonValue::Object(repair)) = agent.fields.get(MODEL_RETRY_EPOCH) else {
        return Some(deadline);
    };
    let Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at))) =
        repair.get("at")
    else {
        return Some(deadline);
    };
    Some(deadline.max(at.saturating_add(ADMISSION_MAX_MS)))
}

/// Decode and scope-check a dispatch read from a project transaction.
pub fn dispatch_snapshot(
    row: &StoredRecord,
    project: &str,
    dispatch_id: &str,
) -> Result<LivenessSnapshotV1, WeftonError> {
    let snapshot: LivenessSnapshotV1 = decode(row)?;
    if project.is_empty() || snapshot.dispatch.project != project {
        return Err(invalid("dispatch history record has the wrong project"));
    }
    if snapshot.dispatch.dispatch_id != dispatch_id {
        return Err(stall_error(
            ErrorCode::IntegrityFailure,
            "dispatch identity mismatch",
        ));
    }
    Ok(snapshot)
}

pub fn wake_prompt_key(event_id: &str) -> String {
    format!("{WAKE_PROMPT_PREFIX}{event_id}")
}

pub fn wake_event_id(key: &str) -> Option<&str> {
    key.strip_prefix(WAKE_PROMPT_PREFIX)
}

pub fn claimed_wake(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    event_id: &str,
) -> Result<WakeObligationV1, WeftonError> {
    let not_found = || stall_error(ErrorCode::NotFound, "wake obligation is unavailable");
    let wake: WakeObligationV1 = read(store, WAKE_OBLIGATIONS, event_id)?.ok_or_else(not_found)?;
    let event: ProjectEventV1 = read(store, EVENTS, event_id)?.ok_or_else(not_found)?;
    let WakeState::Claimed {
        dispatch_id,
        generation,
    } = &wake.state
    else {
        return Err(not_found());
    };
    let snapshot = DispatchLedger::new(store, project)
        .read_liveness_snapshot(dispatch_id)?
        .ok_or_else(not_found)?;
    let target = snapshot
        .dispatch
        .target
        .strip_prefix("agent:")
        .unwrap_or(&snapshot.dispatch.target);
    let leader = wake.leader.strip_prefix("agent:").unwrap_or(&wake.leader);
    if wake.project != project
        || event.project != project
        || event.event_id != event_id
        || wake.event_id != event_id
        || leader != agent
        || target != agent
        || snapshot.dispatch.generation != *generation
        || snapshot.dispatch.origin != DispatchOrigin::WakeObligation
        || !matches!(
            snapshot.dispatch.phase,
            DispatchPhase::Claimed | DispatchPhase::Running
        )
        || !matches!(&snapshot.source, Some(TurnSourceV1::Obligation { event_id: id }) if id == event_id)
        || event.prompt_ref.as_ref() != Some(&wake.prompt_ref)
        || event.dispatch_id.as_ref() != Some(&wake.dispatch_id)
        || !event.audience.principals.contains(&wake.leader)
        || !matches!(
            event.kind,
            ProjectEventKind::Stall
                | ProjectEventKind::ConsumptionReminder
                | ProjectEventKind::ReviewClarification
        )
    {
        return Err(not_found());
    }
    Ok(wake)
}

use std::sync::Arc;

use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::{messages::MessageService, models::ModelService};

pub(crate) mod lifecycle;
pub(crate) mod line_diff;
mod record_impl;
mod repair;
pub(crate) mod support;

pub(crate) use support::iso_time;

#[cfg(windows)]
pub use lifecycle::sealed_fail_matches;

#[derive(Debug, Clone, PartialEq)]
pub struct RecordRequest {
    pub task_id: String,
    pub actor: String,
    pub reviewer_agent_id: String,
    pub verdict: wefton_review_rules::review_directives::Verdict,
    pub summary: Option<String>,
    pub artifact: Option<wefton_foundation::core_error::JsonValue>,
    pub request_message_id: Option<String>,
    pub checks: Option<Vec<wefton_review_rules::review_directives::CheckLine>>,
    pub findings: Vec<crate::review::ledger::Finding>,
    pub read_only_review: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordRefusal {
    ReviewerIsAssignee,
    DiversityUnmet,
    RequestMismatch,
    ArtifactMismatch,
    ReviewerNotAssigned,
    RequestStale,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredReview {
    pub id: String,
    pub reviewer_agent_id: String,
    pub verdict: wefton_review_rules::review_directives::Verdict,
    pub summary: Option<String>,
    pub artifact: Option<wefton_foundation::core_error::JsonValue>,
    pub report_revision: u64,
    pub at: std::time::SystemTime,
    pub checks: Vec<wefton_review_rules::review_directives::CheckLine>,
    pub read_only_review: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordOutcome {
    pub task: wefton_foundation::core_error::JsonValue,
    pub warnings: Vec<wefton_review_rules::review_policy::EffortWarning>,
    pub recorded: Option<(
        wefton_foundation::core_error::JsonValue,
        wefton_foundation::core_error::JsonValue,
    )>,
    pub patch_return: crate::review_record::PatchReturnOutcome,
}

#[derive(Clone)]
pub struct ReviewRecorder {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
    delivery: Option<ReviewDelivery>,
    pub(crate) entry_source: &'static str,
    _clock: Option<Arc<dyn ClockPort>>,
}

#[derive(Clone)]
struct ReviewDelivery {
    messages: Arc<dyn MessageService>,
    models: Arc<dyn ModelService>,
    clock: Arc<dyn ClockPort>,
}

impl ReviewRecorder {
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self._clock = Some(clock);
        self
    }

    pub fn with_delivery(
        mut self,
        messages: Arc<dyn MessageService>,
        models: Arc<dyn ModelService>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        self.delivery = Some(ReviewDelivery {
            messages,
            models,
            clock,
        });
        self
    }
}

pub fn review_recorder(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
) -> crate::review_record::ReviewRecorder {
    ReviewRecorder {
        _state,
        _agents,
        _copies,
        delivery: None,
        entry_source: "runner",
        _clock: None,
    }
}

fn with_summary_findings(
    _request: &crate::review_record::RecordRequest,
) -> crate::review_record::RecordRequest {
    let mut owned = _request.clone();
    owned.findings = crate::review::summary_findings::with_summary_findings(
        owned.findings,
        owned.summary.as_deref(),
        &owned.reviewer_agent_id,
    );
    owned
}

pub fn record_review(
    _recorder: &crate::review_record::ReviewRecorder,
    _request: &crate::review_record::RecordRequest,
) -> Result<crate::review_record::RecordOutcome, wefton_foundation::core_error::WeftonError> {
    let owned = with_summary_findings(_request);
    if _recorder.delivery.is_some() {
        lifecycle::record(_recorder, &owned)
    } else {
        record_impl::record(_recorder, &owned)
    }
}

pub fn record_review_under_review_lock_checked(
    _recorder: &crate::review_record::ReviewRecorder,
    _request: &crate::review_record::RecordRequest,
) -> Result<crate::review_record::RecordOutcome, wefton_feature_ports::CheckError> {
    record_review_under_review_lock_counted(_recorder, _request, false, false)
}

pub(crate) fn record_review_under_review_lock_counted(
    _recorder: &crate::review_record::ReviewRecorder,
    _request: &crate::review_record::RecordRequest,
    counted_as_pass: bool,
    stored_part: bool,
) -> Result<crate::review_record::RecordOutcome, wefton_feature_ports::CheckError> {
    // Stored part findings are the signed evidence. Its bounded summary may
    // end mid-row, so parsing it again would invent a different finding.
    let owned = if stored_part {
        _request.clone()
    } else {
        with_summary_findings(_request)
    };
    if _recorder.delivery.is_some() {
        lifecycle::record_under_review_lock_counted(_recorder, &owned, counted_as_pass)
    } else {
        record_impl::record(_recorder, &owned).map_err(Into::into)
    }
}

pub fn record_review_under_review_lock(
    _recorder: &crate::review_record::ReviewRecorder,
    _request: &crate::review_record::RecordRequest,
) -> Result<crate::review_record::RecordOutcome, wefton_foundation::core_error::WeftonError> {
    wefton_feature_ports::CheckError::into_result(record_review_under_review_lock_checked(
        _recorder, _request,
    ))
}

pub fn match_review_request(
    _recorder: &crate::review_record::ReviewRecorder,
    _request: &crate::review_record::RecordRequest,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    if _recorder.delivery.is_some() {
        lifecycle::match_request(_recorder, _request)
    } else {
        record_impl::match_request(_recorder, _request)
    }
}

pub fn route_fail(
    _recorder: &crate::review_record::ReviewRecorder,
    _task_id: &str,
    _review: &crate::review_record::StoredReview,
    _max_rounds: u32,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if _recorder.delivery.is_some() {
        lifecycle::route_fail(_recorder, _task_id, _review, _max_rounds)
    } else {
        record_impl::route(_recorder, _task_id, _review, _max_rounds)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSkip {
    Pass,
    Unchanged,
    ReadOnly,
    NoCopy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchRefusal {
    Bytes,
    Files,
    Lines,
    PathInvalid,
    PathEscape,
    OutOfScope,
    Binary,
    Move,
    NewFile,
    DeletedFile,
    Mode,
    Link,
    BaseMismatch,
    CopyChanged,
    Secret,
    NotAuthor,
    Incomplete,
    UnknownChange,
    DuplicateChange,
    ReasonInvalid,
    ReasonTooLong,
    DecisionConflict,
    HashMismatch,
    PatchUnknown,
    Undecided,
    Windows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchChange {
    pub change_id: String,
    pub path: String,
    pub hunk_header: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnedPatch {
    pub artifact_ref: String,
    pub task_id: String,
    pub author_agent_id: String,
    pub report_revision: u64,
    pub review_id: String,
    pub round: u32,
    pub artifact_id: String,
    pub copy_identity: wefton_state_ports::filesystem::EntryIdentity,
    pub diff_sha256: String,
    pub diff_bytes: Vec<u8>,
    pub changes: Vec<crate::review_record::PatchChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatchReturnOutcome {
    NoDiff(crate::review_record::PatchSkip),
    Returned {
        artifact_ref: String,
        diff_sha256: String,
    },
    Refused(crate::review_record::PatchRefusal),
    Infrastructure(wefton_foundation::core_error::WeftonError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchDecision {
    Accepted { change_id: String },
    Rejected { change_id: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchDecisionRequest {
    pub task_id: String,
    pub actor: String,
    pub artifact_ref: String,
    pub diff_sha256: String,
    pub decisions: Vec<crate::review_record::PatchDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchDecisionRecord {
    pub artifact_ref: String,
    pub diff_sha256: String,
    pub actor: String,
    pub decisions: Vec<crate::review_record::PatchDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchDecisionOutcome {
    Stored(crate::review_record::PatchDecisionRecord),
    Refused(crate::review_record::PatchRefusal),
}

pub fn export_returned_patch(
    _recorder: &crate::review_record::ReviewRecorder,
    _task_id: &str,
    _review: &crate::review_record::StoredReview,
) -> Result<crate::review_record::PatchReturnOutcome, wefton_foundation::core_error::WeftonError> {
    if _review.read_only_review {
        return Ok(PatchReturnOutcome::NoDiff(PatchSkip::ReadOnly));
    }
    let store = if _recorder.delivery.is_some() {
        _recorder
            ._state
            .project_store(crate::review_copy::review_copy_project_id(
                &_recorder._copies,
            ))?
    } else {
        _recorder._state.store()
    };
    let task = store.get(support::TASKS, _task_id)?.ok_or_else(|| {
        support::refuse(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "task not found",
            "task_not_found",
        )
    })?;
    let assigned = support::str_of(&task.fields, "reviewerAgentId");
    let owner = task
        .fields
        .get("reviewCopy")
        .and_then(|value| crate::review_copy::binding::parse_stored_copy(value).ok())
        .map(|copy| copy.reviewer_agent_id);
    if (!assigned.is_empty() && assigned != _review.reviewer_agent_id)
        || owner.as_deref() != Some(_review.reviewer_agent_id.as_str())
    {
        return Ok(PatchReturnOutcome::NoDiff(PatchSkip::NoCopy));
    }
    Ok(repair::preview(
        repair::export(_recorder, &task)?,
        &_review.id,
    ))
}

pub fn returned_patch(
    coordinator: &crate::review_assign::ReviewCoordinator,
    task_id: &str,
    actor: &str,
    artifact_ref: &str,
) -> Result<crate::review_record::ReturnedPatch, wefton_foundation::core_error::WeftonError> {
    if actor.trim().is_empty() {
        return Err(support::refuse(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "an actor is required to read a returned patch",
            "actor_required",
        ));
    }
    let (data, task) = coordinator.patch_task(task_id)?;
    repair::stored_patch(&data, &task, artifact_ref)
}

/// Resolve an unapplied repair only at the worker's prompt boundary.
/// The queue carries the review ID, never a reusable copy of the patch.
pub fn worker_repair(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    worker: &str,
    task_id: &str,
    review_id: &str,
) -> Option<String> {
    use crate::review_assign::lifecycle::{string, task};
    let task = task(state.project_store(project).ok()?, project, task_id).ok()?;
    if string(&task.fields, "assignee") != Some(worker)
        || string(&task.fields, "state") != Some("IN_PROGRESS")
    {
        return None;
    }
    let wefton_foundation::core_error::JsonValue::Array(reviews) = task.fields.get("reviews")?
    else {
        return None;
    };
    if !reviews.iter().any(|row| {
        matches!(row,
        wefton_foundation::core_error::JsonValue::Object(review)
        if string(review, "id") == Some(review_id) && review.contains_key("repairNotApplied")
            && !review.contains_key("repairCommit"))
    }) {
        return None;
    }
    let data = state.filesystem().bound_data_root().ok()?;
    let patch = repair::stored_patch(&data, &task, review_id).ok()?;
    String::from_utf8(patch.diff_bytes).ok()
}

pub fn decide_returned_patch(
    _coordinator: &crate::review_assign::ReviewCoordinator,
    _request: &crate::review_record::PatchDecisionRequest,
) -> Result<crate::review_record::PatchDecisionOutcome, wefton_foundation::core_error::WeftonError>
{
    Err(support::refuse(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "patch return unavailable",
        "patch_return_unavailable",
    ))
}

pub fn returned_patch_for_submission(
    _coordinator: &crate::review_assign::ReviewCoordinator,
    _task_id: &str,
    _actor: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    Err(support::refuse(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "patch return unavailable",
        "patch_return_unavailable",
    ))
}

pub fn patch_max_bytes() -> usize {
    65536
}

/// The task's mod digest names the checked settings; do not copy these limits
/// into another record where they can disagree with the mod.
pub(crate) fn repair_settings(
    state: &dyn wefton_state_ports::store::StatePorts,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<wefton_mods::model::ReviewSettings, wefton_foundation::core_error::WeftonError> {
    let builtin = wefton_mods::builtin::builtin()?;
    let selection = task
        .fields
        .get("mod")
        .and_then(wefton_mods::ModSelection::from_json)
        .ok_or_else(|| {
            support::refuse(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "invalid task mod / 任務記錄的 mod 無效",
                "task_mod_invalid",
            )
        })?;
    if selection.digest == builtin.digest {
        return Ok(builtin.manifest.review);
    }
    let fs = state.filesystem();
    let root = fs.bound_data_root()?;
    let mods = fs.mod_store().ok_or_else(|| {
        support::refuse(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "the task mod store is unavailable / 無法使用任務的 mod 儲存區",
            "mod_store_unavailable",
        )
    })?;
    Ok(wefton_mods::load_installed(mods, &root, &selection.digest)?
        .manifest
        .review)
}

pub fn patch_max_files() -> usize {
    wefton_mods::builtin::builtin()
        .expect("built-in mod")
        .manifest
        .review
        .repair_files as usize
}

pub fn patch_max_changed_lines() -> usize {
    wefton_mods::builtin::builtin()
        .expect("built-in mod")
        .manifest
        .review
        .repair_lines as usize
}

pub fn patch_reason_max_bytes() -> usize {
    256
}

pub fn patch_max_inventory_entries() -> usize {
    4096
}

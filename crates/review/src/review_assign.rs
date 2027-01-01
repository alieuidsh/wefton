use std::collections::BTreeMap;

pub mod changed_files;
pub mod converge;
mod repair_apply;
mod repair_confirm;
pub use repair_apply::RECHECK as REPAIR_RECHECK;
mod eligibility;
pub(crate) mod instruction_files;
pub(crate) mod second_look;
mod takeover;
pub use takeover::recover_takeovers;

pub fn assign_refused_for_current_state(
    store: &dyn wefton_state_ports::store::StorePort,
    _project: &str,
    task: &wefton_state_ports::store::StoredRecord,
) -> bool {
    lifecycle::assign_refused_for_current_state(store, task)
}

fn lock_busy(error: &WeftonError) -> bool {
    lifecycle::string(&error.details, "reason") == Some("lock_timeout")
}
pub(crate) mod lifecycle;
pub use lifecycle::{review_copy_budget, start_retry_seconds};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::held_value_registry;

const FOCUS_JS_UNITS_MAX: usize = 8000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignRequest {
    pub task_id: String,
    pub actor: String,
    pub reviewer_agent_id: String,
    pub focus: Option<String>,
    pub override_diversity: bool,
    pub audit_of: Option<String>,
    /// Refuse, before anything is sent, if another reviewer would be chosen.
    pub exact_reviewer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRequestSent {
    pub to: String,
    pub name: String,
    pub message_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssignOutcome {
    pub task: wefton_foundation::core_error::JsonValue,
    pub review_request: Option<crate::review_assign::ReviewRequestSent>,
    pub warnings: Vec<wefton_review_rules::review_policy::EffortWarning>,

    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignRefusal {
    OverrideHumanOnly,
    NotProjectLeader,
    ReviewerInvalid,
    DiversityUnmet,
    FocusTooLong,
}

fn js_string_units(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn err_with_reason(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_foundation::core_error::wefton_error(code, message, &details, &held_value_registry())
}

/// The host's required-check path, shared by session verdicts, the
/// review command and recovery. Runs after releasing the review lock.
#[derive(Clone)]
pub struct RepairChecks {
    pub host_pid: u32,
    pub run: RepairCheckRunner,
}

pub type RepairCheckRunner =
    std::sync::Arc<dyn Fn(&str, &str) -> Result<(), WeftonError> + Send + Sync>;

#[derive(Clone)]
pub struct ReviewCoordinator {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
    models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    route_tasks: bool,
    repair_checks: Option<RepairChecks>,
    entry_source: &'static str,
    pub(crate) host_env: wefton_contracts::child_env::ChildEnvironment,
    pub(crate) sign_in:
        std::sync::Arc<dyn wefton_execution_ports::runtime_sign_in::RuntimeSignInPort>,
    pub(crate) check_env: Option<std::sync::Arc<dyn crate::check_plan::CheckEnvironmentPort>>,
    #[cfg_attr(not(feature = "test-runtime"), allow(dead_code))]
    loop_sync_hooks: crate::review::loop_sync_hooks::LoopSyncTestHooks,
    #[cfg_attr(not(feature = "test-runtime"), allow(dead_code))]
    auto_part_fault: Option<String>,
}

impl ReviewCoordinator {
    /// A terminal can supply an actor name. Only a bound CLI call carries
    /// the identity of the agent that entered the verdict.
    #[must_use]
    pub fn with_cli_entry(mut self, bound: bool) -> Self {
        self.entry_source = if bound { "agent" } else { "host" };
        self
    }

    /// Keep and tell an error of the specific dispatch wait the runner tried.
    pub fn note_dispatch_retry_failure(
        &self,
        task_id: &str,
        actor: &str,
        plan: &str,
        revision: u64,
        why: &str,
    ) -> Result<(), WeftonError> {
        lifecycle::keep_failed_start_for(self, task_id, actor, None, why, Some((plan, revision)))
    }

    /// Deliver a committed failure if the previous runner stopped before sending it.
    pub fn retell_dispatch_retry_failure(
        &self,
        task_id: &str,
        actor: &str,
        plan: &str,
        revision: u64,
    ) -> Result<(), WeftonError> {
        lifecycle::tell_failed_start(self, task_id, actor, None, revision, Some((plan, revision)))
    }

    pub fn with_check_env(
        mut self,
        check_env: std::sync::Arc<dyn crate::check_plan::CheckEnvironmentPort>,
    ) -> Self {
        self.check_env = Some(check_env);
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_review_with_findings(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
        findings: Vec<crate::review::ledger::Finding>,
    ) -> Result<JsonValue, WeftonError> {
        wefton_feature_ports::CheckError::into_result(self.record_inner(
            false,
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
            findings,
            None,
        ))
    }

    #[cfg(feature = "test-runtime")]
    #[must_use]
    pub fn with_loop_sync_test_hooks(
        mut self,
        hooks: crate::review::loop_sync_hooks::LoopSyncTestHooks,
    ) -> Self {
        self.loop_sync_hooks = hooks;
        self
    }
}

/// Whose repository a git call in `seat` runs for: the seat plus the project
/// record it verifies against, read from the machine-wide projects row; a row that
/// names no repository keeps the old no-record road, plain git in the seat's folder.
// gitrepo-reviewed: seat_repo_for
pub(crate) fn seat_repo_for(
    coordinator: &ReviewCoordinator,
    project: &str,
    seat: &std::path::Path,
) -> wefton_foundation::git_repo::GitRepo {
    let row = coordinator
        .state
        .store()
        .get("projects", project)
        .ok()
        .flatten();
    let repo = row.as_ref().and_then(|row| match row.fields.get("repo") {
        Some(JsonValue::String(repo)) if std::path::Path::new(repo).is_absolute() => {
            Some(std::path::PathBuf::from(repo))
        }
        _ => None,
    });
    let verified = row
        .as_ref()
        .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
    match repo {
        Some(repo) => {
            let whose =
                wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(seat, verified, &repo);
            match row.as_ref() {
                Some(row) => wefton_messages::task_lifecycle::with_project_repair(
                    whose,
                    coordinator.state.store(),
                    row,
                    &repo,
                ),
                None => whose,
            }
        }
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    }
}

/// True when the recorded task carries a verified restack scope bound to
/// its current tip, so the verdict settles only the restack delta.
pub(crate) fn scoped_restack_verdict(fields: &BTreeMap<String, JsonValue>) -> bool {
    wefton_contracts::review_wait::scoped_restack_verdict(fields)
}

/// True when the task holds a reported join bound to its current tip. A
/// join row keeps three ids and no scope; its review scope is derived
/// from them whenever it is needed.
pub(crate) fn join_scoped(fields: &BTreeMap<String, JsonValue>) -> bool {
    matches!(fields.get("restack"), Some(JsonValue::Object(restack))
        if lifecycle::string(restack, "kind") == Some("join")
            && lifecycle::string(restack, "state") == Some("reported")
            && lifecycle::string(restack, "joinTip").is_some_and(|joined| Some(joined) == lifecycle::string(fields, "tip")))
}

/// True when the task still waits for this verdict's rework: the verdict
/// decided the current outstanding rework and the task has not moved on
/// since. A replay may send or reach the loop only while this holds; a
/// verdict whose rework was reported, handed over, or promoted is settled
/// and its replay writes nothing. Scoped and resolution verdicts never set
/// `lastReworkReviewId`, and a newer FAIL already replaced an older one, so
/// neither waits. A limited FAIL leaves the task REPORTED; its leader
/// notice is still owed while the limit flag stands.
pub(crate) fn task_awaits_rework(fields: &BTreeMap<String, JsonValue>, review_id: &str) -> bool {
    if review_id.is_empty() {
        return false;
    }
    if lifecycle::string(fields, "lastReworkReviewId") != Some(review_id) {
        return false;
    }
    match lifecycle::string(fields, "state") {
        Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED") => false,
        Some("IN_PROGRESS") => true,
        _ => fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true)),
    }
}

/// Whether the fix loop still has to take in a verdict that an earlier
/// version left half recorded: a FAIL while the task waits for exactly this
/// rework; a PASS while it is the newest of its report, the task is open, and
/// the seat that held it then still does.
fn half_recorded_still_wanted(
    task: &BTreeMap<String, JsonValue>,
    half: &crate::review::loop_sync::HalfRecorded,
) -> bool {
    if half.verdict == wefton_review_rules::review_directives::Verdict::Fail {
        return task_awaits_rework(task, &half.review_id);
    }
    lifecycle::string(task, "reviewRequestMessageId") == Some(half.request.as_str())
        && lifecycle::unsigned(task, "reportRevision") == half.report_revision
        && !matches!(
            lifecycle::string(task, "state"),
            Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED")
        )
        && half.held.as_ref().is_none_or(|(seat, epoch)| {
            lifecycle::string(task, "assignee") == Some(seat.as_str())
                && lifecycle::unsigned(task, "ownerEpoch").unwrap_or(0) == *epoch
        })
}

/// The round decided for this verdict when it was recorded: exactly what was
/// decided then, never counted anew. Settle stores the decided global and
/// base next to `lastReworkReviewId`; a replay resends from them, so a reset
/// that moved only the task round (or a loop base the old cycle kept) cannot
/// skew the resent round. Rows written before the decision was stored restart
/// the loop at the record entry, so a replay that waits for a rework always
/// finds one; any verdict that is no longer the task's outstanding rework
/// gets `None`.
pub(crate) fn decided_rework_round(
    fields: &BTreeMap<String, JsonValue>,
    review_id: &str,
    max_rounds: u32,
) -> Option<crate::review::rework_round::ReworkRound> {
    if review_id.is_empty() || lifecycle::string(fields, "lastReworkReviewId") != Some(review_id) {
        return None;
    }
    let global = u32::try_from(lifecycle::unsigned(fields, "lastReworkRound")?).ok()?;
    let base = u32::try_from(lifecycle::unsigned(fields, "lastReworkBase")?).ok()?;
    // Limitedness comes from the flag, set with the decision: a limited
    // round carries the stored round, so the numbers alone cannot say it.
    let limited = fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true));
    Some(
        crate::review::rework_round::ReworkRound::at_decided(global, base, max_rounds, limited)
            .with_cause(review_id),
    )
}

/// Consecutive busy deferrals of review recovery, one row per task a round
/// had to put off. The id is the task; whether its work is still pending
/// is worked out from the live rows each time, never copied here.
const RECOVERY_DEFERRALS: &str = "review-recovery-deferrals";
/// After this many deferrals in a row the task is named once in status.
const RECOVERY_DEFERRALS_NAMED_AFTER: u64 = 10;
const DEFERRAL_HALF_RECORDED: &str = "half-recorded";
const DEFERRAL_PART_JOIN: &str = "part-join";

/// A recovery put off ten times in a row whose work is still pending:
/// what `runner status` names, once each, until it finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedRecovery {
    pub task_id: String,
    pub kind: String,
    pub attempts: u64,
}

/// A task whose split-review join (or export-reask notice) still needs
/// recovery. ONE function: the recovery scan and the status check share it.
pub(crate) fn part_join_recovery_pending(
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
) -> bool {
    if lifecycle::string(&row.fields, "projectId") != Some(project)
        || lifecycle::string(&row.fields, "state") != Some("REPORTED")
        || (row.fields.contains_key("reviewPartsSuperseded")
            && row.fields.get("reviewPartsSuperseded") == row.fields.get("reportRevision"))
        || matches!(row.fields.get("reviews"), Some(JsonValue::Array(reviews)) if reviews.iter().any(|r| matches!(r, JsonValue::Object(f) if f.get("partEvidence") == row.fields.get("reviewPartVerdicts"))))
    {
        return false;
    }
    let Some(state) = crate::review::parts::parts_state(&row.fields) else {
        return false;
    };
    let waiting = matches!(row.fields.get("reviewExportReask"), Some(JsonValue::Object(entries)) if !entries.is_empty());
    let missing = matches!(row.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(entries)) if entries.iter().any(|(part, entry)| !crate::review::parts::export_reask(&row.fields, part) && matches!(entry, JsonValue::Object(f) if !f.contains_key("repairEvidence"))));
    waiting
        || (!state.verdicts.is_empty()
            && (missing || crate::review::parts::pending_parts(&state).is_empty()))
}

/// What names one episode of pending recovery work: a new marker starts
/// the deferral count over. `None` when the task needs no recovery now.
fn recovery_marker(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    kind: &str,
) -> Result<Option<String>, WeftonError> {
    if kind == DEFERRAL_HALF_RECORDED {
        return crate::review::loop_sync::half_recorded_marker(store, task_id);
    }
    let Some(row) = store.get("tasks", task_id)? else {
        return Ok(None);
    };
    if !part_join_recovery_pending(project, &row) {
        return Ok(None);
    }
    Ok(Some(
        lifecycle::unsigned(&row.fields, "reportRevision")
            .unwrap_or(1)
            .to_string(),
    ))
}

fn deferral_write_lost(error: &WeftonError) -> bool {
    // Another round won the row, or the row is already gone: the count
    // continues (or is moot) next round. Only busy defers bookkeeping.
    lock_busy(error) || error.code == ErrorCode::Conflict || error.code == ErrorCode::NotFound
}

/// What one attempt to count a deferral in the database found.
enum DeferralSave {
    /// The database counted (or the count was moot); `became_blocked`
    /// only the round the task becomes blocked, so it is named once.
    Saved { became_blocked: bool },
    /// A busy lock lost the write; the caller keeps the count beside
    /// the database instead. `stored_attempts` is the same-episode
    /// count the database already holds, or 0 when even the read was
    /// lost; `marker` is `None` only then.
    Lost {
        marker: Option<String>,
        stored_attempts: u64,
    },
}

/// Count one more consecutive busy deferral of a task's recovery. True
/// only the round the task becomes blocked, so it is named exactly once.
/// The task guards are released before this runs; only the bookkeeping
/// is tried again, never an outside effect. A busy database can never
/// hide the count: what the database loses is kept in the process-local
/// ledger beside it (see `UnstoredDeferral`), and the tenth consecutive
/// deferral is still reported by the round itself. Any other error
/// still surfaces.
fn note_recovery_deferral(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    kind: &str,
) -> Result<bool, WeftonError> {
    match wefton_state_ports::store::without_lock_wait(|| {
        note_recovery_deferral_inner(store, project, task_id, kind)
    }) {
        Ok(DeferralSave::Saved { became_blocked }) => Ok(became_blocked),
        Ok(DeferralSave::Lost {
            marker,
            stored_attempts,
        }) => {
            let Some(marker) = marker else {
                // Even the live marker could not be read; without an
                // episode nothing can be counted against. Reads fail
                // only under a full exclusive lock; a busy writer still
                // answers reads, which is the case this cures.
                return Ok(false);
            };
            let lost = store.note_unstored_recovery_deferral(task_id, kind, &marker)?;
            let before = stored_attempts.saturating_add(lost.saturating_sub(1));
            let after = stored_attempts.saturating_add(lost);
            Ok(before < RECOVERY_DEFERRALS_NAMED_AFTER && after >= RECOVERY_DEFERRALS_NAMED_AFTER)
        }
        Err(error) => Err(error),
    }
}

fn note_recovery_deferral_inner(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    kind: &str,
) -> Result<DeferralSave, WeftonError> {
    // A round that lost a write to a concurrent round tries again from
    // fresh reads; the live marker is read again on each try, so a task
    // that finished meanwhile is forgotten instead of counted.
    for _ in 0..3 {
        match note_recovery_deferral_once(store, project, task_id, kind)? {
            DeferralOnce::Done(saved) => return Ok(saved),
            // Another round counted meanwhile; the next try reads its
            // count from fresh reads.
            DeferralOnce::RaceLost => continue,
        }
    }
    let marker = match recovery_marker(store, project, task_id, kind) {
        Ok(marker) => marker,
        Err(error) if deferral_write_lost(&error) => {
            return Ok(DeferralSave::Lost {
                marker: None,
                stored_attempts: 0,
            });
        }
        Err(error) => return Err(error),
    };
    // The winner's count stands; read it fresh so the report below fires
    // exactly when the combined count crosses the threshold.
    let stored_attempts = match &marker {
        Some(marker) => stored_same_marker_attempts(store, task_id, marker)?,
        None => 0,
    };
    Ok(DeferralSave::Lost {
        marker,
        stored_attempts,
    })
}

/// One counting attempt: either a final answer or a lost race to retry.
enum DeferralOnce {
    Done(DeferralSave),
    RaceLost,
}

fn note_recovery_deferral_once(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    kind: &str,
) -> Result<DeferralOnce, WeftonError> {
    use DeferralOnce::Done;
    let marker = match recovery_marker(store, project, task_id, kind) {
        Ok(marker) => marker,
        Err(error) if deferral_write_lost(&error) => {
            return Ok(Done(DeferralSave::Lost {
                marker: None,
                stored_attempts: 0,
            }));
        }
        Err(error) => return Err(error),
    };
    let Some(marker) = marker else {
        clear_recovery_deferral(store, task_id)?;
        return Ok(Done(DeferralSave::Saved {
            became_blocked: false,
        }));
    };
    let row = match store.get(RECOVERY_DEFERRALS, task_id) {
        Ok(row) => row,
        Err(error) if deferral_write_lost(&error) => {
            return Ok(Done(DeferralSave::Lost {
                marker: Some(marker),
                stored_attempts: 0,
            }));
        }
        Err(error) => return Err(error),
    };
    let (stored_attempts, was_blocked) = match row.as_ref() {
        Some(row) if lifecycle::string(&row.fields, "marker") == Some(marker.as_str()) => (
            lifecycle::unsigned(&row.fields, "attempts").unwrap_or(0),
            row.fields.get("blocked") == Some(&JsonValue::Bool(true)),
        ),
        _ => (0, false),
    };
    // Fold same-episode deferrals the database lost before back into the
    // stored count, so the count never drops when the database frees up;
    // a stale episode's leftovers are forgotten instead of counted. The
    // ledger entry is cleared only after the stored write succeeds, so a
    // lost write never drops the folded count.
    let mut folded = 0u64;
    let mut ledgered = false;
    for entry in store.unstored_recovery_deferrals()? {
        if entry.task_id == task_id {
            ledgered = true;
            if entry.marker == marker {
                folded = entry.lost;
            }
            break;
        }
    }
    let before = stored_attempts.saturating_add(folded);
    let attempts = before.saturating_add(1);
    let blocked = attempts >= RECOVERY_DEFERRALS_NAMED_AFTER;
    let mut fields = BTreeMap::from([
        ("kind".to_string(), JsonValue::String(kind.to_string())),
        ("marker".to_string(), JsonValue::String(marker.clone())),
        (
            "attempts".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                attempts,
            )),
        ),
    ]);
    if blocked {
        fields.insert("blocked".into(), JsonValue::Bool(true));
    }
    let mut wrote = false;
    let write = match row {
        Some(row) => store
            .update(RECOVERY_DEFERRALS, task_id, None, &mut |current| {
                if current.version != row.version {
                    // Another round counted meanwhile; its count stands.
                    return Ok(None);
                }
                current.fields.clone_from(&fields);
                wrote = true;
                Ok(None)
            })
            .map(|_| ()),
        None => store
            .insert(
                RECOVERY_DEFERRALS,
                &wefton_state_ports::store::InsertRecord {
                    id: task_id.into(),
                    fields,
                },
            )
            .map(|_| {
                wrote = true;
            }),
    };
    match write {
        Ok(()) if wrote => {
            if ledgered {
                store.clear_unstored_recovery_deferral(task_id)?;
            }
            Ok(Done(DeferralSave::Saved {
                became_blocked: blocked && !was_blocked && before < RECOVERY_DEFERRALS_NAMED_AFTER,
            }))
        }
        Ok(()) => Ok(DeferralOnce::RaceLost),
        Err(error) if lock_busy(&error) => Ok(Done(DeferralSave::Lost {
            marker: Some(marker),
            stored_attempts,
        })),
        Err(error) if error.code == ErrorCode::Conflict => Ok(DeferralOnce::RaceLost),
        Err(error) if error.code == ErrorCode::NotFound => {
            // The row is gone: the recovery finished and was forgotten
            // concurrently, so this deferral is moot.
            if ledgered {
                store.clear_unstored_recovery_deferral(task_id)?;
            }
            Ok(Done(DeferralSave::Saved {
                became_blocked: false,
            }))
        }
        Err(error) => Err(error),
    }
}

/// Same-episode stored attempts for a task, or 0 when the row is missing,
/// stale, or unreadable under a busy lock. ONE function: the race retry
/// and the status merge share it.
fn stored_same_marker_attempts(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
    marker: &str,
) -> Result<u64, WeftonError> {
    let row = match store.get(RECOVERY_DEFERRALS, task_id) {
        Ok(row) => row,
        Err(error) if deferral_write_lost(&error) => return Ok(0),
        Err(error) => return Err(error),
    };
    match row {
        Some(row) if lifecycle::string(&row.fields, "marker") == Some(marker) => {
            Ok(lifecycle::unsigned(&row.fields, "attempts").unwrap_or(0))
        }
        _ => Ok(0),
    }
}

/// Forget a task's deferral count once its recovery finished (or is gone).
/// Bookkeeping never waits: a busy store skips the cleanup, and the
/// status check works it out from the live rows, so a stale row is never
/// named. The ledger beside the database is always writable while the
/// database is busy, so its entry goes with the row. Any other error
/// surfaces.
fn clear_recovery_deferral(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
) -> Result<(), WeftonError> {
    wefton_state_ports::store::without_lock_wait(|| {
        match store.delete(RECOVERY_DEFERRALS, task_id, None) {
            Ok(_) => Ok(()),
            Err(error) if lock_busy(&error) => Ok(()),
            Err(error) => Err(error),
        }
    })?;
    store.clear_unstored_recovery_deferral(task_id)
}

/// Live blocked recoveries in task order and whether the scan was capped.
/// Check stale rows within the scan budget before applying the display cap.
pub fn blocked_recoveries(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<(Vec<BlockedRecovery>, bool), WeftonError> {
    const LIMIT: usize = 1024;
    let mut rows = store.list_page(RECOVERY_DEFERRALS, "", LIMIT + 1)?;
    let incomplete = rows.len() > LIMIT;
    rows.truncate(LIMIT);
    let mut blocked = Vec::new();
    for row in rows {
        if row.fields.get("blocked") != Some(&JsonValue::Bool(true)) {
            continue;
        }
        let Some(kind) = lifecycle::string(&row.fields, "kind") else {
            continue;
        };
        let marker = recovery_marker(store, project, &row.id, kind)?;
        if marker.is_none() || marker.as_deref() != lifecycle::string(&row.fields, "marker") {
            continue;
        }
        blocked.push(BlockedRecovery {
            task_id: row.id.clone(),
            kind: kind.to_string(),
            attempts: lifecycle::unsigned(&row.fields, "attempts")
                .unwrap_or(RECOVERY_DEFERRALS_NAMED_AFTER),
        });
    }
    // Deferrals the database lost to a busy lock, kept beside it: same
    // live-marker rule, same threshold, counted together with what the
    // database holds. A task named by both is listed once.
    for entry in store.unstored_recovery_deferrals()? {
        let marker = recovery_marker(store, project, &entry.task_id, &entry.kind)?;
        if marker.as_deref() != Some(entry.marker.as_str()) {
            continue;
        }
        let effective = stored_same_marker_attempts(store, &entry.task_id, &entry.marker)?
            .saturating_add(entry.lost);
        if effective < RECOVERY_DEFERRALS_NAMED_AFTER {
            continue;
        }
        match blocked.iter_mut().find(|row| row.task_id == entry.task_id) {
            Some(row) => {
                row.attempts = row.attempts.max(effective);
            }
            None => blocked.push(BlockedRecovery {
                task_id: entry.task_id.clone(),
                kind: entry.kind.clone(),
                attempts: effective,
            }),
        }
    }
    blocked.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    Ok((blocked, incomplete))
}

/// Name a newly blocked recovery once, in plain words: what it is, that
/// it keeps being retried, and where it stays named. Never the raw error.
fn note_recovery_blocked(project: &str, task_id: &str, kind: &str) {
    let (what, zh) = if kind == DEFERRAL_HALF_RECORDED {
        ("half-recorded review", "半完成記錄的審查")
    } else {
        ("split-review join", "分割審查的合併")
    };
    wefton_foundation::eprintln_clean!(
        "Review recovery for task {task_id} in project {project} was put off ten times in a row ({what}); it keeps being retried and stays named in `runner status`. / 專案 {project} 任務 {task_id} 的審查復原（{zh}）已被連續延後十次，將繼續重試，並列於 `runner status`。"
    );
}

fn check_busy(error: &wefton_feature_ports::CheckError) -> bool {
    match error {
        wefton_feature_ports::CheckError::Machine(inner) => lock_busy(inner),
        wefton_feature_ports::CheckError::Refused(refused) => lock_busy(refused.error()),
    }
}

impl ReviewCoordinator {
    pub(crate) fn patch_task(
        &self,
        task_id: &str,
    ) -> Result<(std::path::PathBuf, wefton_state_ports::store::StoredRecord), WeftonError> {
        let (_, task) = lifecycle::scope(self, task_id)?;
        Ok((self.state.filesystem().bound_data_root()?, task))
    }

    /// Ask the one review-vendor decision for a task: who reviews, what
    /// to wait for, or what to tell the leader.
    pub fn choose_reviewer(
        &self,
        task_id: &str,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        lifecycle::choose_reviewer(self, task_id)
    }

    /// With no seat named, still prefer a free independent reviewer.
    /// A one-task override lets a free seat take the review instead of waiting.
    pub fn choose_reviewer_with_override(
        &self,
        task_id: &str,
        actor: &str,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        use wefton_contracts::review_choice::{ChoiceSeatState, ReviewChoice, StoredAnswer};
        use wefton_review_rules::review_choice::review_choice;
        let (project, task) = lifecycle::scope(self, task_id)?;
        lifecycle::require_override_authority(self, &project, actor)?;
        let mut facts = lifecycle::choice_facts(self, &project, &task, None)?;
        let decision = review_choice(&facts);
        if !matches!(decision.choice, ReviewChoice::Assign { .. }) {
            facts
                .seats
                .retain(|seat| seat.state == ChoiceSeatState::Free);
            if !facts.seats.is_empty() {
                facts.answer = StoredAnswer::Off;
                return Ok(review_choice(&facts));
            }
        }
        Ok(decision)
    }

    /// Keep the manual request even when there is no reviewer to name yet.
    pub fn wait_for_reviewer(
        &self,
        task_id: &str,
        actor: &str,
        part: Option<(&str, &str)>,
    ) -> Result<Option<String>, WeftonError> {
        lifecycle::tell_choice(self, task_id, actor, part, None, true)
    }

    /// Ask it for an explicit exact reviewer: a person or leader's wish
    /// goes first on line 1 when it qualifies.
    pub fn choose_reviewer_for(
        &self,
        task_id: &str,
        reviewer: &str,
        actor: &str,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        lifecycle::choose_reviewer_for(self, task_id, reviewer, actor)
    }

    /// Re-evaluate the kept dispatch request with the current seats and policy.
    pub fn choose_dispatch_reviewer(
        &self,
        task_id: &str,
        actor: &str,
        claimed: Option<&str>,
        override_diversity: bool,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        lifecycle::choose_dispatch_reviewer(self, task_id, actor, claimed, override_diversity)
    }

    /// Tell a new kind of notice for a waiting review, if the choice has
    /// one (a seat to make, an answer to give). The wish itself is left
    /// alone: it is the runner's retry anchor.
    pub fn retell_seat_wait(&self, task_id: &str) -> Result<Option<String>, WeftonError> {
        lifecycle::note_seat_wait(self, task_id, true)
    }
}

impl ReviewCoordinator {
    #[allow(clippy::too_many_arguments)]
    pub fn record_review_under_review_lock(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
        findings: Vec<crate::review::ledger::Finding>,
    ) -> Result<JsonValue, WeftonError> {
        wefton_feature_ports::CheckError::into_result(self.record_inner(
            true,
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
            findings,
            None,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_inner(
        &self,
        under_lock: bool,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
        findings: Vec<crate::review::ledger::Finding>,
        stored_request: Option<(crate::review_record::RecordRequest, JsonValue)>,
    ) -> Result<JsonValue, wefton_feature_ports::CheckError> {
        use wefton_feature_ports::CheckError;
        use wefton_review_rules::review_directives::Verdict;
        let verdict = match verdict {
            "PASS" => Verdict::Pass,
            "FAIL" => Verdict::Fail,
            _ => {
                return Err(CheckError::refused(
                    verdict,
                    err_with_reason(
                        ErrorCode::InvalidInput,
                        "verdict must be PASS or FAIL",
                        "review_verdict_invalid",
                    ),
                ));
            }
        };

        let (project, task) = lifecycle::scope(self, task_id)?;
        let store = self.state.project_store(&project)?;
        store.require_checkpoint_boundary()?;
        let _review_guard = if under_lock {
            None
        } else {
            Some(lifecycle::review_lock(store, &project)?)
        };
        if verdict == Verdict::Pass
            && summary.is_some_and(|summary| summary.trim() == "CONFIRM")
            && request_message_id.is_none()
            && (wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields)
                || wefton_feature_ports::review_freshness::selected_pass(&task.fields)
                    .is_some_and(|pass| pass.contains_key("repairConfirmedBy")))
        {
            return self
                .leader_confirm_repair(store, &project, task_id, actor, reviewer_agent_id)
                .map_err(CheckError::Machine);
        }
        // If the request row cannot be read, retain an empty loop status for
        // recovery while leaving the verdict and pending marker unwritten.
        if actor.strip_prefix("agent:") == Some(reviewer_agent_id)
            && let Some(request) = request_message_id
            && lifecycle::string(&task.fields, "reviewerAgentId") == Some(reviewer_agent_id)
            && lifecycle::string(&task.fields, "reviewRequestMessageId") == Some(request)
            && let Err(error) = store.get("messages", request)
        {
            let max_rounds =
                crate::review::loop_sync::max_rework_rounds(self.state.as_ref(), &project, &task)?;
            wefton_state_ports::store::project_command(store, &project, false, || {
                crate::review::loop_sync::ensure_loop(store, task_id, max_rounds)
            })?;
            return Err(error.into());
        }
        self.finish_half_recorded_task(&project, store, task_id)?;
        let mut refused: Option<wefton_feature_ports::CheckRefusal> = None;
        // The verdict, the task, the rework request and the fix loop: one
        // commit, or nothing of it.
        let mut aggregate_retry = false;
        let recorded = loop {
            let attempt = review_command(store, &project, task_id, false, || {
                refused = None;
                let task = lifecycle::task(store, &project, task_id)?;
                let max_rounds = crate::review::loop_sync::max_rework_rounds(
                    self.state.as_ref(),
                    &project,
                    &task,
                )?;
                if let Some((saved, expected)) = &stored_request {
                    let matches = task.fields.get("reviewPartVerdicts").and_then(lifecycle::fields).is_some_and(|entries| entries.values().any(|value| value == expected && matches!(value, JsonValue::Object(entry) if lifecycle::string(entry, "request") == saved.request_message_id.as_deref())));
                    if !matches {
                        return Err(err_with_reason(
                            ErrorCode::Conflict,
                            "split review evidence changed during recovery",
                            "review_parts_recovery_stale",
                        ));
                    }
                }
                wefton_messages::task_lifecycle::task_dependency_decision(
                    self.state.machine_store(),
                    wefton_state_ports::store::RecordReader::Store(store),
                    &task,
                )?
                .require_start(task_id)?;
                let part_request = crate::review::parts::part_request(
                    &task.fields,
                    reviewer_agent_id,
                    request_message_id,
                )?;
                let request_message_id = part_request.as_deref();
                let request = request_message_id
                    .or_else(|| lifecycle::string(&task.fields, "reviewRequestMessageId"));
                let review_id = request
                    .map(crate::review::loop_sync::stable_review_id)
                    .unwrap_or_default();
                // The request determines advice, never the stored verdict.
                let request_row = request
                    .map(|id| store.get("messages", id))
                    .transpose()?
                    .flatten();
                let verdict = &verdict;
                let restarted = if task.fields.contains_key("second_look_of") {
                    false
                } else {
                    crate::review::loop_sync::restart_legacy_loop(
                        store,
                        self.messages.as_ref(),
                        &project,
                        task_id,
                        actor,
                        verdict,
                        &review_id,
                        max_rounds,
                    )?
                };
                let task = lifecycle::task(store, &project, task_id)?;
                let author = lifecycle::worker(store, &project, &task)?;
                let reviewer = lifecycle::reviewer(store, &project, &task, reviewer_agent_id)?;
                crate::runtime_evidence::Evidence::read(store, &author, &reviewer)?;
                let replay = store
                    .get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, &review_id)?
                    .is_some()
                    || (crate::review::parts::parts_state(&task.fields).is_some_and(|state| {
                        !crate::review::parts::pending_parts(&state).is_empty()
                    }) && matches!(task.fields.get("reviewPartVerdicts"),Some(JsonValue::Object(parts)) if parts.values().filter_map(lifecycle::fields).any(|p|lifecycle::string(p,"request").is_some_and(|id|Some(id)==request_message_id))));
                let recorder = self.recorder(&project);
                let counted_as_pass = match stored_request.as_ref() {
                    Some((_, JsonValue::Object(entry))) => match entry.get("countedAsPass") {
                        Some(JsonValue::Bool(value)) => *value,
                        _ => {
                            return Err(err_with_reason(
                                ErrorCode::IntegrityFailure,
                                "missing counted verdict identity",
                                "review_parts_counted_missing",
                            ));
                        }
                    },
                    Some(_) => {
                        return Err(err_with_reason(
                            ErrorCode::IntegrityFailure,
                            "invalid counted verdict identity",
                            "review_parts_counted_missing",
                        ));
                    }
                    None => false,
                };
                let outcome = match crate::review_record::record_review_under_review_lock_counted(
                    &recorder,
                    &stored_request
                        .as_ref()
                        .map(|(request, _)| request.clone())
                        .unwrap_or_else(|| crate::review_record::RecordRequest {
                            task_id: task_id.into(),
                            actor: actor.into(),
                            reviewer_agent_id: reviewer_agent_id.into(),
                            verdict: verdict.clone(),
                            summary: summary.map(str::to_owned),
                            artifact: None,
                            request_message_id: request_message_id.map(str::to_owned),
                            checks: summary
                                .map(wefton_review_rules::review_directives::review_record_checks),
                            read_only_review: None,
                            findings: findings.clone(),
                        }),
                    counted_as_pass,
                    stored_request.is_some(),
                ) {
                    Ok(outcome) => outcome,
                    Err(CheckError::Refused(r)) => {
                        let error = r.error().clone();
                        refused = Some(r);
                        return Err(error);
                    }
                    Err(CheckError::Machine(error)) => return Err(error),
                };
                let decided = outcome
                    .recorded
                    .as_ref()
                    .and_then(|(review, _)| lifecycle::fields(review))
                    .and_then(|review| lifecycle::string(review, "verdict"))
                    .map(|value| {
                        if value == "FAIL" {
                            Verdict::Fail
                        } else {
                            Verdict::Pass
                        }
                    })
                    .unwrap_or_else(|| verdict.clone());
                // A replay writes nothing, unless the loop does not know its
                // verdict while the task still waits for that rework.
                let owed = !replay
                    || (!crate::review::loop_sync::loop_recorded_review(
                        store, task_id, &review_id,
                    )? && (restarted
                        || (decided == Verdict::Fail
                            && task_awaits_rework(&task.fields, &review_id))));
                if owed
                    && outcome.recorded.is_some()
                    && !matches!(&outcome.task, JsonValue::Object(fields)
                        if wefton_feature_ports::review_freshness::repair_confirmation_pending(fields))
                    && !scoped_restack_verdict(&task.fields)
                    && !join_scoped(&task.fields)
                    && !task.fields.contains_key("second_look_of")
                {
                    self.advance_loop(
                        &project,
                        store,
                        task_id,
                        actor,
                        reviewer_agent_id,
                        decided.clone(),
                        request_message_id,
                    )?;
                }
                let needs_aggregate = outcome.recorded.is_none()
                    && crate::review::parts::parts_state(
                        &lifecycle::task(store, &project, task_id)?.fields,
                    )
                    .is_some_and(|state| crate::review::parts::pending_parts(&state).is_empty());
                Ok((
                    lifecycle::record_output(outcome),
                    decided,
                    request_row,
                    review_id,
                    needs_aggregate,
                ))
            });
            match attempt {
                Ok((_, _, _, _, true)) if !aggregate_retry => {
                    aggregate_retry = true;
                    #[cfg(feature = "test-runtime")]
                    if self.loop_sync_hooks.fault_after_part_verdict {
                        return Err(CheckError::Machine(err_with_reason(
                            ErrorCode::IoError,
                            "fault after part verdict",
                            "review_part_aggregate_fault",
                        )));
                    }
                }
                Ok((output, decided, request_row, review_id, _)) => {
                    break Ok((output, decided, request_row, review_id));
                }
                Err(error) => break Err(error),
            }
        };
        let (output, decided, request_row, review_id) = match recorded {
            Ok(committed) => committed,
            Err(error) => match refused {
                Some(r) if r.error() == &error => return Err(CheckError::Refused(r)),
                _ => return Err(CheckError::Machine(error)),
            },
        };
        // The verdict stands whether or not the leader could be told.
        if let Some(said) =
            converge::followup_notice(request_row.as_ref(), task_id, &verdict, summary)
            && let Some(request) = &request_row
        {
            let leader = self.agents.current_leader(&project)?;
            let task = lifecycle::task(store, &project, task_id)?;
            let to =
                leader.or_else(|| lifecycle::string(&request.fields, "from").map(str::to_owned));
            if let Some(to) = to {
                let _ = lifecycle::tell_followups(
                    self,
                    store,
                    &task,
                    (reviewer_agent_id, &to),
                    format!("review-followups:{}", request.id),
                    &said,
                );
            }
        }
        if decided == Verdict::Pass && !review_id.is_empty() {
            self.apply_repair(store, &project, task_id, &review_id)?;
            // The command holding the outer lock drives this step itself.
            // A hosted verdict can also be the last turn of session --once.
            if !under_lock && let Some(checks) = &self.repair_checks {
                drop(_review_guard);
                self.finish_hosted_repair(store, &project, task_id, &review_id, checks)?;
            }
        }
        Ok(output)
    }

    fn recorder(&self, project: &str) -> crate::review_record::ReviewRecorder {
        let mut copies = crate::review_copy::review_copies(
            self.state.clone(),
            project.to_owned(),
            self.clock.clone(),
        );
        copies._git = self.copies._git.clone();
        let mut recorder = crate::review_record::review_recorder(
            self.state.clone(),
            self.agents.clone(),
            std::sync::Arc::new(copies),
        )
        .with_delivery(
            self.messages.clone(),
            self.models.clone(),
            self.clock.clone(),
        );
        recorder.entry_source = self.entry_source;
        recorder
    }

    /// Takes a recorded verdict into the fix loop, inside the command that
    /// records it.
    #[allow(clippy::too_many_arguments)]
    fn advance_loop(
        &self,
        project: &str,
        store: &dyn wefton_state_ports::store::StorePort,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: wefton_review_rules::review_directives::Verdict,
        request_message_id: Option<&str>,
    ) -> Result<(), WeftonError> {
        use wefton_review_rules::review_directives::Verdict;
        #[cfg(feature = "test-runtime")]
        if let Some(pause) = &self.loop_sync_hooks.pause_before_loop {
            pause();
        }
        let stored_task = store.get("tasks", task_id)?;
        // Callers pass the settled verdict. Even unanimous PASS parts
        // can settle as FAIL when their repairs conflict. Check that this
        // request finished the set without voting on the parts again.
        if let Some(record) = &stored_task
            && let Some(state) = crate::review::parts::parts_state(&record.fields)
        {
            if !crate::review::parts::pending_parts(&state).is_empty() {
                return Ok(());
            }
            let request = request_message_id
                .or_else(|| lifecycle::string(&record.fields, "reviewRequestMessageId"));
            let Some(id) = request.map(crate::review::loop_sync::stable_review_id) else {
                return Ok(());
            };
            if store
                .get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, &id)?
                .is_none()
            {
                return Ok(());
            }
        }
        if verdict == Verdict::Fail
            && let Some(task) = &stored_task
            && task.fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true))
            && let Some(review_id) = lifecycle::string(&task.fields, "lastReworkReviewId")
            && request_message_id
                .or_else(|| lifecycle::string(&task.fields, "reviewRequestMessageId"))
                .map(crate::review::loop_sync::stable_review_id)
                .as_deref()
                == Some(review_id)
            && let Some(record) =
                store.get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, review_id)?
        {
            let review = crate::review_record::StoredReview {
                id: review_id.to_owned(),
                reviewer_agent_id: lifecycle::string(&record.fields, "reviewer_agent_id")
                    .unwrap_or(reviewer_agent_id)
                    .to_owned(),
                verdict: Verdict::Fail,
                summary: lifecycle::string(&record.fields, "summary").map(str::to_owned),
                artifact: None,
                report_revision: lifecycle::unsigned(&record.fields, "report_revision")
                    .unwrap_or(1),
                at: std::time::UNIX_EPOCH,
                checks: Vec::new(),
                read_only_review: false,
            };
            let max_rounds =
                crate::review::loop_sync::max_rework_rounds(self.state.as_ref(), project, task)?;
            crate::review_record::route_fail(
                &self.recorder(project),
                task_id,
                &review,
                max_rounds,
            )?;
        }
        crate::review::loop_sync::sync_after_record(
            &self.state,
            &self.messages,
            &self.clock,
            project,
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            request_message_id,
            &self.models,
            &self.loop_sync_hooks,
        )
    }

    /// Resume a split set whose verdicts were committed before its join.
    /// The scan is a pure read on the normal budget; only a single task's
    /// writes run without a lock wait and defer to the next round.
    fn recover_part_joins(
        &self,
        project: &str,
        store: &dyn wefton_state_ports::store::StorePort,
    ) -> Result<(), WeftonError> {
        use wefton_state_ports::store::Bounded;
        let rows = match store.list_bounded(
            "tasks",
            &|row| part_join_recovery_pending(project, row),
            4096,
            50_000,
        )? {
            Bounded::Complete(rows) => rows,
            Bounded::Exceeded { .. } => {
                return Err(err_with_reason(
                    ErrorCode::LimitExceeded,
                    "split review recovery scan exceeded its limit",
                    "review_parts_recovery_limit",
                ));
            }
        };
        for task in rows {
            if self.recover_one_part_join(store, &task)? {
                if note_recovery_deferral(store, project, &task.id, DEFERRAL_PART_JOIN)? {
                    note_recovery_blocked(project, &task.id, DEFERRAL_PART_JOIN);
                }
            } else {
                clear_recovery_deferral(store, &task.id)?;
            }
        }
        Ok(())
    }

    /// Resume one split set. True when a busy lock put the task off for
    /// the next round; a busy lock is counted, never printed raw.
    fn recover_one_part_join(
        &self,
        store: &dyn wefton_state_ports::store::StorePort,
        task: &wefton_state_ports::store::StoredRecord,
    ) -> Result<bool, WeftonError> {
        let Some(state) = crate::review::parts::parts_state(&task.fields) else {
            return Ok(false);
        };
        let input = wefton_feature_ports::review_intake_failure::parts_key(&task.fields);
        if wefton_feature_ports::review_intake_failure::blocked(&task.fields, &input).is_some() {
            return Ok(false);
        }
        let mut deferred = false;
        for part in &state.parts {
            if !crate::review::parts::export_reask(&task.fields, &part.part) {
                continue;
            }
            match wefton_state_ports::store::without_lock_wait(|| {
                self.notify_part_export_reask(store, task, part)
            }) {
                Ok(()) => {}
                Err(error) if lock_busy(&error) => deferred = true,
                Err(error) => {
                    wefton_foundation::eprintln_clean!(
                        "split review notice for {} not delivered: {}",
                        task.id,
                        error.message
                    );
                }
            }
        }
        let Some(part) = state
            .parts
            .iter()
            .rev()
            .find(|part| state.verdicts.contains_key(&part.part))
        else {
            return Ok(deferred);
        };
        let Some(entry) = task
            .fields
            .get("reviewPartVerdicts")
            .and_then(lifecycle::fields)
            .and_then(|entries| entries.get(&part.part))
            .and_then(lifecycle::fields)
        else {
            return Ok(deferred);
        };
        let (Some(verdict), Some(summary)) = (
            lifecycle::string(entry, "verdict"),
            lifecycle::string(entry, "summary"),
        ) else {
            return Ok(deferred);
        };
        let Some(JsonValue::Array(saved_findings)) = entry.get("findings") else {
            return Ok(deferred);
        };
        let Some(JsonValue::Array(saved_checks)) = entry.get("checks") else {
            return Ok(deferred);
        };
        let Ok(findings) = saved_findings
            .iter()
            .map(crate::review::ledger::decode_finding)
            .collect::<Result<Vec<_>, _>>()
        else {
            return Ok(deferred);
        };
        let mut checks = Vec::new();
        for item in saved_checks {
            let Some(fields) = lifecycle::fields(item) else {
                continue;
            };
            let (Some(name), Some(JsonValue::Number(exit))) =
                (lifecycle::string(fields, "name"), fields.get("exit"))
            else {
                continue;
            };
            let Some(exit_code) = exit.as_i64() else {
                continue;
            };
            checks.push(wefton_review_rules::review_directives::CheckLine {
                name: name.into(),
                exit_code,
            });
        }
        if checks.len() != saved_checks.len() {
            return Ok(deferred);
        }
        let parsed_verdict = if verdict == "PASS" {
            wefton_review_rules::review_directives::Verdict::Pass
        } else {
            wefton_review_rules::review_directives::Verdict::Fail
        };
        let request = crate::review_record::RecordRequest {
            task_id: task.id.clone(),
            actor: format!("agent:{}", part.reviewer),
            reviewer_agent_id: part.reviewer.clone(),
            verdict: parsed_verdict,
            summary: Some(summary.into()),
            artifact: None,
            request_message_id: Some(part.request.clone()),
            checks: Some(checks),
            findings: findings.clone(),
            read_only_review: None,
        };
        match wefton_state_ports::store::without_lock_wait(|| {
            self.record_inner(
                false,
                &task.id,
                &request.actor,
                &part.reviewer,
                verdict,
                Some(summary),
                Some(&part.request),
                findings,
                Some((request.clone(), JsonValue::Object(entry.clone()))),
            )
        }) {
            Ok(_) => Ok(deferred),
            Err(error) if check_busy(&error) => Ok(true),
            Err(wefton_feature_ports::CheckError::Machine(error))
                if wefton_feature_ports::review_intake_failure::is_data_error(&error) =>
            {
                wefton_feature_ports::review_intake_failure::remember(
                    store,
                    (
                        lifecycle::string(&task.fields, "projectId").unwrap_or_default(),
                        task,
                    ),
                    (&input, &part.reviewer, &error.message),
                )?;
                Ok(deferred)
            }
            Err(error) => {
                wefton_foundation::eprintln_clean!(
                    "split review join of {} not finished: {:?}",
                    task.id,
                    error
                );
                Ok(deferred)
            }
        }
    }

    fn notify_part_export_reask(
        &self,
        store: &dyn wefton_state_ports::store::StorePort,
        task: &wefton_state_ports::store::StoredRecord,
        part: &crate::review::parts::PartEntry,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::proto_envelope::EnvelopeInput;
        use wefton_contracts::proto_vocab::MessageType;
        let project = lifecycle::string(&task.fields, "projectId").unwrap_or_default();
        let Some(reask_id) = task
            .fields
            .get("reviewExportReask")
            .and_then(lifecycle::fields)
            .and_then(|entries| lifecycle::string(entries, &part.part))
        else {
            return Ok(());
        };
        let original = match store.get("messages", &part.request)? {
            Some(original) => Some(original),
            None => store.get("messages-archive", &part.request)?,
        };
        let Some(original) = original else {
            return Ok(());
        };
        let to = self
            .agents
            .current_leader(project)?
            .or_else(|| lifecycle::string(&original.fields, "from").map(str::to_owned));
        let Some(to) = to else { return Ok(()) };
        let key = format!("review-repair-unavailable:{reask_id}");
        let id = crate::review_record::lifecycle::stable_id("msg", &key);
        let already_sent =
            store.get("messages", &id)?.is_some() || store.get("messages-archive", &id)?.is_some();
        let actor = if to.contains(':') {
            to.clone()
        } else {
            format!("agent:{to}")
        };
        let words = [
            "review",
            "assign",
            &task.id,
            "--project",
            project,
            "--actor",
            &actor,
            "--part",
            &part.part,
            "--area",
            &part.area,
        ]
        .map(str::to_owned);
        let assign = wefton_foundation::next_command::command(&words);
        let said = format!(
            "Repair export for part {} of task {} is unavailable. Assign a fresh reviewer copy for this part with `{assign} --reviewer <agent>`. The other parts stay recorded. / 任務 {} 的審查分區 {} 修補無法匯出；請以以上指令重新指派該分區。",
            part.part, task.id, task.id, part.part
        );
        let input = EnvelopeInput {
            project_id: project.into(),
            from: part.reviewer.clone(),
            to,
            message_type: MessageType::Blocker,
            body: [
                (
                    "kind".into(),
                    JsonValue::String("review_repair_unavailable".into()),
                ),
                ("text".into(), JsonValue::String(said)),
                ("taskId".into(), JsonValue::String(task.id.clone())),
                ("part".into(), JsonValue::String(part.part.clone())),
            ]
            .into(),
            idempotency_key: key,
            task_id: Some(task.id.clone()),
            thread_id: None,
            correlation_id: Some(part.request.clone()),
            priority: None,
            response_required: Some(true),
            message_id: Some(id),
            context_policy: None,
        };
        // The prior verdict is retained separately; a rotation intent is the
        // durable handoff to the existing request-and-run outbox.
        review_command(store, project, &task.id, false, || {
            use wefton_state_ports::store::{AuditedChange, InsertRecord};
            let Some(mut latest) = store.get("tasks", &task.id)? else {
                return Ok(());
            };
            if latest.fields.get("reportRevision") != task.fields.get("reportRevision")
                || latest
                    .fields
                    .get("reviewExportReask")
                    .and_then(lifecycle::fields)
                    .and_then(|entries| lifecycle::string(entries, &part.part))
                    != Some(reask_id)
                || lifecycle::string(&latest.fields, "state") != Some("REPORTED")
                || (latest.fields.contains_key("reviewPartsSuperseded")
                    && latest.fields.get("reviewPartsSuperseded")
                        == latest.fields.get("reportRevision"))
                || latest.fields.contains_key("integratedBatch")
                || !matches!(latest.fields.get("reviewParts"), Some(JsonValue::Object(parts)) if matches!(parts.get(&part.part), Some(JsonValue::Object(entry)) if lifecycle::string(entry, "request") == Some(part.request.as_str())))
            {
                return Ok(());
            }
            if !already_sent
                && wefton_feature_ports::notice_policy::send_addressed_user_notice(
                    self.messages.as_ref(),
                    &input,
                )
                .is_err()
            {
                // A reviewer that has left cannot be the sender.
                let mut own = input.clone();
                own.from = own.to.clone();
                wefton_feature_ports::notice_policy::send_addressed_user_notice(
                    self.messages.as_ref(),
                    &own,
                )?;
            }
            let existing = store.get("review-rotation-pending", &part.request)?;
            if let Some(row) = &existing {
                if lifecycle::string(&row.fields, "reaskId") == Some(reask_id) {
                    return Ok(());
                }
                if row.fields.get("done") != Some(&JsonValue::Bool(true))
                    && lifecycle::string(&row.fields, "reaskId").is_none()
                {
                    return Ok(());
                }
            }
            let prior = match latest.fields.get_mut("reviewPartVerdicts") {
                Some(JsonValue::Object(entries)) => entries.remove(&part.part),
                _ => None,
            };
            if let Some(prior) = prior {
                let history = latest
                    .fields
                    .entry("reviewPreviousPartVerdicts".into())
                    .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                if let JsonValue::Object(history) = history {
                    history.insert(part.part.clone(), prior);
                }
            }
            let revision = lifecycle::unsigned(&latest.fields, "reportRevision").unwrap_or(1);
            let mut fields = BTreeMap::from([
                ("task_id".into(), lifecycle::text(&task.id)),
                ("revision".into(), lifecycle::number(revision)),
                ("part".into(), lifecycle::text(&part.part)),
                ("from_request".into(), lifecycle::text(&part.request)),
                ("from_reviewer".into(), lifecycle::text(&part.reviewer)),
                ("to_reviewer".into(), lifecycle::text(&part.reviewer)),
                ("reaskId".into(), lifecycle::text(reask_id)),
            ]);
            if let Some(oid) = latest.fields.get("reviewPartsOid") {
                fields.insert("oid".into(), oid.clone());
            }
            let audit = lifecycle::obligation(
                "system:wefton",
                "review.part_reask",
                project,
                &task.id,
                reask_id,
                [("part".into(), lifecycle::text(&part.part))].into(),
            )?;
            store.commit_audited_at_head(
                &[
                    lifecycle::replace(latest),
                    match &existing {
                        Some(row) => {
                            let mut replacement = row.clone();
                            replacement.fields = fields.clone();
                            AuditedChange::Replace {
                                collection: "review-rotation-pending".into(),
                                record: replacement,
                            }
                        }
                        None => AuditedChange::Insert {
                            collection: "review-rotation-pending".into(),
                            record: InsertRecord {
                                id: part.request.clone(),
                                fields: fields.clone(),
                            },
                        },
                    },
                ],
                &[audit],
            )?;
            Ok(())
        })
    }

    /// Finishes, once, what an earlier version left between a verdict and its
    /// fix loop. This version writes both in one commit and leaves no such row.
    fn finish_half_recorded_task(
        &self,
        project: &str,
        store: &dyn wefton_state_ports::store::StorePort,
        task_id: &str,
    ) -> Result<(), WeftonError> {
        use crate::review::loop_sync;
        if !loop_sync::is_half_recorded(store, task_id)? {
            return Ok(());
        }
        review_command(store, project, task_id, false, || {
            let Some(half) = loop_sync::take_half_recorded(store, task_id)? else {
                return Ok(());
            };
            let task = lifecycle::task(store, project, task_id)?;
            let actor = format!("agent:{}", half.reviewer);
            let restarted = loop_sync::restart_legacy_loop(
                store,
                self.messages.as_ref(),
                project,
                task_id,
                "system:wefton",
                &half.verdict,
                &half.review_id,
                loop_sync::max_rework_rounds(self.state.as_ref(), project, &task)?,
            )?;
            if !restarted {
                if !half_recorded_still_wanted(&task.fields, &half) {
                    return Ok(());
                }
                loop_sync::undo_half_step(store, task_id, &half.review_id)?;
            }
            self.advance_loop(
                project,
                store,
                task_id,
                &actor,
                &half.reviewer,
                half.verdict,
                Some(&half.request),
            )
        })?;
        // The take above removed the pending marker on every path; the
        // deferral count goes with it.
        clear_recovery_deferral(store, task_id)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn review_coordinator(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
    models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    sign_in: std::sync::Arc<dyn wefton_execution_ports::runtime_sign_in::RuntimeSignInPort>,
) -> crate::review_assign::ReviewCoordinator {
    ReviewCoordinator {
        state,
        agents,
        messages,
        copies,
        models,
        _plugins: plugins,
        clock,
        git,
        route_tasks: false,
        repair_checks: None,
        entry_source: "runner",
        host_env: Default::default(),
        sign_in,
        check_env: None,
        loop_sync_hooks: crate::review::loop_sync_hooks::LoopSyncTestHooks::default(),
        auto_part_fault: None,
    }
}

impl wefton_feature_ports::review::ReviewService for ReviewCoordinator {
    fn review_steps(
        &self,
        project: &str,
    ) -> Result<wefton_feature_ports::review::ReviewSteps, WeftonError> {
        lifecycle::review_steps(self, project)
    }

    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewAssignment,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "not supported in this release",
            "review_generic_not_in_first_release",
        ))
    }
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::review::EvidenceRef>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "not supported in this release",
            "review_generic_not_in_first_release",
        ))
    }
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewPacket,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "not supported in this release",
            "review_generic_not_in_first_release",
        ))
    }
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, wefton_foundation::core_error::WeftonError>
    {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "not supported in this release",
            "review_generic_not_in_first_release",
        ))
    }
    fn vendors(&self) -> Result<(Vec<String>, Vec<String>), WeftonError> {
        lifecycle::vendors(self)
    }
    fn can_take_review_part(
        &self,
        task_id: &str,
        reviewer_agent_id: &str,
    ) -> Result<bool, WeftonError> {
        lifecycle::can_take_review_part(self, task_id, reviewer_agent_id)
    }
    fn reviewer_signed_out(&self, runtime: &str) -> bool {
        lifecycle::signed_out(self, runtime)
    }
    fn cross_vendor(&self, task_id: &str, reviewer_agent_id: &str) -> Result<bool, WeftonError> {
        lifecycle::cross_vendor(self, task_id, reviewer_agent_id)
    }
    fn require_full_for_instructions(
        &self,
        task_id: &str,
        revision: u64,
    ) -> Result<bool, WeftonError> {
        instruction_files::require_full(self, task_id, revision)
    }
    fn assign_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        focus: Option<&str>,
        override_diversity: bool,
        audit_of: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        let outcome = assign_review(
            self,
            &AssignRequest {
                task_id: task_id.into(),
                actor: actor.into(),
                reviewer_agent_id: reviewer_agent_id.into(),
                focus: focus.map(str::to_owned),
                override_diversity,
                audit_of: audit_of.map(str::to_owned),
                exact_reviewer: false,
            },
        )?;
        Ok(lifecycle::assignment_output(outcome))
    }
    fn note_start_failure(&self, task_id: &str, actor: &str, why: &str) -> Result<(), WeftonError> {
        lifecycle::keep_failed_start(self, task_id, actor, None, why)
    }
    fn note_seat_wait(
        &self,
        task_id: &str,
        retry_when_ready: bool,
    ) -> Result<Option<String>, WeftonError> {
        lifecycle::note_seat_wait(self, task_id, retry_when_ready)
    }
    fn choose_reviewer(
        &self,
        task_id: &str,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        lifecycle::choose_reviewer(self, task_id)
    }
    fn choose_reviewer_for(
        &self,
        task_id: &str,
        reviewer: &str,
        actor: &str,
    ) -> Result<wefton_contracts::review_choice::ReviewDecision, WeftonError> {
        lifecycle::choose_reviewer_for(self, task_id, reviewer, actor)
    }
    fn assign_review_exact(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        override_diversity: bool,
    ) -> Result<JsonValue, WeftonError> {
        let outcome = assign_review(
            self,
            &AssignRequest {
                task_id: task_id.into(),
                actor: actor.into(),
                reviewer_agent_id: reviewer_agent_id.into(),
                focus: None,
                override_diversity,
                audit_of: None,
                exact_reviewer: true,
            },
        )?;
        Ok(lifecycle::assignment_output(outcome))
    }

    fn record_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        self.record_review_with_findings(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
            Vec::new(),
        )
    }
    fn record_review_checked(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<wefton_feature_ports::FilingOutcome, WeftonError> {
        wefton_feature_ports::CheckError::into_outcome(self.record_inner(
            false,
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
            Vec::new(),
            None,
        ))
    }
    fn finish_half_recorded(&self, project: &str) -> Result<(), WeftonError> {
        let store = self.state.project_store(project)?;
        // Both scans are pure reads on the normal budget: meeting another
        // writer waits instead of failing the round. Only a single task's
        // lock may be passed over, and is tried again on the next round;
        // after ten deferrals in a row the task is named once in status.
        self.recover_part_joins(project, store)?;
        let tasks = crate::review::loop_sync::half_recorded_tasks(store)?;
        for task_id in tasks {
            let finished = wefton_state_ports::store::without_lock_wait(|| {
                lifecycle::review_lock(store, project)
                    .and_then(|_guard| self.finish_half_recorded_task(project, store, &task_id))
            });
            // One bad row does not hold up the others; a busy lock is
            // counted and tried again in the next round.
            match finished {
                Ok(()) => clear_recovery_deferral(store, &task_id)?,
                Err(error) if lock_busy(&error) => {
                    if note_recovery_deferral(store, project, &task_id, DEFERRAL_HALF_RECORDED)? {
                        note_recovery_blocked(project, &task_id, DEFERRAL_HALF_RECORDED);
                    }
                }
                Err(error) => {
                    wefton_foundation::eprintln_clean!(
                        "half recorded review of {task_id} not finished: {:?} {}",
                        error.code,
                        error.message
                    );
                }
            }
        }
        Ok(())
    }
    fn review_partition_scope(
        &self,
        task_id: &str,
        max_parts: usize,
    ) -> Result<JsonValue, WeftonError> {
        lifecycle::partition_scope(self, task_id, max_parts)
    }
    fn assign_partitioned_review(
        &self,
        task_id: &str,
        actor: &str,
        assignments: &[JsonValue],
    ) -> Result<JsonValue, WeftonError> {
        let (project, _) = lifecycle::scope(self, task_id)?;
        let store = self.state.project_store(&project)?;
        let assigned = review_command(store, &project, task_id, true, || {
            lifecycle::assign_partitioned(self, task_id, actor, assignments)
        });
        if let Err(error) = &assigned
            && error
                .details
                .contains_key(wefton_contracts::review_wait::START_FAILED)
            && let Some(JsonValue::Object(first)) = assignments.first()
            && let Some(reviewer) = lifecycle::string(first, "reviewer")
        {
            lifecycle::keep_failed_start(self, task_id, actor, Some(reviewer), &error.message)?;
        }
        assigned
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let Some(env) = &self.check_env else {
            return Err(err_with_reason(
                ErrorCode::Unsupported,
                "check execution environment is unavailable / 檢查執行環境不可用",
                "check_unavailable",
            ));
        };
        let (project_id, task) = lifecycle::scope(self, _task_id)?;
        let project = self
            .state
            .store()
            .get("projects", &project_id)?
            .ok_or_else(|| {
                err_with_reason(
                    ErrorCode::NotFound,
                    "project not found",
                    "project_not_found",
                )
            })?;
        let policy = project
            .fields
            .get("policy")
            .cloned()
            .unwrap_or_else(|| JsonValue::Object(BTreeMap::new()));
        let profile = env.select_execution_profile(
            _worktree_path,
            &policy,
            &crate::check_plan::task_record_as_json(&task),
        )?;
        let manifest = crate::check_plan::resolve_manifest(&policy, &task, &profile)?;
        if let Some(reason) = manifest.unavailable_reason {
            return Err(err_with_reason(
                ErrorCode::Unsupported,
                "check execution unavailable / 檢查執行不可用",
                &reason,
            ));
        }
        Ok(JsonValue::Object(BTreeMap::from([
            (
                "manifestDigest".into(),
                JsonValue::String(manifest.manifest_digest),
            ),
            (
                "profileDigest".into(),
                JsonValue::String(manifest.profile_digest),
            ),
        ])))
    }
    fn returned_patch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifact_ref: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let patch = crate::review_record::returned_patch(self, _task_id, _actor, _artifact_ref)?;
        let text = |value: &str| JsonValue::String(value.to_string());
        Ok(JsonValue::Object(BTreeMap::from([
            ("artifactRef".into(), text(&patch.artifact_ref)),
            ("taskId".into(), text(&patch.task_id)),
            ("reviewId".into(), text(&patch.review_id)),
            ("diffSha256".into(), text(&patch.diff_sha256)),
            (
                "diff".into(),
                text(&String::from_utf8_lossy(&patch.diff_bytes)),
            ),
            (
                "changes".into(),
                JsonValue::Array(
                    patch
                        .changes
                        .iter()
                        .map(|change| {
                            JsonValue::Object(BTreeMap::from([
                                ("changeId".into(), text(&change.change_id)),
                                ("path".into(), text(&change.path)),
                                ("hunkHeader".into(), text(&change.hunk_header)),
                            ]))
                        })
                        .collect(),
                ),
            ),
        ])))
    }
    fn decide_returned_patch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifact_ref: &str,
        _diff_sha256: &str,
        _decisions: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "patch return unavailable",
            "patch_return_unavailable",
        ))
    }
    fn returned_patch_for_submission(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Err(err_with_reason(
            ErrorCode::Unsupported,
            "patch return unavailable",
            "patch_return_unavailable",
        ))
    }
    fn run_worker_precheck(
        &self,
        input: &wefton_feature_ports::review::WorkerPrecheckInput,
    ) -> Result<JsonValue, WeftonError> {
        let Some(env) = &self.check_env else {
            return Err(err_with_reason(
                ErrorCode::Unsupported,
                "check execution environment is unavailable / 檢查執行環境不可用",
                "check_unavailable",
            ));
        };
        let req = crate::verify_precheck::WorkerPrecheckRequest {
            project_id: input.project_id.clone(),
            task_id: input.task_id.clone(),
            actor: input.actor.clone(),
            expected_version: input.expected_version,
            tip: input.tip.clone(),
            idempotency_key: input.idempotency_key.clone(),
            payload_digest: input.payload_digest.clone(),
        };
        crate::verify_precheck::run_worker_precheck_step(self.state.as_ref(), env.as_ref(), &req)
    }
    fn verify_precheck_before_report(
        &self,
        input: &wefton_feature_ports::review::PrecheckVerifyInput,
    ) -> Result<wefton_feature_ports::review::PrecheckVerifyOutput, WeftonError> {
        let Some(env) = &self.check_env else {
            if let Some(project) = self.state.store().get("projects", &input.project_id)?
                && let Some(policy) = project.fields.get("policy")
                && !crate::verify_checks::required_check_definitions(policy)?.is_empty()
            {
                return Err(err_with_reason(
                    ErrorCode::Unsupported,
                    "check execution environment is unavailable / 檢查執行環境不可用",
                    "check_unavailable",
                ));
            }
            return Ok(wefton_feature_ports::review::PrecheckVerifyOutput {
                checked: false,
                checks: Vec::new(),
                runner_evidence: JsonValue::Null,
                worker_receipt_id: None,
                host_receipt_id: None,
                manifest_digest: String::new(),
                profile_digest: String::new(),
                policy_digest: String::new(),
            });
        };
        let req = crate::verify_precheck::VerifyPrecheckBeforeReportRequest {
            project_id: input.project_id.clone(),
            task_id: input.task_id.clone(),
            actor: input.actor.clone(),
            expected_task_version: input.expected_task_version,
            intended_report_revision: input.intended_report_revision,
            worker_generation: input.worker_generation.clone(),
            base: input.base.clone(),
            tip: input.tip.clone(),
            worktree_path: input.worktree_path.clone(),
            candidate_digest: input.candidate_digest.clone(),
        };
        let out = crate::verify_precheck::verify_precheck_before_report(
            self.state.as_ref(),
            env.as_ref(),
            &req,
        )?;
        Ok(wefton_feature_ports::review::PrecheckVerifyOutput {
            checked: out.checked,
            checks: out.checks,
            runner_evidence: out.runner_evidence,
            worker_receipt_id: out.worker_receipt_id,
            host_receipt_id: out.host_receipt_id,
            manifest_digest: out.manifest_digest,
            profile_digest: out.profile_digest,
            policy_digest: out.policy_digest,
        })
    }
    fn invalidate_precheck_receipts(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> Result<(), WeftonError> {
        crate::verify_precheck::invalidate_receipts(self.state.as_ref(), project_id, task_id)
    }
}

#[path = "review_assign/compose.rs"]
mod compose;
pub use compose::*;
pub fn assign_review(
    coordinator: &ReviewCoordinator,
    request: &AssignRequest,
) -> Result<AssignOutcome, WeftonError> {
    let (project, _) = lifecycle::scope(coordinator, &request.task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let assigned =
        review_command(
            store,
            &project,
            &request.task_id,
            true,
            || match lifecycle::assign(coordinator, request) {
                Err(error) if refusal_keeps_effects(&error) => Ok(Err(error)),
                outcome => outcome.map(Ok),
            },
        )
        .and_then(|outcome| outcome);
    // A wait wrote nothing; its wish and notice are a command of their own.
    if let Err(error) = &assigned
        && lifecycle::waits_for_seat(error)
    {
        lifecycle::keep_seat_wait(
            coordinator,
            &request.task_id,
            &request.actor,
            &request.reviewer_agent_id,
            None,
        )?;
    }
    if let Err(error) = &assigned
        && error
            .details
            .contains_key(wefton_contracts::review_wait::START_FAILED)
        && let Err(unkept) = lifecycle::keep_failed_start(
            coordinator,
            &request.task_id,
            &request.actor,
            Some(&request.reviewer_agent_id),
            &error.message,
        )
    {
        wefton_foundation::eprintln_clean!(
            "review of {} could not start and the reason could not be kept: {}",
            request.task_id,
            unkept.message
        );
    }
    assigned
}

/// Keep the failed start of a hand assignment, when that is what the refusal was: a
/// command of its own, because the refused one takes its writes back.
pub fn keep_start_failure(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: &str,
    error: &WeftonError,
) -> Result<(), WeftonError> {
    if !error
        .details
        .contains_key(wefton_contracts::review_wait::START_FAILED)
    {
        return Ok(());
    }
    lifecycle::keep_failed_start(coordinator, task_id, actor, Some(reviewer), &error.message)
}

/// Keep the wish of a hand assignment that was refused to wait: a command of
/// its own, after whatever the refused one had done is gone.
pub fn keep_seat_wait(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: &str,
    part: Option<(&str, &str)>,
) -> Result<(), WeftonError> {
    lifecycle::keep_seat_wait(coordinator, task_id, actor, reviewer, part)
}

pub use lifecycle::waits_for_seat;

pub fn refusal_keeps_effects(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason))
    if matches!(
        reason.as_str(),
        "review_loop_needs_owner"
            | "review_loop_status_unknown"
            | "review_takeover_unavailable"
    ))
}

pub fn check_assign_diversity(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_agent_id: &str,
    override_diversity: bool,
    actor: &str,
) -> Result<(), WeftonError> {
    lifecycle::check_diversity(
        coordinator,
        task_id,
        reviewer_agent_id,
        override_diversity,
        actor,
    )
}

pub fn effort_warnings(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_agent_id: &str,
    actor: &str,
) -> Result<Vec<wefton_review_rules::review_policy::EffortWarning>, WeftonError> {
    lifecycle::effort_warnings(coordinator, task_id, reviewer_agent_id, actor)
}

pub fn read_focus_file(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    path: &std::path::Path,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let message = format!("cannot read --focus-file '{}'", path.display());
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(err_with_reason(
            ErrorCode::Forbidden,
            &message,
            "focus_path_unsafe",
        ));
    }
    let bytes = boundary
        .read_bounded(path, 24_004)
        .map_err(|error| err_with_reason(error.code, &message, "focus_file_read_failed"))?;
    if bytes.len() > 24_003 {
        return Err(err_with_reason(
            ErrorCode::LimitExceeded,
            &message,
            "focus_file_too_large",
        ));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| err_with_reason(ErrorCode::InvalidInput, &message, "focus_invalid_utf8"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if js_string_units(text) > FOCUS_JS_UNITS_MAX {
        return Err(err_with_reason(
            ErrorCode::InvalidInput,
            &message,
            "focus_too_long",
        ));
    }
    Ok(wefton_foundation::redact::scrub_secrets(
        text,
        &wefton_foundation::redact::held_value_registry(),
    ))
}

/// Same-generation worker drift invalidates the existing review set, even
/// if the worker subsequently resets HEAD. Discard all proposed assignment
/// or verdict effects first. A stale caller never invalidates a new report.
pub fn review_command<T>(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    review: bool,
    mut op: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    use wefton_state_ports::store::{
        REVIEW_DECIDES, project_command, project_command_once_no_retry,
        project_command_retry_on_conflict,
    };
    let mut command = || {
        // Roll back the proposed changes before marking drift. The outer
        // command owns the transaction and is the only caller that retries.
        // Bare: nested, it joins the outer command and never publishes.
        let error = match project_command_once_no_retry(store, project, review, &[], &mut op) {
            Ok(output) => return Ok(Ok(output)),
            Err(error)
                if lifecycle::string(&error.details, "reason")
                    == Some("review_parts_superseded") =>
            {
                error
            }
            Err(error) => return Err(error),
        };
        if let Some(revision) = lifecycle::unsigned(&error.details, "observedRevision")
            && let Some(row) = store.get("tasks", task_id)?
            && lifecycle::unsigned(&row.fields, "reportRevision") == Some(revision)
            && lifecycle::unsigned(&row.fields, "reviewPartsSuperseded") != Some(revision)
            && lifecycle::string(&row.fields, "state") == Some("REPORTED")
            && !row.fields.contains_key("integratedBatch")
        {
            store.update("tasks", task_id, Some(row.version), &mut |t| {
                t.fields
                    .insert("reviewPartsSuperseded".into(), lifecycle::number(revision));
                Ok(None)
            })?;
        }
        Ok(Err(error))
    };
    // Under the review lock a review copy is made or taken away: re-runs
    // are safe (the copy is undone on abort), so a lost chain number runs
    // again instead of failing raw.
    if review {
        project_command_retry_on_conflict(store, project, review, REVIEW_DECIDES, &mut command)?
    } else {
        project_command(store, project, review, &mut command)?
    }
}

pub(crate) fn drift(revision: u64) -> WeftonError {
    let mut error = err_with_reason(
        ErrorCode::Conflict,
        "Review scope changed",
        "review_parts_superseded",
    );
    error
        .details
        .insert("observedRevision".into(), lifecycle::number(revision));
    error
}

pub use wefton_feature_ports::review_freshness::pass_counts_toward_gate;

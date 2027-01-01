use super::*;
use wefton_state_ports::store::Bounded;

fn sole_open_task(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    project_id: &str,
    reporter: &str,
    task_id: &str,
) -> bool {
    let open = tasks._state.store().list_bounded("tasks", &|row| {
        matches!(row.fields.get("projectId"), Some(JsonValue::String(p)) if p == project_id)
            && matches!(row.fields.get("assignee"), Some(JsonValue::String(a)) if a == reporter)
            && matches!(row.fields.get("state"), Some(JsonValue::String(s)) if s == "ASSIGNED" || s == "IN_PROGRESS")
    }, 1, 100_000);
    matches!(open, Ok(Bounded::Complete(rows)) if rows.len() == 1 && rows[0].id == task_id)
}

fn label_is_task_anywhere(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    project_id: &str,
    trimmed: &str,
) -> Option<bool> {
    if tasks._state.store().get("tasks", trimmed).ok()?.is_some() {
        return Some(true);
    }
    // Use the same machine-wide view for the index and the project
    // stores. The scoped task service may expose only the current seat's
    // project. An incomplete index cannot establish a unique label.
    let Bounded::Complete(projects) = tasks
        .machine_store()
        .list_bounded("projects", &|_| true, 512, 100_000)
        .ok()?
    else {
        return None;
    };
    for project in projects.iter().filter(|p| p.id != project_id) {
        let store = tasks.report_root.project_store(&project.id).ok()?;
        if store.get("tasks", trimmed).ok()?.is_some() {
            return Some(true);
        }
    }
    Some(false)
}

/// A `task report` summary whose TASK_REPORT label is mistyped by one
/// character: the normalized summary (the report line requalified to the
/// bound id) plus the label as written, when the typo rule holds. `None`
/// when main already accepts the summary (exact, blank, or plain) or when
/// the typo is refused: the caller then proceeds as on main, with main's
/// sentence.
fn typo_normalized_summary(
    tasks: &crate::task_lifecycle::TaskLifecycle,
    summary: &str,
    task_id: &str,
    project_id: &str,
    reporter: &str,
) -> Result<Option<(String, String)>, WeftonError> {
    if report_payload(summary, task_id).is_some() {
        return Ok(None);
    }
    let Some(line) = report_line(summary) else {
        return Ok(None);
    };
    if super::worker_reply::blank_column(line) {
        return Ok(None);
    }
    let Some(label) = super::worker_reply::line_label(line) else {
        return Ok(None);
    };
    if label == task_id {
        return Ok(None);
    }
    if !super::worker_reply::is_typo_form(label) {
        return Ok(None);
    }
    if !super::worker_reply::is_single_typo(label, task_id) {
        return Ok(None);
    }
    if !sole_open_task(tasks, project_id, reporter, task_id) {
        return Ok(None);
    }
    let trimmed = label.trim();
    if trimmed == task_id {
        return Ok(None);
    }
    match label_is_task_anywhere(tasks, project_id, trimmed) {
        Some(true) | None => return Ok(None),
        Some(false) => {}
    }
    let normalized = super::worker_reply::requalify(summary, line, label, task_id);
    Ok(Some((normalized, label.to_string())))
}

fn clear_answer(stored: &StoredRecord, patch: &mut BTreeMap<String, JsonValue>) {
    for key in ["answerNoChange", "answerBase", "answerOwnerEpoch"] {
        if stored.fields.contains_key(key) {
            put(patch, key, JsonValue::Null);
        }
    }
}

fn report_payload<'a>(summary: &'a str, task_id: &str) -> Option<&'a str> {
    let trimmed = summary.trim();
    if !trimmed.contains(['\r', '\n'])
        && !super::worker_reply::directive_token(super::worker_reply::report_line_text(trimmed))
    {
        return Some(trimmed);
    }
    directive_report_payload(summary, task_id)
        .or_else(|| report_line(summary).and_then(super::worker_reply::blank_column_payload))
}

pub(in super::super) fn directive_report_payload<'a>(
    summary: &'a str,
    task_id: &str,
) -> Option<&'a str> {
    report_line(summary).and_then(|line| {
        line.strip_prefix("TASK_REPORT ")?
            .trim_start_matches([' ', '\t'])
            .strip_prefix(task_id)?
            .strip_prefix(':')
            .map(str::trim)
    })
}

/// The report line of a reply: a line of its own that starts with the directive
/// word, outside code fences and block quotes. It may stand anywhere. A line
/// with a report column (named or blank) wins over a later mention of the word;
/// of two such lines the last one counts.
pub(in super::super) fn report_line(summary: &str) -> Option<&str> {
    let (mut shaped, mut attempt) = (None, None);
    let mut fence: Option<(u8, usize)> = None;
    let mut quoted = false;
    for line in summary.lines() {
        // Four spaces or a tab starts an indented Markdown code block, not a
        // report. Preserve the example rather than interpreting its contents.
        if super::worker_reply::indented_code(line) {
            continue;
        }
        let beginning = line.trim_start();
        if beginning.is_empty() {
            quoted = false;
            continue;
        }
        if let Some(marker @ (b'`' | b'~')) = beginning.bytes().next() {
            let count = beginning.bytes().take_while(|byte| *byte == marker).count();
            if count >= 3 {
                if fence.is_none() {
                    fence = Some((marker, count));
                } else if fence.is_some_and(|(open, length)| open == marker && count >= length)
                    && beginning[count..].trim().is_empty()
                {
                    fence = None;
                }
                quoted = false;
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        // A line directly under a quoted line still belongs to the quote.
        quoted = quoted || beginning.starts_with('>');
        let line = super::worker_reply::report_line_text(line);
        if !quoted && super::worker_reply::directive_token(line) {
            attempt = Some(line);
            // The short line without an id is the form the worker is asked for.
            let short = super::worker_reply::blank_column_payload(line);
            if short.map_or(
                line.starts_with("TASK_REPORT ") && line.contains(':'),
                |payload| !payload.is_empty(),
            ) {
                shaped = Some(line);
            }
        }
    }
    shaped.or(attempt)
}

pub(in super::super) fn partial_status(payload: &str) -> Option<&'static str> {
    let mut words = payload.split_whitespace();
    let first = super::super::worker_reply::typography(words.next()?);
    let (head, attached) = first.split_once([':', '：']).unwrap_or((first, ""));
    let head = super::super::worker_reply::report_word(head);
    if !head.eq_ignore_ascii_case("PARTIAL") {
        return None;
    }
    let next = (!attached.is_empty())
        .then_some(attached)
        .or_else(|| words.next())
        .map(|word| {
            super::super::worker_reply::report_word(
                word.split_once([':', '：']).map_or(word, |(head, _)| head),
            )
        });
    match next {
        Some(word) if word.eq_ignore_ascii_case("BLOCKED") => Some("PARTIAL BLOCKED"),
        Some(word) if word.eq_ignore_ascii_case("STOPPED") => Some("PARTIAL STOPPED"),
        _ => Some("PARTIAL"),
    }
}

#[cfg(target_os = "linux")]
fn completed_head(payload: &str) -> bool {
    payload.split_whitespace().next().is_some_and(|head| {
        let head = super::super::worker_reply::report_word(head);
        head.eq_ignore_ascii_case("done") || head.eq_ignore_ascii_case("complete")
    })
}

/// The shortest commit prefix a report may name; it is compared with the real HEAD.
pub(in super::super) const TIP_MIN: usize = 12;

pub(in super::super) fn report_tip(payload: &str) -> Option<String> {
    let mut fields = payload.split_whitespace();
    let head = super::super::worker_reply::report_word(fields.next()?);
    if !head.eq_ignore_ascii_case("done") && !head.eq_ignore_ascii_case("complete") {
        return None;
    }
    let mut tips = fields.filter_map(super::super::worker_reply::tip_claim);
    let tip = tips.next()?;
    (tips.next().is_none()
        && (TIP_MIN..=40).contains(&tip.len())
        && tip.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then(|| tip.to_ascii_lowercase())
}

#[cfg(not(windows))]
pub(in super::super) fn live_tip(
    tasks: &TaskLifecycle,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<Option<String>, WeftonError> {
    if let Some(tip) = wefton_feature_ports::review_freshness::repair_tip(&task.fields) {
        return Ok(Some(tip.to_owned()));
    }
    let Some(JsonValue::String(assignee)) = task.fields.get("assignee") else {
        return Ok(None);
    };
    let Some(agent) = tasks._state.store().get("agents", assignee)? else {
        return Ok(None);
    };
    if agent.fields.get("projectId") != task.fields.get("projectId") {
        return Ok(None);
    }
    assignee_tip_from(tasks, &agent)
}

// gitrepo-reviewed: assignee_tip_from
pub(in super::super) fn assignee_tip_from(
    tasks: &TaskLifecycle,
    agent: &wefton_state_ports::store::StoredRecord,
) -> Result<Option<String>, WeftonError> {
    #[cfg(not(windows))]
    {
        let live = tasks.git.as_ref().and_then(|git| {
            let cwd = ["worktree", "worktreePath"].into_iter().find_map(|key| {
                match agent.fields.get(key) {
                    Some(JsonValue::String(path)) if std::path::Path::new(path).is_absolute() => {
                        Some(std::path::Path::new(path))
                    }
                    _ => None,
                }
            })?;
            let project = super::super::restack::project_repo(tasks, agent)
                .ok()
                .flatten();
            let verified = super::super::restack::project_verified(tasks, agent)
                .ok()
                .flatten();
            let whose = match project {
                Some(project) => wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                    cwd, verified, &project,
                ),
                None => wefton_foundation::git_repo::GitRepo::wefton_made(),
            };
            git.head_commit(cwd, &whose).ok()
        });
        if live.is_some() {
            return Ok(live);
        }
    }
    #[cfg(windows)]
    let _ = tasks;
    // The worktree copy may not exist yet at assignment time (spawn
    // creates the task before allocating the copy). The agent record's
    // allocation base is host-recorded at allocation and immutable, so
    // it is a verified pin when no live tip can be read yet.
    Ok(match agent.fields.get("base") {
        Some(JsonValue::String(base))
            if base.len() == 40 && base.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
        {
            Some(base.clone())
        }
        _ => None,
    })
}

/// A new commit can leave untracked files for the report to name. An
/// answer at the base still needs a clean folder to prove no work was left.
#[cfg(not(windows))]
// gitrepo-reviewed: seat_commit_state
pub(in crate::task_lifecycle) fn seat_commit_state(
    tasks: &TaskLifecycle,
    task_id: &str,
) -> Result<wefton_feature_ports::messages::SeatCommitState, WeftonError> {
    use wefton_feature_ports::messages::SeatCommitState;
    let Some(git) = tasks.git.as_ref() else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    // The lifecycle is already the task's own project's.
    let store = tasks._state.store();
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    let Some(JsonValue::String(assignee)) = task.fields.get("assignee") else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    let Some(agent) = store.get("agents", assignee)? else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    let base = match task.fields.get("assignedBase") {
        Some(JsonValue::String(b)) if !b.is_empty() => Some(b.as_str()),
        _ => match agent.fields.get("base") {
            Some(JsonValue::String(b)) if !b.is_empty() => Some(b.as_str()),
            _ => None,
        },
    };
    let (Some(base), Some(JsonValue::String(folder))) = (base, agent.fields.get("worktree")) else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    let folder = std::path::Path::new(folder);
    if !folder.is_absolute() {
        return Ok(SeatCommitState::UnknownOrDirty);
    }
    let project = super::super::restack::project_repo(tasks, &task)?;
    let verified = super::super::restack::project_verified(tasks, &task)?;
    let whose = match project {
        Some(project) => super::super::restack::project_repair(
            tasks,
            &task,
            wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(folder, verified, &project),
            &project,
        )?,
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    };
    let env = [("GIT_DIR".to_owned(), ".git".to_owned())]
        .into_iter()
        .collect();
    let status = git.run_git(
        folder,
        &wefton_execution_ports::process::review_git_argv(TaskLifecycle::WORKER_STATUS),
        &env,
        None,
        &whose,
    )?;
    if status.exit_code != 0 {
        return Ok(SeatCommitState::UnknownOrDirty);
    }
    let Ok(paths) = report_guard::status::classify_status(&status.stdout, &|source| {
        folder.join(source).is_file()
    }) else {
        return Ok(SeatCommitState::UnknownOrDirty);
    };
    if paths.tracked_count != 0 {
        return Ok(SeatCommitState::UnknownOrDirty);
    }
    let head = git.head_commit(folder, &whose)?;
    if head != base {
        Ok(SeatCommitState::NewCommit(head))
    } else if paths.untracked_count != 0 {
        Ok(SeatCommitState::UnknownOrDirty)
    } else {
        Ok(SeatCommitState::Unchanged(head))
    }
}

/// Windows has no confined git port here: the worker is asked for the commit.
#[cfg(windows)]
pub(in crate::task_lifecycle) fn seat_commit_state(
    _tasks: &TaskLifecycle,
    _task_id: &str,
) -> Result<wefton_feature_ports::messages::SeatCommitState, WeftonError> {
    Ok(wefton_feature_ports::messages::SeatCommitState::UnknownOrDirty)
}

/// The new commit of its own that the task's assignee folder stands at, with
/// no uncommitted tracked work. Asked through the confined git port.
pub(in crate::task_lifecycle) fn own_new_commit(
    tasks: &TaskLifecycle,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(match seat_commit_state(tasks, task_id)? {
        wefton_feature_ports::messages::SeatCommitState::NewCommit(tip) => Some(tip),
        wefton_feature_ports::messages::SeatCommitState::Unchanged(_)
        | wefton_feature_ports::messages::SeatCommitState::UnknownOrDirty => None,
    })
}

/// Creation-time baseline tip for an assignee, before any task row exists.
pub(in super::super) fn creation_base_tip(
    tasks: &TaskLifecycle,
    project_id: &str,
    assignee: Option<&str>,
    task: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    let Some(assignee) = assignee else {
        return Ok(None);
    };
    if let Some(stand) = super::super::SEAT_STAND.get() {
        stand(
            tasks._state.store(),
            &tasks.report_root,
            &tasks._clock,
            project_id,
            assignee,
            task,
        )?;
    }
    let Some(agent) = tasks._state.store().get("agents", assignee)? else {
        return Ok(None);
    };
    if agent.fields.get("projectId") != Some(&JsonValue::String(project_id.into())) {
        return Ok(None);
    }
    assignee_tip_from(tasks, &agent)
}

#[cfg(windows)]
pub(in super::super) fn live_tip(
    tasks: &TaskLifecycle,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<Option<String>, WeftonError> {
    if !matches!(task.fields.get("winCandidate"), Some(JsonValue::Object(_))) {
        return Ok(None);
    }
    Ok(Some(
        report_guard::native::verified(tasks, &decode_record(task)?, task)?.tip,
    ))
}

pub(in super::super) fn report_task_checked(
    tasks: &TaskLifecycle,
    task_id: &str,
    request: &TaskReportRequest,
    carried: u64,
    commit: Option<wefton_feature_ports::messages::WorkerReportCommit<'_>>,
    source: Option<wefton_feature_ports::launch_judge::ReportRun<'_>>,
) -> Result<TaskRecord, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    use wefton_state_ports::store::{again_on_conflict, project_command};

    let store = tasks._state.store();
    // Direct task reports from a mod can bypass worker reply classification.
    let converted = request
        .summary
        .as_deref()
        .filter(|summary| {
            report_line(summary).is_none() || report_payload(summary, task_id).is_some()
        })
        .and_then(|summary| super::worker_reply::scope_report(summary, task_id))
        .map(|summary| TaskReportRequest {
            summary: Some(summary),
            ..request.clone()
        });
    let request = converted.as_ref().unwrap_or(request);
    let may_be_partial = request.summary.as_deref().is_some_and(|summary| {
        report_payload(summary, task_id)
            .and_then(partial_status)
            .is_some()
            || report_line(summary)
                .and_then(|line| line.split_once(':'))
                .and_then(|(_, payload)| partial_status(payload.trim()))
                .is_some()
    });
    if may_be_partial && let Some(row) = store.get(TASKS, task_id)? {
        let project = decode_record(&row)?.project_id;
        let mut refused = None;
        let result = project_command(store, &project, false, || {
            refused = None;
            match report_attempt(
                tasks,
                task_id,
                request,
                carried,
                commit,
                true,
                &ReportPreparation::default(),
                &mut Default::default(),
            ) {
                Ok(outcome) => Ok(outcome),
                Err(CheckError::Refused(error)) => {
                    let cause = error.error().clone();
                    refused = Some(error);
                    Err(cause)
                }
                Err(CheckError::Machine(error)) => Err(error),
            }
        });
        match result {
            Ok(ReportCommit::Deferred) => {}
            Ok(committed) => return finish_report(tasks, task_id, request, committed),
            Err(error) => {
                return Err(match refused {
                    Some(refusal) if refusal.error() == &error => CheckError::Refused(refusal),
                    _ => CheckError::Machine(error),
                });
            }
        }
    }
    let mut prepared = ReportPreparation {
        source,
        ..Default::default()
    };
    // Preparation can suspend a decision. Each suspension releases the
    // project lock before running the external operation.
    for _ in 0..8 {
        let committed = again_on_conflict(store, |attempt| {
            report_attempt(
                tasks, task_id, request, carried, commit, false, &prepared, attempt,
            )
        })?;
        match committed {
            ReportCommit::Prepare(step) => match *step {
                #[cfg(any(windows, all(test, target_os = "linux")))]
                PrepareReport::Collect {
                    task,
                    worker,
                    revision,
                    claim,
                } => {
                    prepared.candidate = Some(report_guard::native::prepare(
                        tasks,
                        &task,
                        &worker,
                        revision,
                        claim.as_deref(),
                    )?);
                }
                #[cfg(any(windows, all(test, target_os = "linux")))]
                PrepareReport::Move(revision) => {
                    prepared
                        .candidate
                        .as_mut()
                        .expect("a collected candidate")
                        .move_to_revision(tasks, revision)?;
                }
                PrepareReport::Precheck {
                    input,
                    state,
                    owner_epoch,
                } => {
                    prepared.precheck =
                        Some(run_report_precheck(tasks, input, state, owner_epoch)?);
                }
            },
            committed => {
                #[cfg(any(windows, all(test, target_os = "linux")))]
                if let (ReportCommit::Done(record), Some(candidate)) =
                    (&committed, prepared.candidate)
                    && record.report_revision == candidate.revision()
                {
                    candidate.registered();
                }
                return finish_report(tasks, task_id, request, committed);
            }
        }
    }
    Err(CheckError::Machine(refuse_detail(
        ErrorCode::Conflict,
        "The report revision kept changing; report again / 回報修訂版持續變更，請再次回報".into(),
        "reason",
        JsonValue::String("record_contention".into()),
    )))
}

use wefton_feature_ports::review::{PrecheckVerifyInput, PrecheckVerifyOutput};

#[derive(Default)]
struct ReportPreparation<'a> {
    source: Option<wefton_feature_ports::launch_judge::ReportRun<'a>>,
    #[cfg(any(windows, all(test, target_os = "linux")))]
    candidate: Option<report_guard::native::PreparedCandidate>,
    precheck: Option<CheckedPrecheck>,
}

struct CheckedPrecheck {
    input: PrecheckVerifyInput,
    decision: Option<PrecheckVerifyOutput>,
}

enum PrepareReport {
    #[cfg(any(windows, all(test, target_os = "linux")))]
    Collect {
        task: Box<TaskRecord>,
        worker: wefton_state_ports::store::StoredRecord,
        revision: u64,
        claim: Option<String>,
    },
    #[cfg(any(windows, all(test, target_os = "linux")))]
    Move(u64),
    Precheck {
        input: PrecheckVerifyInput,
        state: TaskState,
        owner_epoch: Option<JsonValue>,
    },
}

fn run_report_precheck(
    tasks: &TaskLifecycle,
    input: PrecheckVerifyInput,
    state: TaskState,
    owner_epoch: Option<JsonValue>,
) -> Result<CheckedPrecheck, wefton_feature_ports::CheckError> {
    let before = precheck_barrier::current_policy_digest(tasks, &input.project_id)?;
    let mut decision = tasks._review.verify_precheck_before_report(&input).ok();
    if let Some(decision) = decision.as_mut()
        && !decision.checked
        && decision.policy_digest.is_empty()
    {
        decision.policy_digest = before;
    }
    let lock = project_lock(tasks, &input.project_id)?;
    let stored = load_stored(tasks, &input.task_id)?;
    let task = decode_record(&stored)?;
    let writer = report_guard::writer(tasks, &task)?;
    #[cfg(target_os = "linux")]
    let tip_changed = {
        #[cfg(test)]
        let native = report_guard::native::uses_candidate(tasks);
        #[cfg(not(test))]
        let native = false;
        if let Some(worker) = writer.as_ref().filter(|_| !native) {
            report_guard::clean_tip(tasks, worker, &stored, false, None)? != input.tip
        } else {
            false
        }
    };
    #[cfg(not(target_os = "linux"))]
    let tip_changed = false;
    if task.state != state
        || task.assignee.as_deref() != agent_id_of(&input.actor)
        || task.report_revision.checked_add(1) != Some(input.intended_report_revision)
        || stored.fields.get("ownerEpoch") != owner_epoch.as_ref()
        || wefton_feature_ports::required_checks::return_blocks_report(&stored.fields)
        || writer.is_none()
        || tip_changed
    {
        return Err(wefton_feature_ports::CheckError::refused(
            &stored,
            refuse_detail(
                ErrorCode::Conflict,
                "The task changed while its checks ran; look at it and report again / 檢查執行期間任務已變更，請查看後重新回報".into(),
                "reason",
                JsonValue::String("precheck_input_changed".into()),
            ),
        ));
    }
    if let Some(used) = &decision
        && !precheck_barrier::input_still_matches(
            tasks,
            &stored,
            &task,
            writer.as_ref(),
            &input,
            used,
            Some(&input.tip),
        )?
    {
        drop(lock);
        let _ = tasks
            ._review
            .invalidate_precheck_receipts(&task.project_id, &task.id);
        decision = None;
    }
    Ok(CheckedPrecheck { input, decision })
}

enum ReportCommit {
    Done(TaskRecord),
    Partial {
        record: TaskRecord,
        blocked: bool,
        deferred_audit: Option<wefton_state_ports::audit::SanitizedAuditEvent>,
    },
    Deferred,
    Prepare(Box<PrepareReport>),
}

fn finish_report(
    tasks: &TaskLifecycle,
    task_id: &str,
    request: &TaskReportRequest,
    committed: ReportCommit,
) -> Result<TaskRecord, wefton_feature_ports::CheckError> {
    match committed {
        ReportCommit::Done(record) => Ok(record),
        ReportCommit::Partial {
            record,
            blocked,
            deferred_audit,
        } => {
            if let Some(event) = deferred_audit {
                tasks._state.audit().append(&event, &mut |_| {})?;
            }
            after_partial_report(tasks, task_id, &request.actor, &record, blocked)?;
            Ok(record)
        }
        ReportCommit::Deferred | ReportCommit::Prepare(_) => {
            unreachable!("only a completed report reaches finish_report")
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn report_attempt(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _request: &crate::task_lifecycle::TaskReportRequest,
    carried: u64,
    _commit: Option<wefton_feature_ports::messages::WorkerReportCommit<'_>>,
    partial_only: bool,
    prepared: &ReportPreparation<'_>,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<ReportCommit, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    if _request.artifacts.len() > MAX_REPORT_ITEMS
        || _request
            .artifacts
            .iter()
            .any(|item| !matches!(item, JsonValue::Object(_)))
    {
        return Err(CheckError::refused(
            &_request.artifacts.len(),
            invalid(&format!(
                "artifacts must be an array of at most {MAX_REPORT_ITEMS} objects"
            )),
        ));
    }
    if _request.checks.len() > MAX_REPORT_ITEMS
        || _request
            .checks
            .iter()
            .any(|item| !matches!(item, JsonValue::Object(_)))
    {
        return Err(CheckError::refused(
            &_request.checks.len(),
            invalid(&format!(
                "checks must be an array of at most {MAX_REPORT_ITEMS} objects"
            )),
        ));
    }
    let stored = match _tasks._state.store().get(TASKS, _task_id) {
        Ok(Some(record)) => record,
        Ok(None) => {
            if is_human(&_request.actor) {
                return Err(CheckError::refused(
                    _task_id,
                    refuse_detail(
                        ErrorCode::NotFound,
                        "task not found".to_string(),
                        "id",
                        JsonValue::String(_task_id.to_string()),
                    ),
                ));
            }
            return Err(CheckError::refused(
                _task_id,
                refuse_detail(
                    ErrorCode::Forbidden,
                    "task.report is not permitted for this principal".to_string(),
                    "action",
                    JsonValue::String("task.report".to_string()),
                ),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let project_id = decode_record(&stored)?.project_id;
    let lock = project_lock(_tasks, &project_id)?;
    let stored = load_stored(_tasks, _task_id)?;
    let task = decode_record(&stored)?;
    let admitted = is_human(&_request.actor)
        || _tasks
            ._agents
            .roster(&task.project_id)?
            .into_iter()
            .any(|entry| {
                entry.project_id == task.project_id
                    && entry.agent_id.as_deref() == agent_id_of(&_request.actor)
            });
    if !admitted {
        return Err(CheckError::refused(
            &admitted,
            refuse_detail(
                ErrorCode::Forbidden,
                "task.report is not permitted for this principal".to_string(),
                "action",
                JsonValue::String("task.report".to_string()),
            ),
        ));
    }
    let Some(reporter) = agent_id_of(&_request.actor) else {
        return Err(CheckError::refused(
            &_request.actor,
            refuse_detail(
                ErrorCode::Forbidden,
                "only the assignee may report this task".to_string(),
                "taskId",
                JsonValue::String(_task_id.to_string()),
            ),
        ));
    };
    if let Err(mut error) = wefton_task_rules::task_authority::check_task_owner(
        task.assignee.as_deref(),
        reporter,
        stored.fields.get("ownerEpoch"),
        carried,
    ) {
        let details = BTreeMap::from([
            ("task".into(), JsonValue::String(_task_id.into())),
            ("actor".into(), JsonValue::String(_request.actor.clone())),
            (
                "carriedEpoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(carried)),
            ),
            (
                "ownerEpoch".into(),
                stored
                    .fields
                    .get("ownerEpoch")
                    .cloned()
                    .unwrap_or(JsonValue::Number(JsonNumber::Unsigned(0))),
            ),
        ]);
        audit_task_details(
            _tasks,
            &_request.actor,
            "task.report_fenced",
            &task,
            &JsonValue::Object(details),
        )?;
        error
            .details
            .insert("taskId".into(), JsonValue::String(_task_id.into()));
        return Err(CheckError::refused(&stored, error));
    }
    if wefton_feature_ports::required_checks::return_blocks_report(&stored.fields) {
        let message = if wefton_feature_ports::required_checks::at_return_limit(&stored.fields) {
            "The rework limit is reached and its notice has not yet been delivered; ask the project leader to review the failed checks and use `task waive-checks` if appropriate / 已達重工上限，通知尚未送達；請專案負責人檢視失敗的檢查，並在適當時使用 `task waive-checks`"
        } else {
            "The previous required-check return is still being queued / 上次必要檢查的退回通知仍在排隊等候傳送"
        };
        return Err(CheckError::refused(
            &stored,
            refuse_detail(
                ErrorCode::Conflict,
                message.into(),
                "reason",
                JsonValue::String("required_check_return_pending".into()),
            ),
        ));
    }
    // A report held only because its checks could not run is open to a new one.
    let held_unavailable = task.state == TaskState::Reported
        && wefton_feature_ports::required_checks::unavailable_only(
            &project_check_policy(_tasks, &task.project_id)?,
            &stored.fields,
            &task.project_id,
        );
    let payload = _request
        .summary
        .as_deref()
        .and_then(|summary| report_payload(summary, _task_id));
    let claimed = payload.and_then(report_tip);
    // A new worker revision supersedes the current split review, including
    // parts waiting for an export or for a fresh reviewer. The same tip is
    // still handled as an idempotent replay below.
    let split_review = task.state == TaskState::Reported
        && stored.fields.contains_key("reviewPartsRevision")
        && stored.fields.get("reviewPartsRevision") == stored.fields.get("reportRevision")
        && matches!(stored.fields.get("reviewParts"), Some(JsonValue::Object(parts)) if !parts.is_empty());
    // Linux reports can omit a tip; read the assigned branch rather than
    // treating the optional claim as the identity of the new report.
    #[cfg(target_os = "linux")]
    let split_tip = if split_review {
        report_guard::writer(_tasks, &task)?
            .as_ref()
            .map(|worker| report_guard::clean_tip(_tasks, worker, &stored, false, None))
            .transpose()?
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let split_tip: Option<String> = None;
    let report_tip = split_tip.as_deref().or(claimed.as_deref());
    let same_tip = report_tip.is_some_and(|tip| matches!(stored.fields.get("tip"), Some(JsonValue::String(current)) if current.starts_with(tip)));
    let held_split_review = split_review && report_tip.is_some() && !same_tip;
    use wefton_feature_ports::review_freshness as freshness;
    let pending_repair =
        task.state == TaskState::Reported && freshness::repair_confirmation_pending(&stored.fields);
    let repair_correction = if pending_repair {
        let store = _tasks._state.store();
        let deadline = wefton_feature_ports::required_checks::number(
            &stored.fields,
            freshness::REPAIR_DEADLINE,
        );
        let asked = freshness::repair_confirmation_request(&stored.fields)
            .map(|id| store.get("messages", &id))
            .transpose()?
            .flatten();
        let reason = _request.summary.as_deref().is_some_and(|summary| {
            let directive = report_line(summary);
            summary
                .lines()
                .any(|line| !line.trim().is_empty() && Some(line.trim()) != directive)
                || payload.is_some_and(|text| {
                    text.split_whitespace()
                        .skip(1)
                        .any(|word| super::worker_reply::tip_claim(word).is_none())
                })
        });
        let can_correct = !partial_only
            && deadline.is_some_and(|deadline| now_ms(_tasks) < deadline)
            && asked.as_ref().is_some_and(|row| {
                row.fields.get("to") == Some(&JsonValue::String(reporter.into()))
                    && row.fields.get("task_id") == Some(&JsonValue::String(_task_id.into()))
                    && matches!(row.fields.get("delivery_state"),
                        Some(JsonValue::String(state)) if matches!(state.as_str(), "ROUTED" | "INJECTED" | "ACKNOWLEDGED"))
            })
            && claimed.is_some() && reason;
        if !can_correct {
            return Err(CheckError::refused(
                &stored,
                refuse_detail(
                    ErrorCode::Conflict,
                    "Answer the repair question with CONFIRM, or report your new commit and the reason / 請回覆修補問題 CONFIRM，或回報新的提交並說明原因".into(),
                    "reason",
                    JsonValue::String("repair_confirmation_pending".into()),
                ),
            ));
        }
        true
    } else {
        false
    };
    // A report of a task with a waiting word of the leader for this
    // task does not count as finished: the worker gets the word in the
    // same conversation and reports again. Partial reports are not
    // finished reports and pass.
    let partial_attempt = _request.summary.as_deref().is_some_and(|summary| {
        report_payload(summary, _task_id)
            .and_then(partial_status)
            .is_some()
            || report_line(summary)
                .and_then(|line| line.split_once(':'))
                .and_then(|(_, text)| partial_status(text.trim()))
                .is_some()
    });
    if !partial_only && !partial_attempt {
        let waiting = crate::task_message::leader_words_waiting(
            _tasks._state.store(),
            &project_id,
            _task_id,
        )?;
        if !waiting.is_empty() {
            let count = waiting.len();
            let noun = if count == 1 { "word" } else { "words" };
            return Err(CheckError::refused(
                &stored,
                refuse_detail(
                    ErrorCode::Conflict,
                    format!(
                        "The leader's {count} {noun} for task {_task_id} still wait; the worker gets them in the same conversation and reports again / 領導者對任務 {_task_id} 還有 {count} 則指示未讀；工作者會在同一個對話中收到並重新回報"
                    ),
                    "reason",
                    JsonValue::String("leader_words_waiting".into()),
                ),
            ));
        }
    }
    if !held_unavailable
        && !held_split_review
        && !repair_correction
        && !matches!(task.state, TaskState::Assigned | TaskState::InProgress)
    {
        #[cfg(target_os = "linux")]
        if task.state == TaskState::Reported
            && claimed.is_some()
            && wefton_feature_ports::review_freshness::repair_tip(&stored.fields).is_some()
            && let Some(worker) = report_guard::writer(_tasks, &task)?
        {
            report_guard::clean_tip(_tasks, &worker, &stored, false, None)?;
        }
        // The same report again is always welcome: a failure between the
        // task commit and the trailing audit leaves
        // a REPORTED task with work missing. A re-report of the same tip
        // finishes what is missing and does nothing twice: the audit event
        // carries the report's id as its key, and
        // the revision never moves.
        if task.state == TaskState::Reported && same_tip {
            let (_, event) = super::super::report_audit_event(&_request.actor, &task, None)?;
            match _tasks._state.audit().append(&event, &mut |_| {}) {
                Ok(_) => {}
                // The same key with different bytes: the report's audit
                // is already there from the original actor. Tolerated.
                Err(error)
                    if error.details.get("reason")
                        == Some(&JsonValue::String("audit_key_collision".into())) => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(ReportCommit::Done(task));
        }
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("task_report_task_closed".to_string()),
        );
        details.insert(
            "taskId".to_string(),
            JsonValue::String(_task_id.to_string()),
        );
        details.insert(
            "state".to_string(),
            JsonValue::String(state_text(&task.state).to_string()),
        );
        let retry_tip = if task.state == TaskState::Reported
            && claimed.is_none()
            && payload.is_some_and(|text| {
                !text
                    .split_whitespace()
                    .any(|word| super::worker_reply::tip_claim(word).is_some())
            }) {
            match stored.fields.get("tip") {
                Some(JsonValue::String(tip))
                    if tip.len() == 40 && tip.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    Some(tip.as_str())
                }
                _ => None,
            }
        } else {
            None
        };
        let message = if let Some(tip) = retry_tip {
            format!(
                "task {_task_id} is already reported. If retrying the same report, include tip={tip} to finish its replay / 任務 {_task_id} 已回報；若要重試相同的回報，請加入 tip={tip} 以完成重播"
            )
        } else {
            format!(
                "task {_task_id} is {}; a report requires an open assignment",
                state_text(&task.state)
            )
        };
        return Err(CheckError::refused(
            &stored,
            WeftonError {
                code: ErrorCode::InvalidTransition,
                message,
                details,
            },
        ));
    }
    let next_revision = || {
        task.report_revision.checked_add(1).ok_or_else(|| {
            CheckError::refused(
                &task.report_revision,
                invalid("report revision is out of range"),
            )
        })
    };
    // The label as written travels typed from the reply classifier (a row
    // label or an accepted mistype). The channel path (`task report`) carries
    // none: a mistyped label is normalized here when the typo rule holds.
    let (effective_summary, effective_written): (Option<String>, Option<String>) =
        if _request.written_label.is_some() {
            (_request.summary.clone(), _request.written_label.clone())
        } else if let Some(summary) = _request.summary.as_deref() {
            match typo_normalized_summary(_tasks, summary, _task_id, &project_id, reporter)? {
                Some((normalized, written)) => (Some(normalized), Some(written)),
                None => (_request.summary.clone(), None),
            }
        } else {
            (None, None)
        };
    // The Linux guard appends the tip note below; other platforms file the
    // summary as carried.
    #[cfg(target_os = "linux")]
    let mut effective_summary = effective_summary;
    let effective_written_deref = effective_written.as_deref();
    let payload = effective_summary
        .as_deref()
        .and_then(|summary| report_payload(summary, _task_id));
    if let Some(summary) = effective_summary.as_ref() {
        let trimmed = payload.unwrap_or_else(|| summary.trim());
        if let Some(status) = partial_status(trimmed) {
            let mut patch = BTreeMap::new();
            // Only a named blocker (PARTIAL BLOCKED /
            // PARTIAL STOPPED) parks the task as blocked. A bare PARTIAL with
            // no named blocker stays open and is recorded as a contract
            // breach in the audit.
            let named_blocker = status != "PARTIAL";
            let scrubbed = JsonValue::String(wefton_foundation::redact::scrub_secrets(
                summary,
                &wefton_foundation::redact::held_value_registry(),
            ));
            // Retrying the same pending scope question cannot spend a second hop.
            if task.blocked
                && named_blocker
                && wefton_feature_ports::task_wait::too_big(trimmed)
                && stored.fields.get("reportedBy") == Some(&JsonValue::String(reporter.to_string()))
                && let Some(JsonValue::Object(previous)) = stored.fields.get("partialReport")
                && previous.get("summary") == Some(&scrubbed)
                && previous.get("artifacts") == Some(&JsonValue::Array(_request.artifacts.clone()))
                && previous.get("checks") == Some(&JsonValue::Array(_request.checks.clone()))
            {
                return Ok(ReportCommit::Done(task));
            }
            put(&mut patch, "blocked", JsonValue::Bool(named_blocker));
            // A new report supersedes the stored question: a named blocker
            // carries the new one in the partial report, and a bare PARTIAL
            // means the worker moved on. Either way the old one must not
            // linger and mask the new state on every surface (T3).
            put(&mut patch, "lastBlocker", JsonValue::Null);
            // Who filed this report: `task show` and `runner status` name a
            // task whose assignee is no longer its reporter.
            put(
                &mut patch,
                "reportedBy",
                JsonValue::String(reporter.to_string()),
            );
            // A partial from the new holder supersedes the previous answer
            // even though the task stays open and retains its last summary.
            clear_answer(&stored, &mut patch);
            #[cfg(target_os = "linux")]
            let partial_revision = next_revision()?;
            #[cfg(target_os = "linux")]
            put(
                &mut patch,
                "reportRevision",
                JsonValue::Number(JsonNumber::Unsigned(partial_revision)),
            );
            #[cfg(windows)]
            if matches!(
                stored.fields.get("winCandidate"),
                Some(JsonValue::Object(_))
            ) {
                put(&mut patch, "winCandidate", JsonValue::Null);
                put(&mut patch, "tip", JsonValue::Null);
            }
            put(
                &mut patch,
                "partialReport",
                JsonValue::Object(BTreeMap::from([
                    ("status".into(), JsonValue::String(status.into())),
                    ("summary".into(), scrubbed),
                    (
                        "artifacts".into(),
                        JsonValue::Array(_request.artifacts.clone()),
                    ),
                    ("checks".into(), JsonValue::Array(_request.checks.clone())),
                    ("at".into(), stamp(_tasks)?),
                ])),
            );
            // Machine turn outcome plus the progress
            // record. A worker report advances the hop counter and the
            // progress fingerprint; it can never reset either. The hop budget
            // itself is only consumed here, one hop per recorded turn, and
            // never by environment events (which record no turn outcome).
            let mut guard = loopguard::read(&stored.fields);
            let lines = loopguard::check_lines(summary);
            let tip = live_tip(_tasks, &stored).ok().flatten();
            let fingerprint = loopguard::fingerprint(
                tip.as_deref(),
                &lines,
                &_request.checks,
                &_request.artifacts,
            );
            let previous = guard
                .last_fingerprint
                .clone()
                .unwrap_or_else(|| guard.base_fingerprint.clone());
            let progress = fingerprint != previous;
            guard.last_fingerprint = Some(fingerprint);
            let turn_outcome = if named_blocker {
                TurnOutcomeV1::Blocked
            } else {
                TurnOutcomeV1::Partial
            };
            guard.last_outcome = Some(turn_outcome);
            guard.hops_used = guard.hops_used.saturating_add(1);
            if progress {
                guard.no_progress_turns = 0;
            } else {
                guard.no_progress_turns = guard.no_progress_turns.saturating_add(1);
            }
            put(&mut patch, loopguard::FIELD, loopguard::encode(&guard));
            put(
                &mut patch,
                loopguard::OUTCOME_FIELD,
                JsonValue::String(loopguard::outcome_text(turn_outcome).into()),
            );
            let store = _tasks._state.store();
            let (record, deferred_audit) =
                if _tasks.stall_results || store.protected_audit_batches().is_some() {
                    let result = attempt.write(super::super::n01_audit::commit_report(
                        _tasks,
                        stored,
                        patch,
                        &task,
                        &_request.actor,
                        true,
                        &[],
                        effective_written_deref,
                    ))?;
                    (result, None)
                } else {
                    // Ports that leave audit obligations for a later relay
                    // publish the partial event after the task commit.
                    let mut data = BTreeMap::new();
                    insert_written_label(&mut data, effective_written_deref);
                    let event = task_event(
                        &_request.actor,
                        "task.report_partial",
                        &task,
                        &JsonValue::Object(data),
                    )?;
                    let written =
                        attempt.write(patch_stored(_tasks, _task_id, stored.version, patch))?;
                    (decode_record(&written)?, Some(event))
                };
            return Ok(ReportCommit::Partial {
                record,
                blocked: named_blocker,
                deferred_audit,
            });
        }
    }
    if partial_only {
        return Ok(ReportCommit::Deferred);
    }
    let next_revision = next_revision()?;
    #[cfg(not(target_os = "linux"))]
    report_guard::require_supported_checks(_tasks, &task)?;
    let writer = report_guard::writer(_tasks, &task)?;
    #[cfg(any(windows, all(test, target_os = "linux")))]
    let candidate = if let Some(worker) = writer.as_ref()
        && report_guard::native::uses_candidate(_tasks)
    {
        let Some(candidate) = &prepared.candidate else {
            return Ok(ReportCommit::Prepare(Box::new(PrepareReport::Collect {
                task: Box::new(task),
                worker: worker.clone(),
                revision: next_revision,
                claim: claimed,
            })));
        };
        candidate.check_assignment(&task, worker, claimed.as_deref())?;
        if candidate.revision() != next_revision {
            return Ok(ReportCommit::Prepare(Box::new(PrepareReport::Move(
                next_revision,
            ))));
        }
        Some(candidate)
    } else {
        None
    };
    #[cfg(any(windows, all(test, target_os = "linux")))]
    let candidate_tip = candidate.map(|candidate| candidate.tip().to_owned());
    #[cfg(not(any(windows, all(test, target_os = "linux"))))]
    let candidate_tip: Option<String> = None;
    // The Linux turn's observation supplies the tip. The guard verifies the
    // assigned branch against it without adopting a newer commit.
    #[cfg(target_os = "linux")]
    use wefton_feature_ports::messages::WorkerReportCommit;
    #[cfg(target_os = "linux")]
    let expected = match _commit {
        Some(WorkerReportCommit::Observed(tip)) => Some(tip),
        _ => None,
    };
    #[cfg(target_os = "linux")]
    let completed = payload.is_some_and(completed_head);
    #[cfg(target_os = "linux")]
    let malformed_claim = _commit.is_none()
        && claimed.is_none()
        && payload.is_some_and(|payload| {
            payload
                .split_whitespace()
                .any(|word| super::super::worker_reply::tip_claim(word).is_some())
        });
    #[cfg(target_os = "linux")]
    let answer_no_change_requested = _request.artifacts.iter().any(|artifact| {
        matches!(artifact, JsonValue::Object(fields)
            if fields.get("kind") == Some(&JsonValue::String("answer_no_change".into()))
                && matches!(fields.get("path"), Some(JsonValue::String(p)) if !p.is_empty()))
    });
    #[cfg(target_os = "linux")]
    let mut answer_base = None;
    #[cfg(target_os = "linux")]
    let guarded_tip = if candidate_tip.is_some() {
        candidate_tip
    } else {
        writer
            .as_ref()
            .map(|worker| {
                let enforce_clean = prepared.precheck.as_ref().is_none_or(|checked| {
                    report_guard::worker_path(worker) != Some(checked.input.worktree_path.as_path())
                });
                // Only a completed report files the seat's commit: a blocker, a
                // status word or a line for another task is no completion.
                if !completed {
                    return Err(CheckError::refused(
                        &completed,
                        report_guard::refuse(
                            ErrorCode::Conflict,
                            "worker_report_status_unsupported",
                            "Only a report that begins with done or COMPLETE finishes the task; use PARTIAL or PARTIAL BLOCKED otherwise / 只有以 done 或 COMPLETE 開頭的回報才算完成；其他情形請用 PARTIAL 或 PARTIAL BLOCKED",
                        ),
                    ));
                }
                let report_guard::SeatTip {
                    tip: branch_tip,
                    cache_leftovers,
                    untracked_shown,
                    untracked_count,
                } = report_guard::clean_tip_counted(
                    _tasks,
                    worker,
                    &stored,
                    enforce_clean,
                    expected,
                )?;
                let tip = expected.map_or(branch_tip, str::to_owned);
                let base_tip = stored
                    .fields
                    .get("assignedBase")
                    .and_then(|v| match v {
                        JsonValue::String(s) if !s.is_empty() => Some(s.as_str()),
                        _ => None,
                    })
                    .or_else(|| report_guard::string(&worker.fields, "base"));
                if answer_no_change_requested
                    && base_tip == Some(tip.as_str())
                    && super::super::claims_nothing_to_commit(
                        effective_summary.as_deref().unwrap_or(""),
                    )
                {
                    answer_base = Some(tip);
                    return Ok::<Option<String>, CheckError>(None);
                }
                if malformed_claim
                    || matches!(_commit, Some(WorkerReportCommit::Claimed(claim)) if !tip.starts_with(claim))
                {
                    return Err(CheckError::refused(
                        &claimed,
                        report_guard::refuse(
                            ErrorCode::Conflict,
                            "report_tip_mismatch",
                            &format!(
                                "Report with TASK_REPORT {_task_id}: COMPLETE after committing your work / 提交成果後，請以 TASK_REPORT {_task_id}: COMPLETE 回報"
                            ),
                        ),
                    ));
                }
                if let Some(note) = report_guard::claim_note(claimed.as_deref(), &tip) {
                    // The commit the seat was given is no work of its own.
                    if report_guard::string(&worker.fields, "base") == Some(tip.as_str()) {
                        return Err(CheckError::refused(
                            &tip,
                            report_guard::refuse(
                                ErrorCode::Conflict,
                                "worker_complete_tip_missing",
                                "The seat has no commit of its own. Commit the work, then report again / 工作區沒有自己的新提交，請先提交成果再回報",
                            ),
                        ));
                    }
                    match effective_summary.as_mut() {
                        Some(summary) => {
                            summary.push('\n');
                            summary.push_str(&note);
                        }
                        None => effective_summary = Some(note),
                    }
                }
                if cache_leftovers > 0 {
                    // Proven caches stay behind and are not in the commit:
                    // the filed report (and so `task show`) names them.
                    let noun = if cache_leftovers == 1 { "file" } else { "files" };
                    let note = format!(
                        "not taken along: {cache_leftovers} cache {noun} of Python / 未一併帶走：{cache_leftovers} 個 Python 快取檔案"
                    );
                    match effective_summary.as_mut() {
                        Some(summary) => {
                            summary.push('\n');
                            summary.push_str(&note);
                        }
                        None => effective_summary = Some(note),
                    }
                }
                if !untracked_shown.is_empty() {
                    // Untracked files stay behind and are not in the commit:
                    // the filed report (and so `task show`) names them, at
                    // most five on one line.
                    let mut names = untracked_shown.join(", ");
                    if untracked_count > untracked_shown.len() {
                        names.push_str(&format!(
                            ", and {} more",
                            untracked_count - untracked_shown.len()
                        ));
                    }
                    let note = format!("not committed: {names} / 未提交：{names}");
                    match effective_summary.as_mut() {
                        Some(summary) => {
                            summary.push('\n');
                            summary.push_str(&note);
                        }
                        None => effective_summary = Some(note),
                    }
                }
                report_guard::hidden::require_untouched(_tasks, &task, worker, &tip)?;
                Ok::<Option<String>, CheckError>(Some(tip))
            })
            .transpose()?
            .flatten()
    };
    #[cfg(not(target_os = "linux"))]
    let guarded_tip = candidate_tip;
    #[cfg(not(any(windows, target_os = "linux")))]
    if writer.is_some() {
        return Err(CheckError::refused(
            "unsupported_platform",
            report_guard::refuse(
                ErrorCode::Unsupported,
                "worktree_guard_unsupported",
                "A completed write report cannot be verified on this platform",
            ),
        ));
    }
    report_guard::require_new_commit(
        &stored.fields.clone().into_iter().collect(),
        guarded_tip.as_deref().or(claimed.as_deref()),
    )?;
    // A precheck receipt is useful only for the candidate and policy it checked.
    let precheck_decision =
        if let Some((writer_ref, tip)) = writer.as_ref().zip(guarded_tip.as_deref()) {
            if let Some(CheckedPrecheck { input, decision }) = &prepared.precheck {
                match decision {
                    Some(used)
                        if precheck_barrier::input_still_matches(
                            _tasks,
                            &stored,
                            &task,
                            Some(writer_ref),
                            input,
                            used,
                            Some(tip),
                        )? =>
                    {
                        Some(used.clone())
                    }
                    _ => None,
                }
            } else {
                #[cfg(any(windows, all(test, target_os = "linux")))]
                let candidate_digest = if let Some(candidate) = candidate {
                    wefton_foundation::core_error::canonical_body_digest(&candidate.evidence())
                        .ok()
                        .map(|(_, hash)| hash)
                } else {
                    Some(tip.to_owned())
                };
                #[cfg(not(any(windows, all(test, target_os = "linux"))))]
                let candidate_digest = Some(tip.to_owned());
                let input = precheck_barrier::build_verify_input(
                    _tasks,
                    &stored,
                    &task,
                    writer_ref,
                    &_request.actor,
                    next_revision,
                    tip,
                    candidate_digest,
                )?;
                return Ok(ReportCommit::Prepare(Box::new(PrepareReport::Precheck {
                    input,
                    state: task.state,
                    owner_epoch: stored.fields.get("ownerEpoch").cloned(),
                })));
            }
        } else {
            None
        };
    let _lock = lock;
    let mut patch = BTreeMap::new();
    put_state(_tasks, &mut patch, "REPORTED")?;
    #[cfg(any(windows, all(test, target_os = "linux")))]
    if let Some(candidate) = candidate {
        put(&mut patch, "winCandidate", candidate.evidence());
    } else if stored.fields.contains_key("winCandidate") {
        put(&mut patch, "winCandidate", JsonValue::Null);
    }
    put(
        &mut patch,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(next_revision)),
    );
    // Who filed this report: `task show` and `runner status` name a
    // task whose assignee is no longer its reporter.
    put(
        &mut patch,
        "reportedBy",
        JsonValue::String(reporter.to_string()),
    );
    use wefton_feature_ports::launch_judge::{REPORT_RUNS, report_run_ref};
    let reference = prepared
        .source
        .map(|source| report_run_ref(_tasks._state.store(), &project_id, reporter, source))
        .transpose()?
        .flatten();
    if reference.is_some() || stored.fields.contains_key(REPORT_RUNS) {
        let mut refs = match stored.fields.get(REPORT_RUNS) {
            Some(JsonValue::Object(refs)) => refs.clone(),
            _ => BTreeMap::new(),
        };
        if let Some(reference) = reference {
            refs.insert(reporter.into(), JsonValue::String(reference));
        } else {
            refs.remove(reporter);
        }
        put(&mut patch, REPORT_RUNS, JsonValue::Object(refs));
    }
    put(&mut patch, "blocked", JsonValue::Bool(false));
    put(&mut patch, "partialReport", JsonValue::Null);
    put(&mut patch, "lastBlocker", JsonValue::Null);
    put(
        &mut patch,
        "reportedArtifacts",
        JsonValue::Array(_request.artifacts.clone()),
    );
    put(
        &mut patch,
        "reportedChecks",
        JsonValue::Array(_request.checks.clone()),
    );
    if let Some(decision) = precheck_decision.filter(|d| d.checked) {
        put(&mut patch, "checks", JsonValue::Array(decision.checks));
        put(&mut patch, "runnerEvidence", decision.runner_evidence);
        put(
            &mut patch,
            "precheckReceipts",
            JsonValue::Object(BTreeMap::from([
                (
                    "workerReceiptId".into(),
                    decision
                        .worker_receipt_id
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
                (
                    "hostReceiptId".into(),
                    decision
                        .host_receipt_id
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
                (
                    "manifestDigest".into(),
                    JsonValue::String(decision.manifest_digest),
                ),
                (
                    "profileDigest".into(),
                    JsonValue::String(decision.profile_digest),
                ),
            ])),
        );
    } else {
        put(&mut patch, "checks", JsonValue::Array(Vec::new()));
        put(&mut patch, "runnerEvidence", JsonValue::Null);
    }
    use wefton_feature_ports::required_checks::{self, NAMES, RETURN, WAIVER};
    let policy = super::project_check_policy(_tasks, &project_id)?;
    let names = required_checks::configured(&policy);
    if !names.is_empty() || stored.fields.contains_key(NAMES) {
        put(
            &mut patch,
            NAMES,
            JsonValue::Array(
                names
                    .into_iter()
                    .map(|name| JsonValue::String(name.into()))
                    .collect(),
            ),
        );
    }
    for field in [RETURN, WAIVER] {
        if stored.fields.contains_key(field) {
            put(&mut patch, field, JsonValue::Null);
        }
    }
    put(
        &mut patch,
        "summary",
        match &effective_summary {
            Some(summary) => JsonValue::String(summary.clone()),
            None => JsonValue::Null,
        },
    );
    let prior_reviews = matches!(
        stored.fields.get("reviews"),
        Some(JsonValue::Array(reviews)) if !reviews.is_empty()
    );
    let verified_seat = guarded_tip.is_some();
    let observed = if verified_seat {
        guarded_tip
    } else if claimed.is_some() || prior_reviews {
        #[cfg(windows)]
        {
            None
        }
        #[cfg(not(windows))]
        {
            live_tip(_tasks, &stored)?
        }
    } else {
        None
    };
    let confirmed = observed.clone().filter(|head| {
        // A guard-verified seat names the filed tip itself: the claim is
        // optional and a wrong one (even an older real commit) is only
        // noted. Without a verified seat the claim must still name the tip.
        if verified_seat {
            return true;
        }
        claimed
            .as_deref()
            .is_some_and(|claim| head.starts_with(claim))
    });
    if confirmed.is_none()
        && wefton_feature_ports::required_checks::acceptance::has_commands(&stored.fields)
    {
        return Err(CheckError::refused(
            &stored,
            report_guard::refuse(
                ErrorCode::Conflict,
                "acceptance_commit_required",
                "This task has run: acceptance commands. An answer alone cannot be checked. Commit the work and report again, or tell the leader why no change is needed. / 此任務有 run: 驗收指令，僅回覆文字無法驗收。請提交變更後再回報，或告知主控為何不需變更。",
            ),
        ));
    }
    if repair_correction {
        let repaired = freshness::repair_tip(&stored.fields);
        if !verified_seat || repaired.is_none() || confirmed.as_deref() == repaired {
            return Err(CheckError::refused(
                &stored,
                refuse_detail(
                    ErrorCode::Conflict,
                    "A correction requires a new verified commit after the repair / 修正需要在審查修補之後建立新的已驗證提交".into(),
                    "reason",
                    JsonValue::String("repair_correction_commit_required".into()),
                ),
            ));
        }
        let reviewer = stored
            .fields
            .get("reviewerAgentId")
            .cloned()
            .ok_or_else(|| CheckError::refused(&stored, invalid("missing repair reviewer")))?;
        put(&mut patch, freshness::REPAIR_CORRECTION_REVIEWER, reviewer);
        put(&mut patch, "reviewRequestMessageId", JsonValue::Null);
        put(
            &mut patch,
            freshness::REPAIR_CORRECTION,
            JsonValue::Number(JsonNumber::Unsigned(next_revision)),
        );
    }
    put(
        &mut patch,
        "tip",
        confirmed.clone().map_or(JsonValue::Null, JsonValue::String),
    );
    #[cfg(not(target_os = "linux"))]
    let answer_base = None;
    if let Some(base) = answer_base {
        // The owner check and clean-tip guard above are for this revision.
        // A hand-over replaces both assignment ids before delivery can run.
        put(&mut patch, "answerNoChange", JsonValue::Bool(true));
        put(&mut patch, "answerBase", JsonValue::String(base));
        put(
            &mut patch,
            "answerOwnerEpoch",
            JsonValue::Number(JsonNumber::Unsigned(carried)),
        );
    } else {
        clear_answer(&stored, &mut patch);
    }
    // The brief-scope line is written with the completed report, here where
    // every completed report passes: fresh when the scope compares, cleared
    // when there is nothing to compare, never stale.
    put(
        &mut patch,
        "briefScope",
        super::super::brief_scope::store_value_for(
            _tasks,
            &stored,
            confirmed.as_deref(),
            next_revision,
        )?,
    );
    // A report answering a pending restack proves target ancestry,
    // computes changed/dropped patches, and binds one verified RestackScope.
    let pending_restack = match stored.fields.get("restack") {
        Some(JsonValue::Object(restack))
            if matches!(
                restack.get("state"),
                Some(JsonValue::String(state)) if state == "pending"
            ) =>
        {
            Some(restack)
        }
        _ => None,
    };
    // A reported join superseded by a newer tip is verified again:
    // the reviewer must never judge an unverified merge. A re-report of
    // the same tip verifies nothing new.
    let stale_join = match stored.fields.get("restack") {
        Some(JsonValue::Object(restack))
            if super::super::restack::is_join(restack)
                && matches!(
                    restack.get("state"),
                    Some(JsonValue::String(state)) if state == "reported"
                )
                && confirmed
                    .as_deref()
                    .is_some_and(|tip| super::super::restack::join_tip(restack) != Some(tip)) =>
        {
            Some(restack)
        }
        _ => None,
    };
    let join_row = pending_restack
        .filter(|restack| super::super::restack::is_join(restack))
        .or(stale_join);
    // Two parents or none, for every task without a join row; join rows
    // get their own refusal from the join verification below.
    if join_row.is_none()
        && let Some(new_tip) = confirmed.as_deref()
    {
        super::super::restack::check_report_parents(_tasks, &stored, new_tip)?;
    }
    // A join whose remerge diff is empty carries the PASS to the merge
    // tip instead of clearing it: inserted into `patch` here and into
    // `updated` before `observe` runs, so no stale invalidation is kept.
    let mut carried_reviews: Option<JsonValue> = None;
    if let Some(restack) = join_row {
        let Some(new_tip) = confirmed.as_deref() else {
            return Err(CheckError::refused(
                &confirmed,
                WeftonError {
                    code: ErrorCode::Conflict,
                    message: "restack report requires a verified commit tip / 重新疊加回報需要經確認的提交尖端".into(),
                    details: BTreeMap::from([(
                        "reason".into(),
                        JsonValue::String("restack_tip_missing".into()),
                    )]),
                },
            ));
        };
        let decision = super::super::restack::build_join_report(_tasks, &stored, restack, new_tip)?;
        if decision.linear {
            // The worker rebased instead of merging: the row demotes to
            // an ordinary rebase restack, verified and reviewed as one.
            // The target is the verified fork the tip was built on.
            let mut updated_restack = restack.clone();
            updated_restack.insert("kind".into(), JsonValue::String("rebase".into()));
            updated_restack.insert("target".into(), JsonValue::String(decision.base.clone()));
            updated_restack.remove("joinTip");
            updated_restack.remove("joinPrev");
            let scope = super::super::restack::build_restack_scope(
                _tasks,
                &stored,
                &updated_restack,
                new_tip,
            )?;
            let scope = scope.map_or(JsonValue::Null, |scope| scope.to_json());
            put(&mut patch, "restackScope", scope);
            updated_restack.insert("state".into(), JsonValue::String("reported".into()));
            put(&mut patch, "restack", JsonValue::Object(updated_restack));
        } else {
            // A join row keeps three ids: the commit that passed, the
            // main commit that was asked for, the reported tip. Lists
            // and diffs are derived from them whenever they are needed,
            // never stored, never cleared, never carried over. A report
            // superseding a verified join also keeps the tip it
            // supersedes, so the seat's own side still derives against
            // the passed commit and the asked main.
            let mut updated_restack = restack.clone();
            match super::super::restack::join_tip(restack) {
                Some(prev) if prev != new_tip => {
                    updated_restack.insert("joinPrev".into(), JsonValue::String(prev.to_string()));
                }
                _ => {
                    updated_restack.remove("joinPrev");
                }
            }
            updated_restack.insert("joinTip".into(), JsonValue::String(new_tip.to_string()));
            updated_restack.insert("joinBase".into(), JsonValue::String(decision.p2.clone()));
            let carried = if decision.empty && !decision.truncated {
                super::super::restack::carried_join_reviews(&stored.fields, new_tip, next_revision)
            } else {
                None
            };
            if decision.empty {
                // Nothing was resolved by hand: the join is settled. The
                // PASS holds when there is one to carry; without one an
                // ordinary review judges the content.
                updated_restack.insert("state".into(), JsonValue::String("settled".into()));
                put(&mut patch, "restackScope", JsonValue::Null);
                put(
                    &mut patch,
                    "assignedBase",
                    JsonValue::String(decision.p2.clone()),
                );
                if let Some(reviews) = carried {
                    carried_reviews = Some(reviews.clone());
                    put(&mut patch, "reviews", reviews);
                }
            } else {
                // Scoped or too big, the packet is derived from the three
                // ids; too big means a normal review of the merge tip.
                updated_restack.insert("state".into(), JsonValue::String("reported".into()));
                put(&mut patch, "restackScope", JsonValue::Null);
            }
            put(&mut patch, "restack", JsonValue::Object(updated_restack));
        }
    } else if let Some(restack) = pending_restack {
        let Some(new_tip) = confirmed.as_deref() else {
            return Err(CheckError::refused(
                &confirmed,
                WeftonError {
                    code: ErrorCode::Conflict,
                    message: "restack report requires a verified commit tip / 重新疊加回報需要經確認的提交尖端".into(),
                    details: BTreeMap::from([(
                        "reason".into(),
                        JsonValue::String("restack_tip_missing".into()),
                    )]),
                },
            ));
        };
        let scope = super::super::restack::build_restack_scope(_tasks, &stored, restack, new_tip)?;
        let state = if scope.is_some() {
            "reported"
        } else {
            "settled"
        };
        let scope = scope.map_or(JsonValue::Null, |scope| scope.to_json());
        put(&mut patch, "restackScope", scope);
        let mut updated_restack = restack.clone();
        updated_restack.insert("state".into(), JsonValue::String(state.into()));
        put(&mut patch, "restack", JsonValue::Object(updated_restack));
    } else if stored
        .fields
        .get("restackScope")
        .is_some_and(|v| *v != JsonValue::Null)
    {
        put(&mut patch, "restackScope", JsonValue::Null);
    }
    if carried_reviews.is_none() {
        put(&mut patch, "reviews", JsonValue::Array(Vec::new()));
    }
    put(&mut patch, "reviewerAgentId", JsonValue::Null);
    put(&mut patch, "independence", JsonValue::Null);
    put(&mut patch, "reviewContextPolicy", JsonValue::Null);
    put(&mut patch, "reviewCopy", JsonValue::Null);
    // Completion records the done outcome and consumes
    // one hop like any other recorded turn. Open conditions clear: a
    // completion claims nothing is left open.
    {
        let mut guard = loopguard::read(&stored.fields);
        let summary_text = effective_summary.as_deref().unwrap_or("");
        let lines = loopguard::check_lines(summary_text);
        let fingerprint = loopguard::fingerprint(
            observed.as_deref(),
            &lines,
            &_request.checks,
            &_request.artifacts,
        );
        guard.last_fingerprint = Some(fingerprint);
        guard.last_outcome = Some(TurnOutcomeV1::Done);
        guard.hops_used = guard.hops_used.saturating_add(1);
        guard.no_progress_turns = 0;
        guard.open_conditions = Vec::new();
        put(&mut patch, loopguard::FIELD, loopguard::encode(&guard));
        put(
            &mut patch,
            loopguard::OUTCOME_FIELD,
            JsonValue::String(loopguard::outcome_text(TurnOutcomeV1::Done).into()),
        );
    }
    let mut updated = stored;
    updated.fields.remove("returnMessage");
    if held_split_review {
        // These are obligations of the old revision, not of the next review.
        for key in [
            "reviewExportAttempts",
            "reviewExportReask",
            "reviewExhaustedSets",
            "reviewPreviousPartVerdicts",
            "reviewPartsReleased",
        ] {
            updated.fields.remove(key);
        }
    }
    updated.fields.remove(freshness::REPAIR_RETURN);
    if freshness::repair_confirmation_pending(&updated.fields) {
        freshness::clear_repair_confirmation(&mut updated.fields);
    }
    // A new report revision cannot use the previous report's promotion.
    updated.fields.remove("integratedBatch");
    updated.fields.remove("promotedUnchecked");
    if let Some(reviews) = &carried_reviews {
        updated.fields.insert("reviews".into(), reviews.clone());
    }
    let stale = match observed {
        Some(tip) => {
            wefton_feature_ports::review_freshness::observe(&mut updated, &_request.actor, &tip)?
        }
        None => Vec::new(),
    };
    #[cfg(any(windows, all(test, target_os = "linux")))]
    if let Some(candidate) = candidate {
        candidate.revalidate(_tasks)?;
    }
    #[cfg(target_os = "linux")]
    if let (Some(worker), Some(tip)) = (writer.as_ref(), expected) {
        report_guard::clean_tip(_tasks, worker, &updated, false, Some(tip))?;
    }
    if _tasks.stall_results {
        return attempt
            .write(super::super::n01_audit::commit_report(
                _tasks,
                updated,
                patch,
                &task,
                &_request.actor,
                false,
                &stale,
                effective_written_deref,
            ))
            .map(ReportCommit::Done)
            .map_err(Into::into);
    }
    if patch.contains_key("state") {
        wefton_contracts::review_wait::end_review_wait(&mut updated.fields);
    }
    updated.fields.extend(patch.clone());
    let intent = super::super::n01_audit::dispatch_intent(_tasks._state.store(), &updated)?;
    let result = if let Some(intent) = intent {
        attempt.write(super::super::n01_audit::commit_automatic_report(
            _tasks,
            updated,
            intent,
            &_request.actor,
            stale,
            effective_written_deref,
        ))?
    } else {
        // The task commit carries its own report audit, keyed by the
        // report's id: a failure between the two cannot strand the task
        // REPORTED with no audit, and a re-report finishes it by key.
        let committed = decode_record(&updated)?;
        let (key, event) =
            super::super::report_audit_event(&_request.actor, &committed, effective_written_deref)?;
        let mut obligations = stale;
        obligations.push(wefton_state_ports::store::AuditObligation {
            key,
            after_seq: 0,
            event,
        });
        attempt.write(_tasks._state.store().commit_audited_at_head(
            &[wefton_state_ports::store::AuditedChange::Replace {
                collection: TASKS.into(),
                record: updated,
            }],
            &obligations,
        ))?;
        load_stored(_tasks, _task_id).and_then(|stored| decode_record(&stored))?
    };
    // No trailing task.report audit: the task commit above carries it,
    // keyed by the report's id (see commit_report), so a failure between
    // the two cannot strand the task REPORTED with no audit.
    Ok(ReportCommit::Done(result))
}
fn now_ms(tasks: &TaskLifecycle) -> u64 {
    tasks
        ._clock
        .now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Record the breach audit for a bare partial.
fn after_partial_report(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    result: &TaskRecord,
    named_blocker: bool,
) -> Result<(), WeftonError> {
    if !named_blocker {
        audit_task_details(
            tasks,
            actor,
            "task.report_partial_breach",
            result,
            &JsonValue::Object(loopguard::breach_data(task_id, result.report_revision)),
        )?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[path = "reportrace_tests.rs"]
mod reportrace_tests;

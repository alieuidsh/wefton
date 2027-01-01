//! Run and resolve for `review integrate --json`.
//!
//! Store the completed prefix when a conflict interrupts stacking. Publish
//! only the recorded stack tip, then require resolution review and a gate
//! receipt on that exact commit before marking the batch ready.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::receipt;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_review::verify_exec::{CheckRunEvidence, RunChecksRequest, run_checks};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::super::{Git, Repo, repo_unavailable};
use super::resolve::{batch_ref, load_batch};
use super::{Request, RunOutcome, refusal, strings_field, text_field, u64_field};

/// Progress on stderr, starting five seconds after a single-task promotion began.
pub(crate) struct SlowPhase {
    updates: Option<std::sync::mpsc::Sender<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SlowPhase {
    pub(crate) fn announce(start: Option<std::time::Instant>, mut message: String) -> Self {
        use std::sync::mpsc::{RecvTimeoutError, channel};
        use std::time::{Duration, Instant};

        let Some(start) = start else {
            return Self {
                updates: None,
                thread: None,
            };
        };
        let (updates, wait) = channel();
        let thread = std::thread::Builder::new()
            .name("review-promote-progress".into())
            .spawn(move || {
                let first = start + Duration::from_secs(5);
                let mut next = first;
                loop {
                    match wait.recv_timeout(next.saturating_duration_since(Instant::now())) {
                        Ok(update) => {
                            message = update;
                            if Instant::now() < first {
                                continue;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    wefton_foundation::eprintln_clean!("{message}");
                    next = Instant::now() + Duration::from_secs(30);
                }
            })
            .ok();
        Self {
            updates: Some(updates),
            thread,
        }
    }

    fn update(&self, message: String) {
        if let Some(updates) = &self.updates {
            let _ = updates.send(message);
        }
    }
}

impl Drop for SlowPhase {
    fn drop(&mut self) {
        self.updates.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn op_run(
    guard: &mut Option<super::machine::Lock>,
    state: &std::sync::Arc<dyn StatePorts>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    actor: &str,
    request: &Request,
    binding: &wefton_cli::caller::Binding,
) -> Result<super::machine::RunResult, WeftonError> {
    let human = !actor.starts_with("agent:");
    let preparing = if human {
        "review promote: preparing the check gate / 推進審查：正在準備檢查"
    } else {
        "review promote: preparing the check gate"
    };
    let progress = SlowPhase::announce(request.progress_started, preparing.into());
    let project = project_row.id.clone();
    let integration = batch_ref(request)?;
    let mut batch = load_batch(state.as_ref(), &project, &integration)?;
    let batch_id = wefton_review::integration_queue::batch_id(&integration);
    let version = request.u64("version").ok_or_else(|| {
        refusal(
            "integrate_bad_request",
            "Run needs the batch version.",
            "執行需要批次版本。",
        )
    })?;
    let run = super::machine::Run {
        state: state.as_ref(),
        project: &project,
        actor,
        request,
    };
    let finish = |batch, kind| run.commit_result(batch, kind, BTreeMap::new(), vec![]);
    if version != batch.version && !super::machine::can_resume(state.as_ref(), &project, request)? {
        return finish(batch, RunOutcome::Stale);
    }
    let state_name = text_field(&batch, "state").unwrap_or("").to_string();
    if !matches!(
        state_name.as_str(),
        "planned" | "held" | "gating" | "stacked" | "reviewing"
    ) || (state_name == "gating" && super::machine::live(state.as_ref(), &batch))
    {
        return finish(batch, RunOutcome::NotRunnable);
    }
    let base = text_field(&batch, "base").unwrap_or("").to_string();

    batch
        .fields
        .insert("requestKey".into(), JsonValue::String(request.key.clone()));
    batch.fields.insert(
        "requestVersion".into(),
        JsonValue::Number(JsonNumber::Unsigned(version)),
    );
    let read = super::plan::ReadOnly::new(state.as_ref());
    let current = |b: &StoredRecord, tip: Option<&str>| {
        super::plan::current(&read, project_row, repo, git, b, tip)
    };
    if !current(&batch, None)? {
        return finish(batch, RunOutcome::SnapshotChanged);
    }
    let members = strings_field(&batch, "members");
    let reviewed = strings_field(&batch, "reviewedOids");
    let member_bases = strings_field(&batch, "memberBases");
    // Isolated scratch clone sharing the project object store.
    let root = state
        .filesystem()
        .bound_data_root()
        .map_err(|_| repo_unavailable())?;
    let tmp = root.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|_| repo_unavailable())?;
    let scratch_dir = tempfile::Builder::new()
        .prefix("wefton-integrate-")
        .tempdir_in(&tmp)
        .map_err(|_| repo_unavailable())?;
    let scratch: PathBuf = scratch_dir.path().to_path_buf();
    // Until the checks start, only wefton writes in this folder.
    let filling = git
        .port
        .filling_folder(&scratch)
        .map_err(|_| repo_unavailable())?;
    let source = repo.path.to_str().ok_or_else(repo_unavailable)?;
    repo.check()?;
    if !git.ok(
        &scratch,
        &[
            "clone",
            // A full copy: it borrows nothing from the project's object store,
            // and nothing run in it can reach that store through a hard link.
            "--no-hardlinks",
            "--no-checkout",
            "--no-tags",
            "--quiet",
            "--",
            source,
            ".",
        ],
    ) {
        return Err(repo_unavailable());
    }
    let existing_tip = text_field(&batch, "stackedTip").unwrap_or("").to_string();
    let stacked_tip = if !existing_tip.is_empty() {
        existing_tip
    } else {
        let resume = text_field(&batch, "checkpointTip").unwrap_or(&base);
        if !git.ok(&scratch, &["checkout", "-B", "wefton-integrate", resume]) {
            return Err(repo_unavailable());
        }
        let progress = match super::stack::stack(
            git,
            &scratch,
            &batch,
            &member_bases,
            &reviewed,
            project_row.fields.get("policy"),
            actor,
        ) {
            Ok(progress) => progress,
            Err(mut error) => {
                let kind = if let Some(evidence) = error.details.get("listEvidence") {
                    batch.fields.insert("listEvidence".into(), evidence.clone());
                    RunOutcome::InvalidList
                } else {
                    let store = state.project_store(&project)?;
                    let leader = crate::next_commands::leader_actor(store, &project, actor);
                    super::stack::way_out(&project, &batch, &leader, &mut error);
                    RunOutcome::StackFailed
                };
                return run.commit_result(batch, kind, error.details, vec![]);
            }
        };
        let tip = git
            .stdout(&scratch, &["rev-parse", "HEAD"])
            .ok_or_else(repo_unavailable)?;
        // Transfer the stacked objects into the project repository and
        // retain the stack on the integration ref for diagnosis. Only a
        // passed, still-current receipt can make the batch ready, and only
        // ready batches promote, so publishing the ref here moves nothing.
        {
            let pack = git
                .input(
                    &scratch,
                    &[
                        "pack-objects",
                        "--stdout",
                        "--revs",
                        "--no-reuse-delta",
                        "--no-reuse-object",
                    ],
                    format!("{tip}\n^{base}\n").as_bytes(),
                )
                .map_err(|_| repo_unavailable())?;
            if !pack.starts_with(b"PACK") {
                return Err(repo_unavailable());
            }
            git.input(&repo.path, &["index-pack", "--strict", "--stdin"], &pack)
                .map_err(|_| repo_unavailable())?;
        }
        let choices = JsonValue::Object(progress.choices);
        let changes = if batch.fields.get("resolutions") != Some(&choices) {
            batch.fields.insert("resolutions".into(), choices);
            super::resolve::union_changes(state.as_ref(), &project, &batch, actor)?
        } else {
            vec![]
        };
        let missing = progress.conflicts;
        if !missing.is_empty() {
            let conflicts: Vec<JsonValue> =
                missing.iter().filter_map(super::conflict_view).collect();
            let conflict_note = progress
                .conflict_note
                .or_else(|| repo_merge_driver_note(git, &repo.path, &scratch, &missing));
            let mut patch = BTreeMap::from([
                ("conflicts".into(), JsonValue::Array(missing)),
                (
                    "completedCommits".into(),
                    JsonValue::Array(progress.commits),
                ),
                ("checkpointTip".into(), JsonValue::String(tip)),
                (
                    "appliedResolutions".into(),
                    JsonValue::Array(progress.applied),
                ),
            ]);
            // No dead end: who resolves, and the command with values.
            let first_conflict = conflicts
                .iter()
                .filter_map(|row| match row {
                    JsonValue::Object(row) => match row.get("id") {
                        Some(JsonValue::String(id)) => Some(id.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .next()
                .unwrap_or_default();
            let command = super::resolve_command(
                &project,
                &batch.id,
                &first_conflict,
                batch.version.saturating_add(1),
                actor,
            );
            let mut extra = BTreeMap::from([
                ("conflicts".into(), JsonValue::Array(conflicts)),
                (
                    "actor".into(),
                    JsonValue::String("leader or bound integrator".into()),
                ),
                ("command".into(), JsonValue::String(command)),
            ]);
            if let Some(note) = conflict_note {
                let (note_en, note_zh) = note
                    .split_once(" / ")
                    .map(|(a, b)| (a.trim(), b.trim()))
                    .unwrap_or((note.as_str(), note.as_str()));
                extra.insert(
                    "en".into(),
                    JsonValue::String(format!("Conflicts require resolution. {note_en}")),
                );
                extra.insert(
                    "zh".into(),
                    JsonValue::String(format!("等待解決衝突 {note_zh}")),
                );
                patch.insert("conflictNote".into(), JsonValue::String(note));
            }
            batch.fields.extend(patch);
            return run.commit_result(batch, RunOutcome::Conflict, extra, changes);
        }
        if !current(&batch, Some(&tip))? {
            return finish(batch, RunOutcome::SnapshotChanged);
        }
        batch = run.stacked(&batch, &tip, changes)?;
        tip
    };
    if !current(&batch, Some(&stacked_tip))? {
        return finish(batch, RunOutcome::SnapshotChanged);
    }
    if git.commit_ref(&repo.path, &integration).as_deref() != Some(&stacked_tip)
        && (text_field(&batch, "state") != Some("stacked")
            || !git.cas(&repo.path, &integration, &stacked_tip, super::ZERO_OID))
    {
        // A competing writer invalidates the snapshot. A local Git error
        // with no competing ref leaves the durable stack resumable.
        if git.commit_ref(&repo.path, &integration).is_some() {
            return finish(batch, RunOutcome::SnapshotChanged);
        }
        return Err(repo_unavailable());
    }
    if !super::stack::reviewed(state.as_ref(), &project, &batch, &stacked_tip)? {
        let mut changes = Vec::new();
        let mut checkout = None;
        let task = if let Some(id) = text_field(&batch, "resolutionTask") {
            id.to_owned()
        } else {
            let (record, dir) = super::stack::prepare_review(
                state.as_ref(),
                &project,
                &batch,
                &stacked_tip,
                repo,
                git,
            )?;
            let id = record.id.clone();
            checkout = Some(dir);
            changes.push(wefton_state_ports::store::AuditedChange::Insert {
                collection: "tasks".into(),
                record,
            });
            batch
                .fields
                .insert("resolutionTask".into(), JsonValue::String(id.clone()));
            id
        };
        // No dead end: the leader assigns the resolution review.
        let command =
            wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                .flag("task", &task)
                .flag("project", &project)
                .flag("actor", actor)
                .to_string();
        let result = run.commit_result(
            batch,
            RunOutcome::Review,
            BTreeMap::from([
                ("resolutionTask".into(), JsonValue::String(task)),
                ("tip".into(), JsonValue::String(stacked_tip)),
                ("actor".into(), JsonValue::String(actor.to_string())),
                ("command".into(), JsonValue::String(command)),
            ]),
            changes,
        )?;
        if let Some(dir) = checkout {
            let _ = dir.keep();
        }
        return Ok(result);
    }
    if !git.ok(&scratch, &["checkout", "--detach", "--force", &stacked_tip]) {
        return Err(repo_unavailable());
    }
    drop(filling);
    let policy = project_row
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Object(BTreeMap::new()));
    let (commands, _) = receipt::plan(&policy)?;
    let mut unchecked = None;
    let task_store = state.project_store(&project)?;
    let single_task = match members.as_slice() {
        [id] => task_store.get("tasks", id)?,
        _ => None,
    };
    let not_run_here = single_task.as_ref().map_or_else(Vec::new, |task| {
        wefton_feature_ports::required_checks::required_not_run_here(&policy, &task.fields)
    });
    if commands.is_empty() || !not_run_here.is_empty() {
        let word = match request.text("noCheckReason") {
            Some(reason) if !reason.trim().is_empty() => {
                // Only the leader or the user may vouch for unchecked work.
                let agents = crate::n01_commands::review_support::agents_of(handles)
                    .map_err(|_| repo_unavailable())?;
                super::authority::authorize_promote(
                    state.as_ref(),
                    agents.as_ref(),
                    &project,
                    Some(actor),
                    binding,
                )?;

                Some((actor, reason.trim()))
            }
            _ => None,
        };
        if commands.is_empty() || word.is_some() {
            unchecked = super::unchecked::pass_without_check(repo, git, &batch, &stacked_tip, word);
        }
        if commands.is_empty() && unchecked.is_none() {
            return finish(batch, RunOutcome::NoChecks);
        }
    }
    let (mut batch, _pulse) = run.gating(&batch)?;
    let leader = crate::n01_commands::review_support::agents_of(handles)
        .ok()
        .and_then(|agents| agents.current_leader(&project).ok().flatten())
        .unwrap_or_else(|| "leader".to_string());
    // With nothing to run, nothing of the sandbox is set up: a project with
    // no check promotes on a machine that has none.
    let waived_here =
        |name: &str| unchecked.is_some() && not_run_here.iter().any(|(step, _)| *step == name);
    let executor = if commands.iter().all(|check| waived_here(&check.name)) {
        None
    } else {
        Some(
            crate::app_entry::n01_checks::compose_batch_executor(
                &root,
                state.clone(),
                &project,
                &leader,
            )
            .map_err(|_| repo_unavailable())?,
        )
    };
    guard.take().ok_or_else(repo_unavailable)?.release()?;
    let mut evidence = Vec::new();
    let mut flake_waivers = Vec::new();
    let mut gate_passed = true;
    let mut failed_any = false;
    let mut failure = None;
    for key in ["culpritTask", "failure"] {
        batch.fields.remove(key);
    }
    let mut unfinished = Vec::new();
    for (index, check) in commands.iter().enumerate() {
        if waived_here(&check.name) {
            evidence.push(receipt::not_run_here(&check.name, &stacked_tip));
            continue;
        }
        let message = format!(
            "review promote: check {} of {} ({})",
            index + 1,
            commands.len(),
            check.name,
        );
        progress.update(if human {
            format!(
                "{message} / 推進審查：第 {} 項檢查，共 {} 項（{}）",
                index + 1,
                commands.len(),
                check.name
            )
        } else {
            message
        });
        let allowed_executables = if check.argv.first().map(String::as_str) == Some("cargo") {
            wefton_review::check_plan::validate_step_argv(&check.name, &check.argv)?;
            wefton_review::check_plan::allowed_executables_for(&check.argv)
        } else {
            wefton_review::verify_checks::sandbox_check_executables()
        };
        let executor = executor.as_ref().ok_or_else(repo_unavailable)?;
        let run_once = |executor: &wefton_review::verify_exec::CheckExecutor| {
            run_checks(
                executor,
                &RunChecksRequest {
                    hidden: None,
                    space_id: leader.clone(),
                    root: scratch.clone(),
                    temp_parent: tmp.clone(),
                    cwd: wefton_review::check_plan::check_workdir(&scratch, &policy, &check.name)?,
                    commands: vec![check.clone()],
                    timeout_ms: check.timeout_s * 1000,
                    log_dir: PathBuf::from("verify"),
                    allowed_executables: allowed_executables.clone(),
                    sandbox_work_read_write: true,
                    data_dir: None,
                    project_id: Some(project.clone()),
                    refs: Vec::new(),
                    cancel_ref: None,
                    cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
                },
            )
        };
        let results = run_once(executor).map_err(|error| {
            if wefton_feature_ports::required_checks::cargo_target_unavailable(&error) {
                return wefton_feature_ports::required_checks::not_run_here_promotion_error(&[(
                    &check.name,
                    &error.message,
                )]);
            }
            repo_unavailable()
        })?;
        let [result] = results.as_slice() else {
            return Err(repo_unavailable());
        };
        let mut runs = vec![receipt::attempt(&project, result)];
        let mut attempts = 1u64;
        let mut outcome = gate_check_outcome(&project, result);
        if outcome == "unfinished" {
            gate_passed = false;
            match wefton_review::verify_exec::check_outcome(&project, result) {
                wefton_review::verify_exec::CheckOutcome::Unfinished {
                    limit,
                    value,
                    unit,
                    command,
                } => {
                    unfinished.push(unfinished_detail(
                        &check.name,
                        &limit,
                        value,
                        &unit,
                        &command,
                    ));
                }
                // The gate just said unfinished; the other arms cannot happen.
                wefton_review::verify_exec::CheckOutcome::Passed => {}
                wefton_review::verify_exec::CheckOutcome::Failed { .. } => {}
                wefton_review::verify_exec::CheckOutcome::CouldNotRun { .. } => {}
            }
        }
        // One isolated retry of the same check on the same tip. If a scoped
        // waiver was already consumed for `(check, stacked_tip)`, a subsequent
        // failure is immediately a real failure (no second waiver).
        let prior_waiver = wefton_review::integration_queue::has_flake_waiver(
            state.as_ref(),
            &project,
            &check.name,
            &stacked_tip,
        )?;
        if outcome == "failed" && !prior_waiver && receipt::complete(result) {
            attempts = 2;
            let retry = run_once(executor).map_err(|_| repo_unavailable())?;
            runs.extend(retry.iter().map(|r| receipt::attempt(&project, r)));
            if let [second] = retry.as_slice()
                && receipt::complete(second)
                && matches!(
                    wefton_review::verify_exec::check_outcome(&project, second),
                    wefton_review::verify_exec::CheckOutcome::Passed
                )
            {
                outcome = "flake_passed";
                let mut waiver = BTreeMap::new();
                waiver.insert("id".into(), JsonValue::String(check.name.clone()));
                waiver.insert("tip".into(), JsonValue::String(stacked_tip.clone()));
                waiver.insert("outcome".into(), JsonValue::String("flake_passed".into()));
                flake_waivers.push(JsonValue::Object(waiver));
            }
        }
        // A check that could not run holds the batch the way a failed
        // one does: main failed the batch for these, and the check
        // keeps its unavailable word either way.
        if outcome == "failed" || outcome == "unavailable" {
            gate_passed = false;
            failed_any = true;
        }
        if outcome == "failed" && failure.is_none() && receipt::complete(result) {
            let tail = [result.stdout_tail.as_deref(), result.stderr_tail.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n");
            let clean = wefton_contracts::outside_text::Screen::words(
                wefton_contracts::outside_text::Outside::read(tail),
                None,
                2048,
            );
            failure = Some(format!("{}: {clean}", check.name));
        }
        let mut item = BTreeMap::new();
        item.insert("id".into(), JsonValue::String(check.name.clone()));
        item.insert("tip".into(), JsonValue::String(stacked_tip.clone()));
        item.insert(
            "attempts".into(),
            JsonValue::Number(JsonNumber::Unsigned(attempts)),
        );
        item.insert("evidence".into(), JsonValue::Array(runs));
        item.insert("outcome".into(), JsonValue::String(outcome.into()));
        if outcome == "flake_passed" {
            item.insert(
                "waivedForTip".into(),
                JsonValue::String(stacked_tip.clone()),
            );
        }
        evidence.push(JsonValue::Object(item));
    }
    // Probe before reacquiring the project lock. The same snapshot and
    // ref checks below fence both the failure and its attribution.
    let culprit = failure
        .as_ref()
        .and_then(|_| {
            super::super::bisect::diagnose(
                state.clone(),
                project_row,
                &leader,
                git,
                &scratch,
                &batch,
            )
        })
        .and_then(|index| members.get(index));
    // Bare: the run commit stages batch and task rows only, no chain row.
    wefton_state_ports::store::project_command_once_no_retry(
        state.project_store(&project)?,
        &project,
        false,
        &["tasks", "integration-batches"],
        || {
            if request.text("assignmentId").is_some() {
                super::machine::assignment(state.as_ref(), &project, actor, request)?;
            }
            // Nothing read before the lock was released may be written after
            // it is re-acquired: reload the batch inside this transaction. On
            // any version change, commit the typed loser outcome for THIS key
            // against the latest row instead of failing CAS on the stale copy.
            let latest = super::resolve::load_batch(state.as_ref(), &project, &integration)?;
            if latest.version != batch.version {
                return run.commit_race_lost(latest);
            }
            if !current(&batch, Some(&stacked_tip))?
                || git.commit_ref(&repo.path, &integration).as_deref() != Some(&stacked_tip)
            {
                return finish(batch, RunOutcome::SnapshotChanged);
            }
            if !super::machine::live(state.as_ref(), &batch) {
                return Err(repo_unavailable());
            }
            for waiver in &flake_waivers {
                let JsonValue::Object(row) = waiver else {
                    return Err(repo_unavailable());
                };
                let Some(JsonValue::String(name)) = row.get("id") else {
                    return Err(repo_unavailable());
                };
                wefton_review::integration_queue::record_flake_waiver(
                    state.as_ref(),
                    &project,
                    name,
                    &stacked_tip,
                    &batch_id,
                    actor,
                )?;
            }
            let gate_runs = u64_field(&batch, "gateRuns").unwrap_or(0) + 1;
            let mut patch = BTreeMap::new();
            patch.insert(
                "gateRuns".into(),
                JsonValue::Number(JsonNumber::Unsigned(gate_runs)),
            );
            patch.insert("checks".into(), JsonValue::Array(evidence.clone()));
            patch.insert(
                "flakeWaivers".into(),
                JsonValue::Array(flake_waivers.clone()),
            );
            patch.insert("stackedTip".into(), JsonValue::String(stacked_tip.clone()));
            let mut extra = BTreeMap::from([
                ("checks".into(), JsonValue::Array(evidence)),
                ("flakeWaivers".into(), JsonValue::Array(flake_waivers)),
            ]);
            if !gate_passed {
                if let (Some(id), Some(failure)) = (culprit, failure)
                    && let Some(task) = state.project_store(&project)?.get("tasks", id)?
                    && let Some(writer) = text_field(&task, "assignee")
                {
                    patch.insert("culpritTask".into(), JsonValue::String(id.clone()));
                    patch.insert("failure".into(), JsonValue::String(failure.clone()));
                    extra.insert("culpritTask".into(), JsonValue::String(id.clone()));
                    extra.insert("writer".into(), JsonValue::String(writer.into()));
                    extra.insert("failure".into(), JsonValue::String(failure));
                    extra.insert("en".into(),JsonValue::String(format!("Combined check failed. Return {id} to {writer}. The remaining work will be checked before this writer starts.")));
                    extra.insert(
                        "zh".into(),
                        JsonValue::String(format!(
                            "合併檢查失敗。請將 {id} 退回 {writer}，先檢查其餘工作。"
                        )),
                    );
                }
                batch.fields.extend(patch);
                if !failed_any {
                    // No check failed: every non-pass hit a limit. The batch
                    // is held under its own reason, and the message names the
                    // command that raises each limit.
                    extra.insert(
                        "reason".into(),
                        JsonValue::String("batch_gate_unfinished".into()),
                    );
                    let (en, zh) = unfinished_message(&unfinished);
                    extra.insert("en".into(), JsonValue::String(en));
                    extra.insert("zh".into(), JsonValue::String(zh));
                }
                return run.commit_result(batch, RunOutcome::Failed, extra, vec![]);
            }
            // Record any non-blocking platform checks as owed (never blocks ready/promotion).
            let owed = super::owed::record_owed_for_batch(
                state.as_ref(),
                &project,
                &batch_id,
                &integration,
                &stacked_tip,
                &members,
                &policy,
                actor,
            )?;
            patch.insert("owedChecks".into(), JsonValue::Array(owed.clone()));
            batch.fields.remove("unchecked");
            if let Some(record) = unchecked {
                patch.insert("unchecked".into(), record);
            }
            batch.fields.extend(patch);
            extra.insert("tip".into(), JsonValue::String(stacked_tip));
            extra.insert(
                "gateRuns".into(),
                JsonValue::Number(JsonNumber::Unsigned(gate_runs)),
            );
            extra.insert("owedChecks".into(), JsonValue::Array(owed));
            run.commit_result(batch, RunOutcome::Ready, extra, vec![])
        },
    )
}

/// One check's gate verdict. A run that hit a limit could not finish: it
/// is never a failure, so it never earns the flake retry. A run that
/// could not run is unavailable, never failed: nothing judged it.
fn gate_check_outcome(project: &str, result: &CheckRunEvidence) -> &'static str {
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    match check_outcome(project, result) {
        // An exit code over cut-off output, a missing log, or any
        // other incomplete evidence never passes the gate: main held
        // these as failed, and the batch stays held until a complete
        // run passes. Unfinished and unavailable keep their own
        // words either way.
        CheckOutcome::Passed if !receipt::complete(result) => "failed",
        CheckOutcome::Passed => "passed",
        CheckOutcome::Failed { .. } => "failed",
        CheckOutcome::Unfinished { .. } => "unfinished",
        CheckOutcome::CouldNotRun { .. } => "unavailable",
    }
}

/// One unfinished check's line, in both languages, with the command that
/// raises its limit.
fn unfinished_detail(
    name: &str,
    limit: &str,
    value: u64,
    unit: &str,
    command: &str,
) -> (String, String) {
    use wefton_feature_ports::required_checks::limit_words;
    let words = limit_words(limit);
    (
        format!(
            "{name}: {} limit {value} {unit} reached; {command}",
            words.0,
        ),
        format!("{name}：{}上限 {value} {unit}已達；{command}", words.1,),
    )
}

/// The held message when every non-pass is a limit.
fn unfinished_message(unfinished: &[(String, String)]) -> (String, String) {
    let en = unfinished
        .iter()
        .map(|(line, _)| line.clone())
        .collect::<Vec<_>>()
        .join("; ");
    let zh = unfinished
        .iter()
        .map(|(_, line)| line.clone())
        .collect::<Vec<_>>()
        .join("；");
    (
        format!("Batch gate could not finish ({en}). Raise a limit and run again."),
        format!("批次檢查無法完成（{zh}）。請調高上限後重試。"),
    )
}

/// When stacking ran in a fresh scratch clone (which does not copy the
/// project's `.git/config`), check whether the project repo configures a
/// `merge.<x>.driver` referenced by any conflicting path so the ordinary
/// conflict still carries the one-line explanation.
fn repo_merge_driver_note(
    git: &Git<'_>,
    repo_path: &std::path::Path,
    scratch: &std::path::Path,
    missing: &[JsonValue],
) -> Option<String> {
    let cfg = git
        .run(
            repo_path,
            &["config", "--list", "-z", "--includes", "--name-only"],
        )
        .ok()?;
    if cfg.exit_code != 0 {
        return None;
    }
    let mut configured: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for raw in cfg.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        if let Some(driver) = name
            .strip_prefix("merge.")
            .and_then(|rest| rest.strip_suffix(".driver"))
            && !driver.is_empty()
        {
            configured.insert(driver.to_owned());
        }
    }
    if configured.is_empty() {
        return None;
    }
    let paths: Vec<&str> = missing
        .iter()
        .filter_map(|row| match row {
            JsonValue::Object(map) => match map.get("path") {
                Some(JsonValue::String(p)) if !p.is_empty() => Some(p.as_str()),
                _ => None,
            },
            _ => None,
        })
        .take(64)
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut matched = Vec::new();
    for tree_dir in [scratch, repo_path] {
        let mut args = vec!["check-attr", "-z", "merge", "--"];
        args.extend(paths.iter().copied());
        let Ok(attrs) = git.run(tree_dir, &args) else {
            continue;
        };
        if attrs.exit_code != 0 {
            continue;
        }
        let mut parts = attrs.stdout.split(|b| *b == 0).filter(|s| !s.is_empty());
        while let (Some(_path), Some(_attr), Some(val)) = (parts.next(), parts.next(), parts.next())
        {
            if let Ok(driver) = std::str::from_utf8(val)
                && configured.contains(driver)
                && !matched.iter().any(|d: &String| d == driver)
            {
                matched.push(driver.to_owned());
            }
        }
    }
    (!matched.is_empty()).then(|| wefton_process::git_drivers::merge_driver_conflict_note(&matched))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_execution_ports::isolation_backend::{CheckLimitKind, CheckLimitRaise};
    use wefton_review::verify_exec::{CheckIsolation, CheckLimitHit};

    fn evidence(limit: Option<CheckLimitHit>, exit_code: Option<i32>) -> CheckRunEvidence {
        CheckRunEvidence {
            name: "test".into(),
            argv: vec!["sh".into()],
            exit_code,
            timed_out: false,
            duration_ms: 1,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: CheckIsolation::Native,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            hidden: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit,
        }
    }

    fn budget_memory() -> CheckLimitHit {
        CheckLimitHit {
            kind: CheckLimitKind::Memory,
            value: 1024,
            raise: CheckLimitRaise {
                own: false,
                key: "memory",
            },
            role: "worker".into(),
        }
    }

    #[test]
    fn gate_limit_hits_are_unfinished_never_failed() {
        assert_eq!(
            gate_check_outcome("p", &evidence(Some(budget_memory()), Some(137))),
            "unfinished"
        );
        // An exit code judges only when no limit stopped the run.
        assert_eq!(gate_check_outcome("p", &evidence(None, Some(1))), "failed");
    }

    #[test]
    fn break_p1_integrate_gate_reports_unavailable_never_failed() {
        // R4 repair 2: a sandbox that could not be built is never a
        // failed check. The task gate, refresh and bisect all say
        // unavailable; the integrate batch gate must too.
        let mut infra = evidence(None, None);
        infra.infra_error = true;
        assert_eq!(gate_check_outcome("p", &infra), "unavailable");
        let mut spawn = evidence(None, None);
        spawn.spawn_error = Some("bwrap: Can't mkdir /lib32".into());
        assert_eq!(gate_check_outcome("p", &spawn), "unavailable");
        assert_eq!(
            gate_check_outcome("p", &evidence(None, None)),
            "unavailable"
        );
    }

    #[test]
    fn gate_unfinished_message_names_each_raise_command() {
        let hit = budget_memory();
        let answer =
            wefton_review::verify_exec::check_outcome("blog", &evidence(Some(hit), Some(137)));
        let wefton_review::verify_exec::CheckOutcome::Unfinished {
            limit,
            value,
            unit,
            command,
        } = answer
        else {
            panic!("a limit hit is unfinished: {answer:?}");
        };
        let detail = unfinished_detail("test", &limit, value, &unit, &command);
        assert!(
            detail.0.contains("memory limit 1024 bytes reached"),
            "{}",
            detail.0
        );
        assert!(
            detail
                .0
                .contains("wefton project limits set 'memory.worker=<size>' --project blog"),
            "{}",
            detail.0
        );
        assert!(
            detail.1.contains("記憶體上限 1024 bytes已達"),
            "{}",
            detail.1
        );
        let (en, zh) = unfinished_message(&[detail]);
        assert!(en.starts_with("Batch gate could not finish"), "{en}");
        assert!(zh.starts_with("批次檢查無法完成"), "{zh}");
    }
}

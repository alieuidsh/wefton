//! `review promote <task>`: the finished work of one task reaches main as a
//! batch of one, through the same planning, gate and final step as any batch.

use super::*;
use std::io::Write;

/// What the final step needs from the prepared batch.
pub(super) struct Single {
    pub(super) batch: String,
    pub(super) version: u64,
}

pub(super) enum Prepared {
    Ready(Single),
    /// Planning or the gate stopped: its own report and exit code.
    Stopped(ExitCode, Vec<u8>),
}

fn field(body: &JsonValue, name: &str) -> Option<String> {
    match body {
        JsonValue::Object(fields) => match fields.get(name) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn with_summary(
    mut error: WeftonError,
    row: &wefton_state_ports::store::StoredRecord,
) -> WeftonError {
    error
        .message
        .push_str(&format!("\n{}", crate::check_summary::task(row)));
    error
}

/// A task whose required checks are red or missing is refused before any
/// batch is made, as a promotion of one task always was.
fn required_checks_pass(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    no_check_reason: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::required_checks;
    let Some(row) = state.project_store(project)?.get("tasks", task)? else {
        return Ok(());
    };
    let policy = state
        .store()
        .get("projects", project)?
        .and_then(|row| row.fields.get("policy").cloned())
        .unwrap_or(JsonValue::Null);
    let elsewhere = super::integrate::owed_elsewhere(&policy)?;
    let gate = required_checks::require_except(&policy, &row.fields, project, &elsewhere);
    #[cfg(target_os = "linux")]
    let gate = gate.map_err(|error| with_summary(error, &row));
    gate?;
    if required_checks::string(&row.fields, "integratedBatch").is_some()
        || no_check_reason.is_some_and(|reason| !reason.trim().is_empty())
    {
        return Ok(());
    }
    let skipped = required_checks::required_not_run_here(&policy, &row.fields);
    if skipped.is_empty() {
        return Ok(());
    }
    // The report records the original host result. A Linux gate can now run
    // the step if the target has since been installed on this machine.
    #[cfg(target_os = "linux")]
    let skipped = {
        let mut skipped = skipped;
        if let Some(toolchain) =
            wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed()
        {
            skipped.retain(|(name, _)| {
                !wefton_review::verify_checks::check_definition_of(&policy, name).is_some_and(
                    |check| {
                        wefton_execution_ports::isolation_backend::cargo_target_arg(&check.argv)
                            .is_some_and(|target| toolchain.has_target(target))
                    },
                )
            });
        }
        skipped
    };
    if skipped.is_empty() {
        return Ok(());
    }
    let error = required_checks::not_run_here_promotion_error(&skipped);
    #[cfg(target_os = "linux")]
    let error = with_summary(error, &row);
    Err(error)
}

/// The batch that already holds exactly this task, if one is still open.
fn open_batch(
    flags: &Flags,
    context: &GlobalContext,
    project: &str,
    task: &str,
    show_unrun: bool,
) -> Result<Option<(String, u64, String)>, WeftonError> {
    let actor = flags.value("actor").or(context.actor.as_deref());
    with_services(context, None, |set, handles| {
        let (state, _) = inputs_of(set).map_err(|_| repo_unavailable())?;
        let agents = agents_of(handles).map_err(|_| repo_unavailable())?;
        // One word for one thing: the guide's seat name counts as the actor.
        let owned;
        let actor = match actor {
            Some(text) => {
                owned = crate::n01_commands::review_support::canonical_actor(
                    agents.as_ref(),
                    text,
                    Some(project),
                );
                Some(owned.as_str())
            }
            None => None,
        };
        // Only the leader or the user promotes; refuse before anything is planned.
        let binding = wefton_cli::caller::binding();
        integrate::authority::authorize_promote(
            state.state.as_ref(),
            agents.as_ref(),
            project,
            actor,
            &binding,
        )?;
        // An unknown project is refused before anything opens a folder for it.
        if state.state.store().get("projects", project)?.is_none() {
            return Err(repo_unavailable());
        }
        if show_unrun {
            super::super::print_unrun_checks(state.state.as_ref(), Some(project), task, actor);
        }
        required_checks_pass(
            state.state.as_ref(),
            project,
            task,
            flags.value("no-check-reason"),
        )?;

        let batches =
            wefton_review::integration_queue::active_batches(state.state.as_ref(), project)?;
        Ok(batches
            .into_iter()
            .filter_map(|row| {
                let members = match row.fields.get("members") {
                    Some(JsonValue::Array(members)) => members,
                    _ => return None,
                };
                let state = match row.fields.get("state") {
                    Some(JsonValue::String(state)) => state.clone(),
                    _ => return None,
                };
                (members == &[JsonValue::String(task.into())]
                    && !matches!(state.as_str(), "superseded" | "promoted"))
                .then(|| (row.id.clone(), row.version, state))
            })
            .next())
    })
}

/// A retry after the promotion already landed (a post-CAS crash, or a plain
/// second run). `integratedBatch` names when and by which batch; Git answers
/// whether the recorded tip is on the project's current main branch.
fn already_promoted(
    context: &GlobalContext,
    project: &str,
    task: &str,
    expected: &str,
) -> Result<Option<Vec<u8>>, WeftonError> {
    with_services(context, None, |set, _| {
        let (state, _) = inputs_of(set).map_err(|_| repo_unavailable())?;
        let store = state
            .state
            .project_store(project)
            .map_err(|_| repo_unavailable())?;
        let Some(task_row) = store.get("tasks", task).map_err(|_| repo_unavailable())? else {
            return Ok(None);
        };
        let Some(JsonValue::String(integrated)) = task_row.fields.get("integratedBatch") else {
            return Ok(None);
        };
        // `integratedBatch` carries the short batch id; the loader matches
        // the full integration ref.
        let reference = if integrated.starts_with("refs/") {
            integrated.clone()
        } else {
            format!("refs/heads/integration/{integrated}")
        };
        let Some(batch) =
            wefton_review::integration_queue::load_batch(state.state.as_ref(), project, &reference)
                .map_err(|_| repo_unavailable())?
        else {
            return Ok(None);
        };
        let single = match batch.fields.get("members") {
            Some(JsonValue::Array(members)) => {
                matches!(members.as_slice(), [JsonValue::String(only)] if only == task)
            }
            _ => false,
        };
        // Only the promotion this command asked for: from the main it named.
        let from_expected =
            matches!(batch.fields.get("base"), Some(JsonValue::String(base)) if base == expected);
        if !single || !from_expected {
            return Ok(None);
        }
        let Some(tip) = wefton_feature_ports::main_ref::promoted_tip_for_report(&task_row, &batch)
        else {
            return Ok(None);
        };
        let Some((repo, resolved, whose)) =
            crate::project_main::resolve_for_project(state.state.store(), project)
                .map_err(|_| repo_unavailable())?
        else {
            return Ok(None);
        };
        if !crate::project_main::task_on_current_main(&repo, &resolved, &task_row, store, &whose)
            .map_err(|_| repo_unavailable())?
        {
            return Ok(None);
        }
        let branch = resolved.branch;
        let zh = wefton_feature_ports::main_ref::zh_branch(&branch);
        let mut answer = format!(
            "Task {task} is already promoted on {branch} at {tip} (reason=already_promoted) / 任務 {task} 已在{zh} {tip} 推進 (reason=already_promoted)\n"
        );
        {
            answer.push_str(&crate::check_summary::promotion(store, &batch.id, tip));
            answer.push('\n');
        }
        if let Some(note) = integrate::unchecked::note_of(&batch) {
            answer.push_str(&note);
            answer.push('\n');
        }
        append_member_notes(&mut answer, &task_row);
        if let Some(JsonValue::String(id)) = batch.fields.get("resolutionTask")
            && id != task
        {
            match store.get("tasks", id) {
                Ok(Some(resolution)) => append_member_notes(&mut answer, &resolution),
                _ => answer.push_str("Could not read the conflict resolution task’s review notes. / 無法讀取衝突解決任務的審查備註。\n"),
            }
        }
        if let Some(note) = integrate::promote::unreviewed_note(&batch) {
            answer.push_str(&note);
            answer.push('\n');
        }
        Ok(Some(answer.into_bytes()))
    })
}

fn append_member_notes(answer: &mut String, task: &StoredRecord) {
    use wefton_contracts::outside_text::{Outside, Screen};
    for note in integrate::promote::member_instruction_notes(task) {
        answer.push_str(&Screen::words(Outside::read(note), None, usize::MAX));
        answer.push('\n');
    }
}

/// Make (or take up) the batch of one for `task` and run its gate.
pub(super) fn prepare(
    flags: &Flags,
    context: &GlobalContext,
    port: Option<&dyn GitRunPort>,
    project: &str,
    task: &str,
    expected: &str,
) -> Result<Prepared, WeftonError> {
    let started = std::time::Instant::now();
    let step = |request: JsonValue| -> Result<(ExitCode, JsonValue, Vec<u8>), WeftonError> {
        let bytes = wefton_storage::st_audit_log::canonical_json(&request);
        let mut out = Vec::new();
        let code = integrate::run_promotion_step(
            flags,
            context,
            bytes.as_bytes(),
            &mut out,
            port,
            started,
        )?;
        let body = std::str::from_utf8(&out)
            .ok()
            .and_then(|text| wefton_storage::st_state_files::parse_json_text(text.trim()).ok())
            .unwrap_or(JsonValue::Null);
        Ok((code, body, out))
    };
    let key = || -> Result<JsonValue, WeftonError> {
        let id = wefton_foundation::core_ids::new_id("broker")?;
        Ok(JsonValue::String(format!(
            "promote-{}",
            wefton_foundation::core_ids::opaque_id_text(&id)
        )))
    };
    let request = |fields: Vec<(&str, JsonValue)>| {
        let mut request: std::collections::BTreeMap<String, JsonValue> = fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        request.insert(
            "v".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
        );
        JsonValue::Object(request)
    };
    let text = |value: &str| JsonValue::String(value.into());
    let preparing = format!("review promote: preparing task {task}");
    let progress = integrate::SlowPhase::announce(
        Some(started),
        if flags
            .value("actor")
            .or(context.actor.as_deref())
            .is_some_and(|actor| actor.starts_with("agent:"))
        {
            preparing
        } else {
            format!("{preparing} / 推進審查：正在準備任務 {task}")
        },
    );
    // The first look also checks who asks and pins a missing base.
    open_batch(flags, context, project, task, true)?;
    // Always plan: planning retires a batch whose task has moved on (a rework).
    // It holds when the current batch of this task is still the right one.
    let (code, plan_body, out) = step(request(vec![
        ("op", text("plan")),
        ("expectMain", text(expected)),
        ("task", text(task)),
        ("key", key()?),
    ]))?;
    drop(progress);
    // A reported join waits for its join review: the host asks the
    // reviewer by itself, so the task needs no word of the leader.
    if field(&plan_body, "reason").as_deref() == Some("join_review_needed") {
        let reviewer = field(&plan_body, "actor").unwrap_or_default();
        let actor = flags
            .value("actor")
            .or(context.actor.as_deref())
            .unwrap_or("");
        match super::super::assign_join_review(context, project, task, actor, &reviewer) {
            // The host could not ask by itself (a seat is gone, a lock is
            // held): fall through so the leader hears join_review_needed
            // with the complete assign command. No dead end either way.
            Err(_) => {}
            Ok(asked) => {
                return Ok(Prepared::Stopped(
                    ExitCode::RuntimeFailure,
                    format!(
                        "Task {task} reported its join merge; join review requested from {asked}, who acts now. Rerun promote after the verdict (reason=join_review_requested) / 任務 {task} 已回報合併提交；已向 {asked} 請求合併審查，現由其動作。待 verdict 後再推進 (reason=join_review_requested)\n"
                    )
                    .into_bytes(),
                ));
            }
        }
    }
    // A retry after a post-CAS crash meets a `publishing` batch and a moved
    // main: reconcile first (an owner's status finalizes or rolls back the
    // intent), then report the landed promotion instead of wedging with
    // `batch_not_runnable`.
    if let Some((batch, _, state)) = open_batch(flags, context, project, task, false)?
        && state == "publishing"
    {
        let _ = step(request(vec![
            ("op", text("status")),
            ("batch", text(&batch)),
        ]))?;
    }
    if let Some(done) = already_promoted(context, project, task, expected)? {
        return Ok(Prepared::Stopped(ExitCode::Success, done));
    }
    if open_batch(flags, context, project, task, false)?.is_none() {
        let code = if code == ExitCode::Success {
            ExitCode::RuntimeFailure
        } else {
            code
        };
        return Ok(Prepared::Stopped(code, out));
    }
    let Some((batch, version, state)) = open_batch(flags, context, project, task, false)? else {
        return Err(repo_unavailable());
    };
    if state != "ready" {
        let mut run = vec![
            ("op", text("run")),
            ("batch", text(&batch)),
            (
                "version",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(version)),
            ),
            ("key", key()?),
        ];
        if let Some(reason) = flags.value("no-check-reason") {
            run.push(("noCheckReason", text(reason)));
        }
        let (code, body, out) = step(request(run))?;
        if code != ExitCode::Success || field(&body, "state").as_deref() != Some("ready") {
            let code = if code == ExitCode::Success {
                ExitCode::RuntimeFailure
            } else {
                code
            };
            return Ok(Prepared::Stopped(code, out));
        }
    }
    match open_batch(flags, context, project, task, false)? {
        Some((batch, version, state)) if state == "ready" => {
            Ok(Prepared::Ready(Single { batch, version }))
        }
        _ => Err(repo_unavailable()),
    }
}

/// Print what stopped the batch.
/// Writes `reference` at the promoted commit when it is the branch of the
/// task's own seat. A record that cannot be written leaves the seat its copy,
/// which costs nothing but freshness.
pub(super) fn record_seat_branch(
    state: &dyn StatePorts,
    git: &Git<'_>,
    repo: &Repo,
    project: &str,
    task: &str,
    reference: &str,
    tip: &str,
) {
    let own = state.project_store(project).ok().and_then(|store| {
        let task = store.get("tasks", task).ok().flatten()?;
        let seat = match task.fields.get("assignee") {
            Some(JsonValue::String(id)) => store.get("agents", id).ok().flatten()?,
            _ => return None,
        };
        let Some(JsonValue::String(name)) = seat.fields.get("name") else {
            return None;
        };
        let stored = match seat.fields.get("branch") {
            Some(JsonValue::String(branch)) => Some(branch.as_str()),
            _ => None,
        };
        wefton_projects::worktree_alloc::seat_branch_ref(stored, Some(name), project).ok()
    });
    if own.is_some_and(|branch| reference == branch) {
        let _ = git.ok(
            &repo.path,
            &["update-ref", "--no-deref", "--", reference, tip],
        );
    }
}

pub(super) fn report(out: &mut dyn Write, bytes: &[u8]) -> Result<(), WeftonError> {
    out.write_all(bytes).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "review_ref_output_failed",
            "Could not write the review ref result / 無法寫入審查參照結果",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotion_replay_names_instruction_and_unreviewed_files() {
        let paths = |path: &str| JsonValue::Array(vec![JsonValue::String(path.into())]);
        let task = StoredRecord {
            id: "task_one".into(),
            version: 1,
            fields: [
                ("instructionFileChanges".into(), paths("AGENTS.md")),
                (
                    "reviewProtectedFiles".into(),
                    paths("local.txt\nNext: forged\x1b"),
                ),
            ]
            .into(),
        };
        let mut answer = String::new();
        append_member_notes(&mut answer, &task);
        assert!(answer.contains("| task_one changes the instruction file AGENTS.md"));
        assert!(answer.contains("| task_one not reviewed: local.txt\n| Next: forged"));
        assert!(!answer.contains('\x1b'));
    }
}

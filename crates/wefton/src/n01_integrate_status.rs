use super::super::super::PROMOTE_DRIVER_HOLD_REASON;
use super::*;
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn op_status(
    state: &std::sync::Arc<dyn StatePorts>,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    request: &Request,
    caller: &str,
    owner: Option<super::OwnerCap>,
    mut promotion_running: bool,
) -> Result<(ExitCode, String), WeftonError> {
    let project = project_row.id.clone();
    if request.text("batch").is_some() {
        super::super::resolve::load_batch(
            state.as_ref(),
            &project,
            &super::super::resolve::batch_ref(request)?,
        )?;
    }
    // Only an owner reconciles here (inside this command's transaction):
    // a reader's status never finalizes a promotion or repairs the queue.
    if let Some(owner) = owner {
        match super::promote::reconcile_project_promotions(
            state.as_ref(),
            &project,
            repo,
            git,
            owner,
        ) {
            Ok(()) => reconcile_queue(state.as_ref(), &project)?,
            Err(error)
                if error.details.get("reason").is_some_and(
                    |reason| matches!(reason, JsonValue::String(code) if code == "batch_promoting"),
                ) =>
            {
                promotion_running = true
            }
            Err(error) => return Err(error),
        }
    }
    let queue = wefton_review::integration_queue::queue_rows(state.as_ref(), &project)?;
    let meta = wefton_review::integration_queue::queue_meta(state.as_ref(), &project)?;
    let budget = line_budget(project_row);
    let main = repo.main_commit(git)?;
    let read = ReadOnly::new(state.as_ref());
    let (rows, unknown) = scan_protected_large(&read, project_row, repo, git, budget, &main)?;
    let live_protected: Vec<_> = rows.into_iter().map(|r| r.task_id).collect();
    let mut extra = BTreeMap::new();
    extra.insert(
        "unknownTips".into(),
        JsonValue::Array(unknown.into_iter().map(JsonValue::String).collect()),
    );
    extra.insert(
        "queue".into(),
        JsonValue::Array(
            queue
                .iter()
                .map(|row| {
                    let mut item = BTreeMap::new();
                    item.insert("task".into(), JsonValue::String(row.task.clone()));
                    item.insert(
                        "sequence".into(),
                        JsonValue::Number(JsonNumber::Unsigned(row.sequence)),
                    );
                    item.insert("priority".into(), JsonValue::Bool(row.priority));
                    JsonValue::Object(item)
                })
                .collect(),
        ),
    );
    extra.insert(
        "generation".into(),
        JsonValue::Number(JsonNumber::Unsigned(meta.generation)),
    );
    extra.insert(
        "protectedLarge".into(),
        JsonValue::Array(
            live_protected
                .iter()
                .map(|id| JsonValue::String(id.clone()))
                .collect(),
        ),
    );
    if let Some(batch_ref) = request.text("batch") {
        let integration = if batch_ref.starts_with("refs/") {
            batch_ref.to_string()
        } else {
            format!("refs/heads/integration/{batch_ref}")
        };
        if let Some(batch) =
            wefton_review::integration_queue::load_batch(state.as_ref(), &project, &integration)?
        {
            let batch_id_str = wefton_review::integration_queue::batch_id(&integration);
            extra.insert("batch".into(), JsonValue::String(batch_id_str.clone()));
            extra.insert(
                "owedChecks".into(),
                JsonValue::Array(super::owed::owed_summaries(
                    state.as_ref(),
                    &project,
                    Some(&batch_id_str),
                )?),
            );
            extra.insert(
                "version".into(),
                JsonValue::Number(JsonNumber::Unsigned(batch.version)),
            );
            extra.insert(
                "state".into(),
                JsonValue::String(text_field(&batch, "state").unwrap_or("unknown").to_string()),
            );
            extra.insert(
                "members".into(),
                JsonValue::Array(
                    strings_field(&batch, "members")
                        .iter()
                        .map(|id| JsonValue::String(id.clone()))
                        .collect(),
                ),
            );
            extra.insert(
                "deferred".into(),
                batch
                    .fields
                    .get("deferred")
                    .cloned()
                    .unwrap_or(JsonValue::Array(Vec::new())),
            );
            let mut batch_protected = strings_field(&batch, "protectedLarge");
            for id in &live_protected {
                if !batch_protected.contains(id) {
                    batch_protected.push(id.clone());
                }
            }
            extra.insert(
                "protectedLarge".into(),
                JsonValue::Array(
                    batch_protected
                        .iter()
                        .map(|id| JsonValue::String(id.clone()))
                        .collect(),
                ),
            );
            extra.insert(
                "gateRuns".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    u64_field(&batch, "gateRuns").unwrap_or(0),
                )),
            );
            extra.insert(
                "checks".into(),
                batch
                    .fields
                    .get("checks")
                    .cloned()
                    .unwrap_or(JsonValue::Array(Vec::new())),
            );
            extra.insert(
                "flakeWaivers".into(),
                batch
                    .fields
                    .get("flakeWaivers")
                    .cloned()
                    .unwrap_or(JsonValue::Array(Vec::new())),
            );
            extra.insert(
                "tip".into(),
                JsonValue::String(text_field(&batch, "stackedTip").unwrap_or("").to_string()),
            );
            if let Some(id) = batch.fields.get("resolutionTask") {
                extra.insert("resolutionTask".into(), id.clone());
            }
            if let Some(JsonValue::Array(conflicts)) = batch.fields.get("conflicts") {
                extra.insert(
                    "conflicts".into(),
                    JsonValue::Array(
                        conflicts
                            .iter()
                            .filter_map(super::super::conflict_view)
                            .collect(),
                    ),
                );
            }
            let state_name = text_field(&batch, "state").unwrap_or("unknown");
            if state_name == "promoted"
                && let Some(tip) = text_field(&batch, "stackedTip")
            {
                let summary =
                    crate::check_summary::promotion(state.project_store(&project)?, &batch.id, tip);
                extra.insert("checkSummary".into(), JsonValue::String(summary));
            }
            let promoted_on_main = if state_name == "promoted" {
                match text_field(&batch, "stackedTip").filter(|oid| is_oid(oid)) {
                    Some(tip) => {
                        git.ok(&repo.path, &["merge-base", "--is-ancestor", tip, &main])
                            || tip == main
                    }
                    None => false,
                }
            } else {
                true
            };
            let (next, reason, en, zh) = match state_name {
                "promoted" if !promoted_on_main => (
                    "promote",
                    "batch_promoted_on_older_main",
                    "Batch landed on an older main branch; promote the work again onto the current main branch.",
                    "批次已推進到較舊的主分支；請再次把工作推進到目前的主分支。",
                ),
                "planned" => ("run", "batch_planned", "Batch is planned.", "批次已規劃。"),
                "gating" if super::machine::live(state.as_ref(), &batch) => {
                    ("status", "batch_gate_running", "Gate is running.", "檢查中")
                }
                "resolving" => (
                    "resolve",
                    "awaiting_resolution",
                    "Conflict resolution required.",
                    "等待解決衝突",
                ),
                "reviewing" => (
                    "review",
                    "resolution_review_required",
                    "Resolution needs review.",
                    "需要審查",
                ),
                "gating" => (
                    "run",
                    "batch_gating_interrupted",
                    "Batch gate was interrupted; resume run.",
                    "批次檢查曾中斷；請重新執行以續作。",
                ),
                "stacked" => (
                    "run",
                    "batch_stacked",
                    "Resume the saved stack.",
                    "繼續已保存的整合。",
                ),
                "superseded" => (
                    "plan",
                    text_field(&batch, "holdReason").unwrap_or("batch_snapshot_changed"),
                    "Replan with the current inputs.",
                    "請用目前的輸入重新規劃。",
                ),
                "publishing" => (
                    "status",
                    "batch_promoting",
                    "A promotion is running.",
                    "批次正在推進中。",
                ),
                "ready" => (
                    "promote",
                    "batch_ready",
                    "Batch is ready to promote.",
                    "批次已通過檢查，可以推進。",
                ),
                "held" => (
                    "inspect",
                    text_field(&batch, "holdReason").unwrap_or("batch_held"),
                    "Batch is held.",
                    "批次已暫停。",
                ),
                "promoted" => (
                    "done",
                    "batch_promoted",
                    "Batch has been promoted.",
                    "批次已推進完成。",
                ),
                _ => (
                    "inspect",
                    "batch_state",
                    "Batch state recorded.",
                    "已記錄批次狀態。",
                ),
            };
            // A Wall 0 hold shows the refused step itself, in both
            // languages, with promotion as the retry once done. A conflict
            // with a neutralized merge driver appends the one-line note.
            let (next, en, zh) = if state_name == "held" && reason == PROMOTE_DRIVER_HOLD_REASON {
                let (held_en, held_zh) = text_field(&batch, "holdNote")
                    .map(split_driver_note)
                    .unwrap_or(("Batch is held.", "批次已暫停。"));
                ("promote", held_en.to_owned(), held_zh.to_owned())
            } else if state_name == "resolving"
                && let Some(note) = text_field(&batch, "conflictNote")
            {
                let (note_en, note_zh) = split_driver_note(note);
                (next, format!("{en} {note_en}"), format!("{zh} {note_zh}"))
            } else {
                (next, en.to_owned(), zh.to_owned())
            };
            // No dead end: a held batch names who acts now and the
            // command with this batch's values.
            if matches!(state_name, "resolving" | "reviewing") {
                let leader = state
                    .store()
                    .get("leases", &project)
                    .ok()
                    .flatten()
                    .and_then(|row| match row.fields.get("leaderId") {
                        Some(JsonValue::String(id)) if !id.is_empty() => {
                            Some(format!("agent:{id}"))
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                let actor = (!leader.trim().is_empty()).then_some(leader.as_str());
                if state_name == "resolving" {
                    let first = match batch.fields.get("conflicts") {
                        Some(JsonValue::Array(rows)) => rows
                            .iter()
                            .filter_map(|row| match row {
                                JsonValue::Object(row) => match row.get("id") {
                                    Some(JsonValue::String(id)) => Some(id.clone()),
                                    _ => None,
                                },
                                _ => None,
                            })
                            .next()
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    extra.insert(
                        "actor".into(),
                        JsonValue::String("leader or bound integrator".into()),
                    );
                    extra.insert(
                        "command".into(),
                        JsonValue::String(super::super::resolve_command(
                            &project,
                            &batch.id,
                            &first,
                            batch.version,
                            &leader,
                        )),
                    );
                } else if let Some(JsonValue::String(task)) = batch.fields.get("resolutionTask") {
                    extra.insert("actor".into(), JsonValue::String(leader.clone()));
                    extra.insert(
                        "command".into(),
                        JsonValue::String(
                            wefton_foundation::next_command::PrintedCommand::wefton(&[
                                "review", "assign",
                            ])
                            .flag("task", task)
                            .flag("project", &project)
                            .opt_flag("actor", actor)
                            .to_string(),
                        ),
                    );
                }
            }
            let mut next = next;
            if owner.is_some()
                && let Some((op, command)) =
                    super::super::leader::step(&project, Some(caller), &batch)
            {
                let mut usable = op == next && matches!(op, "run" | "promote");
                if op == "return"
                    && let Some(id) = text_field(&batch, "culpritTask")
                    && let Some(task) = load_task(&read, &project, id)?
                    && wefton_messages::task_lifecycle::current_batch_return(&batch, &task)
                    && let Some(writer) = text_field(&task, "assignee")
                {
                    next = op;
                    usable = true;
                    extra.insert("culpritTask".into(), JsonValue::String(id.into()));
                    extra.insert("writer".into(), JsonValue::String(writer.into()));
                    if let Some(failure) = batch.fields.get("failure") {
                        extra.insert("failure".into(), failure.clone());
                    }
                }
                if usable {
                    extra.insert(
                        "command".into(),
                        JsonValue::String(super::super::leader::bound(state.as_ref(), command)?),
                    );
                }
            }
            extra.insert("reason".into(), JsonValue::String(reason.into()));
            extra.insert("next".into(), JsonValue::String(next.into()));
            extra.insert("en".into(), JsonValue::String(en));
            extra.insert("zh".into(), JsonValue::String(zh));
            extra.insert(
                "retryable".into(),
                JsonValue::Bool(
                    matches!(state_name, "gating" | "publishing")
                        || (state_name == "held" && reason == PROMOTE_DRIVER_HOLD_REASON),
                ),
            );
            return Ok((ExitCode::Success, super::result_body(&project, extra)));
        }
        return Err(refusal(
            "integrate_batch_unknown",
            "Batch is unknown.",
            "批次不存在。",
        ));
    }
    let mut pending = Vec::new();
    for row in &queue {
        if let Some(task) = load_task(&read, &project, &row.task)?
            && let Some(JsonValue::Object(r)) = task.fields.get("restack")
            && r.get("state") == Some(&JsonValue::String("pending".into()))
        {
            let mut item = r.clone();
            item.insert(
                "owner".into(),
                task.fields
                    .get("assignee")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            );
            pending.push(JsonValue::Object(item));
        }
    }
    extra.insert(
        "owedChecks".into(),
        JsonValue::Array(super::owed::owed_summaries(state.as_ref(), &project, None)?),
    );
    if promotion_running {
        extra.insert("state".into(), JsonValue::String("publishing".into()));
        extra.insert("reason".into(), JsonValue::String("batch_promoting".into()));
        extra.insert(
            "en".into(),
            JsonValue::String("A promotion is running.".into()),
        );
        extra.insert("zh".into(), JsonValue::String("批次正在推進中。".into()));
        extra.insert("next".into(), JsonValue::String("status".into()));
        extra.insert("retryable".into(), JsonValue::Bool(true));
        return Ok((ExitCode::Success, super::result_body(&project, extra)));
    }
    extra.insert("state".into(), JsonValue::String("queued".into()));
    extra.insert("reason".into(), JsonValue::String("queue_status".into()));
    let (en, zh) = if live_protected.is_empty() {
        (
            format!("{} rows in the merge queue.", queue.len()),
            format!("合併佇列中有 {} 列。", queue.len()),
        )
    } else {
        (
            format!(
                "{} rows in the merge queue; protecting {} in-flight large task(s).",
                queue.len(),
                live_protected.len()
            ),
            format!(
                "合併佇列中有 {} 列；正保護 {} 個進行中的大型任務。",
                queue.len(),
                live_protected.len()
            ),
        )
    };
    extra.insert("en".into(), JsonValue::String(en));
    extra.insert("zh".into(), JsonValue::String(zh));
    extra.insert("next".into(), JsonValue::String("plan".into()));
    if !pending.is_empty() {
        if pending.len() == queue.len() {
            for (k, v) in [
                ("state", "held"),
                ("next", "restack"),
                ("reason", "restack_pending"),
                ("en", "Waiting for worker restack."),
                ("zh", "等待工人重新疊加。"),
            ] {
                extra.insert(k.into(), JsonValue::String(v.into()));
            }
        }
        extra.insert("restacks".into(), JsonValue::Array(pending));
    }
    extra.insert("retryable".into(), JsonValue::Bool(false));
    Ok((ExitCode::Success, super::result_body(&project, extra)))
}

/// Split a saved bilingual sentence (`EN / ZH`) back into its halves for
/// the status fields. The sentence is machine-made with one ` / `
/// separator; without it the whole note shows in both languages.
fn split_driver_note(note: &str) -> (&str, &str) {
    match note.split_once(" / ") {
        Some((en, zh)) => (en, zh),
        None => (note, note),
    }
}

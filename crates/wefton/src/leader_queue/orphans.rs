use super::*;

/// The handover step for an orphaned task: the handover command with
/// a real free seat when one is free, else the inspection command —
/// the text then uses words, never a command with a placeholder.
fn orphan_handover(
    store: &dyn StorePort,
    project: &str,
    id: &str,
    actor_flag: Option<&str>,
) -> Result<(String, Option<String>), WeftonError> {
    use wefton_foundation::next_command::PrintedCommand;
    let show = PrintedCommand::wefton(&["task", "show"])
        .arg(id)
        .flag("project", project)
        .opt_flag("actor", actor_flag)
        .to_string();
    match crate::task_close::task_settlement::first_idle_worker(store, project) {
        Ok(Some(target)) => {
            let cmd = PrintedCommand::wefton(&["task", "hand-over"])
                .arg(id)
                .flag("agent", &target)
                .flag("project", project)
                .opt_flag("actor", actor_flag)
                .to_string();
            Ok((cmd, Some(target)))
        }
        Ok(None) => Ok((show, None)),
        // A seat scan that cannot be read is not "nobody is free":
        // the caller names the failed read instead of a handover.
        Err(e) => Err(e),
    }
}

/// The orphan item when the free-seat scan cannot be read: one
/// sentence naming the unreadable scan plus the command to look
/// with, and no handover suggestion.
fn orphan_scan_failed(
    kind: &'static str,
    project: &str,
    row: &StoredRecord,
    state: String,
    sentence: String,
    error: WeftonError,
) -> QueueItem {
    let mut screen = Screen::default();
    screen.ours(sentence);
    screen.outside(Outside::read(error.message), None, 2048);
    let (since, since_ms) = task_since(row);
    QueueItem {
        kind,
        project: project.to_string(),
        task: Some(row.id.clone()),
        text: screen.render(),
        next: Some("wefton doctor".to_string()),
        item_id: row.id.clone(),
        state,
        since,
        since_ms,
        more: 0,
        receipt: None,
    }
}

/// An interrupted hand-over fences asks even when no request is
/// queued. A successor needs the destination to finish the move.
pub(crate) fn unfinished_handover(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    actor: Option<&str>,
) -> Option<QueueItem> {
    use wefton_foundation::next_command::PrintedCommand;
    let to = wefton_feature_ports::task_wait::pending_handover_target(row)?;
    let id = &row.id;
    let actor = actor.filter(|a| !a.trim().is_empty() && *a != "human:runner");
    let state = format!("handover:{to}");
    let target = store.get("agents", to).and_then(|seat| {
        if seat
            .as_ref()
            .is_some_and(wefton_feature_ports::request::retired)
        {
            crate::task_close::task_settlement::first_idle_worker_except(
                store,
                project,
                field(row, "assignee"),
            )
        } else {
            Ok(Some(to.to_string()))
        }
    });
    let (action, reason) = match target {
        Ok(Some(target)) => {
            let mut action = PrintedCommand::wefton(&["task", "hand-over"])
                .arg(id)
                .flag("agent", &target);
            if target == to
                && matches!(row.fields.get("carriedWork"), Some(JsonValue::Object(work))
                if work.get("kind").and_then(text_of) == Some("skipped"))
            {
                action = action.arg("--without-work");
            }
            let reason = if target == to {
                format!(
                    "task {id} has an unfinished hand-over to {to} / 任務 {id} 移交給 {to} 尚未完成"
                )
            } else {
                format!(
                    "task {id} hand-over target {to} retired. Hand it to {target} / 任務 {id} 移交目標 {to} 已退役，請移交給 {target}"
                )
            };
            (action, reason)
        }
        Ok(None) => (
            PrintedCommand::wefton(&["agent", "list"]),
            format!(
                "task {id} hand-over target {to} retired. Free or spawn another worker / 任務 {id} 移交目標 {to} 已退役，請釋出或新增工人"
            ),
        ),
        Err(error) => {
            return Some(orphan_scan_failed(
                "question",
                project,
                row,
                state,
                format!(
                    "task {id} has an unfinished hand-over. Check the seats with `wefton doctor` / 任務 {id} 移交尚未完成，請以 `wefton doctor` 檢查席位"
                ),
                error,
            ));
        }
    };
    let cmd = action
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string();
    let (since, since_ms) = task_since(row);
    Some(QueueItem {
        kind: "question",
        project: project.to_string(),
        task: Some(id.clone()),
        text: format!("{reason}\nNext: `{cmd}`"),
        next: Some(cmd),
        item_id: id.clone(),
        state,
        since,
        since_ms,
        more: 0,
        receipt: None,
    })
}

/// A task may still name a retired seat: the orphaned task waits for
/// a new worker or reviewer, and the inbox names the handover instead
/// of staying silent about it. Worker orphans read as questions (the
/// leader must act); reported orphans keep the reported kind. A
/// reported task whose worker is gone stays silent until its review
/// says FAIL — only then must the leader give the rework to a new
/// worker.
pub(super) fn orphan_item(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    actor: Option<&str>,
) -> Option<QueueItem> {
    use wefton_foundation::next_command::PrintedCommand;
    let state = field(row, "state").unwrap_or("?");
    let id = row.id.as_str();
    let actor_flag = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner");
    if matches!(state, "ASSIGNED" | "IN_PROGRESS" | "READY" | "PENDING")
        && let Some(assignee) = crate::next_commands::retired_assignee(store, row)
    {
        let (cmd, target) = match orphan_handover(store, project, id, actor_flag) {
            Ok(pair) => pair,
            Err(e) => {
                return Some(orphan_scan_failed(
                    "question",
                    project,
                    row,
                    format!("{state}:orphan:{assignee}"),
                    format!(
                        "task {id} {state}, its worker {assignee} is retired; the agents list cannot be read: run `wefton doctor` to inspect the store / 任務 {id} {state}，其工人 {assignee} 已退役；席位表無法讀取：請執行 `wefton doctor` 檢查儲存"
                    ),
                    e,
                ));
            }
        };
        let text = match target {
            Some(_) => format!(
                "task {id} {state}, its worker {assignee} is retired. Next: `{cmd}` / 任務 {id} {state}，其工人 {assignee} 已退役。下一步：`{cmd}`"
            ),
            None => format!(
                "task {id} {state}, its worker {assignee} is retired; no idle worker is free: free or spawn one, then hand the task over to it. Next: `{cmd}` / 任務 {id} {state}，其工人 {assignee} 已退役；沒有空閒的工人：請先釋出或新增一位工人，再將任務移交給它。下一步：`{cmd}`"
            ),
        };
        let (since, since_ms) = task_since(row);
        return Some(QueueItem {
            kind: "question",
            project: project.to_string(),
            task: Some(row.id.clone()),
            text,
            next: Some(cmd),
            item_id: row.id.clone(),
            state: format!("{state}:orphan:{assignee}"),
            since,
            since_ms,
            more: 0,
            receipt: None,
        });
    }
    if matches!(state, "REPORTED") {
        if let Some(assignee) = crate::next_commands::retired_assignee(store, row)
            && crate::next_commands::restack_pending(row)
        {
            let (cmd, target) = match orphan_handover(store, project, id, actor_flag) {
                Ok(pair) => pair,
                Err(e) => {
                    return Some(orphan_scan_failed(
                        "reported",
                        project,
                        row,
                        format!("REPORTED:orphan-worker:{assignee}"),
                        format!(
                            "task {id} REPORTED, its worker {assignee} is retired and a restack merge is pending; the agents list cannot be read: run `wefton doctor` to inspect the store / 任務 {id} 已回報，其工人 {assignee} 已退役且有待合併的重排；席位表無法讀取：請執行 `wefton doctor` 檢查儲存"
                        ),
                        e,
                    ));
                }
            };
            let text = match target {
                Some(_) => format!(
                    "task {id} REPORTED, its worker {assignee} is retired and a restack merge is pending. Next: `{cmd}` / 任務 {id} 已回報，其工人 {assignee} 已退役且有待合併的重排。下一步：`{cmd}`"
                ),
                None => format!(
                    "task {id} REPORTED, its worker {assignee} is retired and a restack merge is pending; no idle worker is free: free or spawn one, then hand the task over to it. Next: `{cmd}` / 任務 {id} 已回報，其工人 {assignee} 已退役且有待合併的重排；沒有空閒的工人：請先釋出或新增一位工人，再將任務移交給它。下一步：`{cmd}`"
                ),
            };
            let (since, since_ms) = task_since(row);
            return Some(QueueItem {
                kind: "reported",
                project: project.to_string(),
                task: Some(row.id.clone()),
                text,
                next: Some(cmd),
                item_id: row.id.clone(),
                state: format!("REPORTED:orphan-worker:{assignee}"),
                since,
                since_ms,
                more: 0,
                receipt: None,
            });
        }
        if let Some((gone, reviewer)) = crate::next_commands::fail_with_worker_gone(store, row) {
            let (cmd, target) = match orphan_handover(store, project, id, actor_flag) {
                Ok(pair) => pair,
                Err(e) => {
                    return Some(orphan_scan_failed(
                        "reported",
                        project,
                        row,
                        format!("REPORTED:fail-worker-gone:{gone}"),
                        format!(
                            "task {id} REPORTED, review FAIL by {reviewer}; the worker {gone} is gone; the agents list cannot be read: run `wefton doctor` to inspect the store / 任務 {id} 已回報，審查者 {reviewer} 未通過；其工人 {gone} 已退役；席位表無法讀取：請執行 `wefton doctor` 檢查儲存"
                        ),
                        e,
                    ));
                }
            };
            let text = match target {
                Some(target) => format!(
                    "task {id} REPORTED, review FAIL by {reviewer}; the worker {gone} is gone: give it to {target} with `{cmd}` / 任務 {id} 已回報，審查者 {reviewer} 未通過；其工人 {gone} 已退役：請以 `{cmd}` 交給 {target}"
                ),
                None => format!(
                    "task {id} REPORTED, review FAIL by {reviewer}; the worker {gone} is gone; no idle worker is free: free or spawn one, then give it the rework. Next: `{cmd}` / 任務 {id} 已回報，審查者 {reviewer} 未通過；其工人 {gone} 已退役；沒有空閒的工人：請先釋出或新增一位工人，再將返工交給它。下一步：`{cmd}`"
                ),
            };
            let (since, since_ms) = task_since(row);
            return Some(QueueItem {
                kind: "reported",
                project: project.to_string(),
                task: Some(row.id.clone()),
                text,
                next: Some(cmd),
                item_id: row.id.clone(),
                state: format!("REPORTED:fail-worker-gone:{gone}"),
                since,
                since_ms,
                more: 0,
                receipt: None,
            });
        }
        if let Some(reviewer) = crate::next_commands::retired_reviewer_awaited(store, row) {
            let target = crate::next_commands::first_idle_reviewer(store, project);
            let cmd = PrintedCommand::wefton(&["review", "assign"])
                .arg(id)
                .flag("project", project)
                .opt_flag("reviewer", target.as_deref())
                .opt_flag("actor", actor_flag)
                .to_string();
            let text = format!(
                "task {id} REPORTED, its reviewer {reviewer} is retired. Next: `{cmd}` / 任務 {id} 已回報，其審查者 {reviewer} 已退役。下一步：`{cmd}`"
            );
            let (since, since_ms) = task_since(row);
            return Some(QueueItem {
                kind: "reported",
                project: project.to_string(),
                task: Some(row.id.clone()),
                text,
                next: Some(cmd),
                item_id: row.id.clone(),
                state: format!("REPORTED:orphan-reviewer:{reviewer}"),
                since,
                since_ms,
                more: 0,
                receipt: None,
            });
        }
    }
    None
}

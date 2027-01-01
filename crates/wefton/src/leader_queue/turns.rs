use super::*;

/// Held seats from the same `runtime-holds` records `status` reads,
/// each with its held-until: taking the inbox never removes them. A
/// `--agent` watch keeps them: a hold stops a pool, not one agent.
pub(super) fn hold_items(
    root: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    now_ms: u64,
) -> Vec<QueueItem> {
    let mut holds = match wefton_usage::runtime_holds::peek_all(root, now_ms) {
        Ok(holds) => holds,
        Err(e) => return vec![error_item(project_id, "runtime-holds", e)],
    };
    holds.sort_by(|left, right| {
        (left.pool(), left.quota_group()).cmp(&(right.pool(), right.quota_group()))
    });
    holds
        .into_iter()
        .map(|hold| {
            let until_ms = wefton_usage::runtime_holds::deadline(&hold);
            let until = until_ms.map_or_else(
                || "held; reset time unknown".to_string(),
                |at| format!("held until {}", iso_from_ms(at)),
            );
            let until_zh = until_ms.map_or_else(
                || "暫停；重設時間未知".to_string(),
                |at| format!("暫停至 {}", iso_from_ms(at)),
            );
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["runtime-hold", "clear"])
                    .flag("pool", hold.pool())
                    .flag("group", hold.quota_group())
                    .opt_flag(
                        "actor",
                        actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner"),
                    )
                    .to_string();
            QueueItem {
                kind: "hold",
                project: project_id.to_string(),
                task: None,
                text: format!(
                    "{} ({}): {until}; to release now: `{command}` / {}（{}）：{until_zh}；立即清除：`{command}`",
                    hold.pool(),
                    hold.quota_group(),
                    hold.pool(),
                    hold.quota_group(),
                ),
                next: Some(command),
                item_id: format!("{}:{}", hold.pool(), hold.quota_group()),
                state: format!(
                    "hold:{}",
                    until_ms.map_or_else(|| "none".to_string(), |at| at.to_string())
                ),
                since: iso_from_ms(hold.set_at),
                since_ms: hold.set_at,
                more: 0,
                receipt: None,
            }
        })
        .collect()
}

fn turn_count(row: &StoredRecord, key: &str) -> u64 {
    match row.fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => {
            *value
        }
        _ => 0,
    }
}

/// Turns that ended without an answer, from the same
/// `turn-continuations` records `status` reads: the open task whose
/// agent's last turns brought no answer, with why. A `--agent` watch
/// keeps only that agent's turns, as the events do.
pub(super) fn ended_items(
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> Vec<QueueItem> {
    let mut rows = match store.list_bounded(
        "turn-continuations",
        &|row| {
            field(row, "projectId") == Some(project_id)
                && turn_count(row, "count") > 0
                && agent.is_none_or(|want| field(row, "agentId") == Some(want))
        },
        4096,
        100_000,
    ) {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        Ok(_) => return vec![limit_item(project_id, "turn-continuations")],
        Err(e) => return vec![error_item(project_id, "turn-continuations", e)],
    };
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    let mut items = Vec::new();
    for row in &rows {
        let task_id = field(row, "taskId").unwrap_or_default();
        let open = match store.get("tasks", task_id) {
            Ok(task) => task,
            Err(e) => {
                items.push(error_item(project_id, "tasks", e));
                break;
            }
        }
        .is_some_and(|task| matches!(field(&task, "state"), Some("ASSIGNED" | "IN_PROGRESS")));
        if !open {
            continue;
        }
        let agent_id = Screen::label(Outside::read(field(row, "agentId").unwrap_or_default()));
        let task_name = Screen::label(Outside::read(task_id));
        let reason = field(row, "reason").unwrap_or_default();
        let running = turn_count(row, "running");
        let mut screen = Screen::default();
        screen.ours(format!("{agent_id} on {task_name}:"));
        screen.outside(Outside::read(reason), None, usize::MAX);
        if running > 0 {
            screen.ours(format!("ended while {running} commands were running"));
        }
        let count = turn_count(row, "count");
        let told = turn_count(row, "told") == 1;
        let owed = turn_count(row, "owed") == 1;
        let refused = row.fields.get("refused") == Some(&JsonValue::Bool(true));
        let line = if refused {
            String::new()
        } else if owed {
            format!(
                "stopped after {count} turns, no leader to tell yet: it is told as soon as there is one / 已停止接續，目前沒有領導者可通知，一有領導者就會通知"
            )
        } else if told {
            format!(
                "no longer continued after {count} turns, the leader was told / 連續 {count} 回合沒有回覆，已停止自動接續並通知領導者"
            )
        } else {
            format!("continued {count} time(s) / 已自動接續 {count} 次")
        };
        let command = wefton_feature_ports::task_wait::show_command(task_id, project_id, actor);
        if !line.is_empty() {
            screen.ours(line);
        }
        screen.ours(format!("Next: `{command}` / 下一步：`{command}`"));
        items.push(QueueItem {
            kind: "ended",
            project: project_id.to_string(),
            task: Some(task_id.to_string()),
            text: screen.render(),
            next: Some(command),
            item_id: row.id.clone(),
            state: format!(
                "ended:{count}:{told}:{owed}:{refused}:{running}:{reason}",
                told = u64::from(told),
                owed = u64::from(owed),
                refused = u64::from(refused),
            ),
            since: "-".to_string(),
            since_ms: 0,
            more: 0,
            receipt: None,
        });
    }
    items
}

/// Messages that failed repeatedly before sending, from the same
/// records `status` reads, bounded the same way. A `--agent` watch
/// keeps only that agent's messages, as the events do.
pub(super) fn failed_start_items(
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> Vec<QueueItem> {
    use wefton_messages::tasks_messages::{
        recovery_settlement::ROUTE_RUN_ID, route_owner::START_FAILED,
    };
    use wefton_state_ports::store::Bounded;
    let rows = store.list_bounded(
        "messages",
        &|row| {
            field(row, "project_id") == Some(project_id)
                && field(row, "outcome") == Some(START_FAILED)
                && agent.is_none_or(|want| {
                    field(row, "to") == Some(want) || field(row, "from") == Some(want)
                })
        },
        256,
        100_000,
    );
    let mut items = Vec::new();
    match rows {
        Ok(Bounded::Complete(rows)) => {
            let mut rows = rows;
            rows.sort_by(|left, right| left.id.cmp(&right.id));
            for message in &rows {
                if !wefton_feature_ports::task_wait::delivery_message(store, message)
                    .unwrap_or(true)
                {
                    continue;
                }
                let run = Screen::label(Outside::read(
                    field(message, ROUTE_RUN_ID).unwrap_or_default(),
                ));
                let id = Screen::label(Outside::read(&message.id));
                let command =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
                        .arg(&message.id)
                        .opt_flag(
                            "actor",
                            actor.filter(|actor| {
                                !actor.trim().is_empty() && *actor != "human:runner"
                            }),
                        )
                        .to_string();
                items.push(QueueItem {
                    kind: "ended",
                    project: project_id.to_string(),
                    task: None,
                    text: format!(
                        "message {} (run {run}): failed repeatedly before sending / 訊息 {}（執行 {run}）在送出前連續失敗. Next: `{command}` / 下一步：`{command}`",
                        id, id
                    ),
                    next: Some(command),
                    item_id: message.id.clone(),
                    state: "failed-start".to_string(),
                    since: "-".to_string(),
                    since_ms: 0,
                    more: 0,
                    receipt: None,
                });
            }
        }
        Err(e) => items.push(error_item(project_id, "messages", e)),
        _ => items.push(QueueItem {
            kind: "ended",
            project: project_id.to_string(),
            task: None,
            text: "Failed-start scan exceeded its limit / 失敗啟動的掃描已達上限".to_string(),
            next: None,
            item_id: "failed-start-scan".to_string(),
            state: "failed-start-scan".to_string(),
            since: "-".to_string(),
            since_ms: 0,
            more: 0,
            receipt: None,
        }),
    }
    items
}

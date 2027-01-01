use super::*;
use wefton_contracts::outside_text::{OutsideText, PersonStyle};
use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
use wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD;
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
use wefton_state_ports::store::StoredRecord;

fn topic_declined(reply: &str) -> bool {
    let beginning: String = reply.trim_start().chars().take(240).collect();
    let beginning = beginning.to_lowercase().replace('’', "'");
    let starts_as_reply = ["i ", "i'm ", "sorry", "as an ai", "as a language model"]
        .iter()
        .any(|start| beginning.starts_with(start));
    starts_as_reply
        && [
            "cannot help with",
            "can't help with",
            "cannot help you with",
            "can't help you with",
            "cannot assist with",
            "can't assist with",
            "cannot assist you with",
            "can't assist you with",
            "unable to help with",
            "unable to assist with",
            "unable to help you with",
            "unable to assist you with",
            "not able to help with",
            "not able to assist with",
            "cannot provide assistance with",
            "can't provide assistance with",
        ]
        .iter()
        .any(|phrase| beginning.contains(phrase))
}

/// The sentence about another maker to turn to: a runtime (with the model
/// it would be started with), or why none can be named.
fn alternate_vendor(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
) -> Result<Option<String>, WeftonError> {
    use wefton_contracts::runtime_list::vendor::vendor_of_runtime_model;
    use wefton_feature_ports::launch_judge::{as_worked, plan};
    use wefton_feature_ports::models::ModelService;
    use wefton_feature_ports::plugins::PluginService;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let Some(agent) = store.get("agents", &turn.agent_id)? else {
        return Ok(None);
    };
    let agent = as_worked(store, agent, None)?;
    let Some(current) = text(&agent.fields, "runtimePluginId") else {
        return Ok(None);
    };
    let model = text(&agent.fields, "modelId").unwrap_or("");
    let vendor = vendor_of_runtime_model(current, model);
    let policy = coordinator._services.spawn_model_policy().ok();
    let candidates: Vec<_> = coordinator
        ._services
        .manifest_inventory()?
        .into_iter()
        .filter(|entry| entry.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .map(|entry| entry.id)
        .filter(|id| {
            coordinator
                ._transports
                .iter()
                .any(|transport| transport.runtime_id() == Some(id.as_str()))
        })
        .map(|id| plan(policy.as_ref(), &id, "worker", None, None, None))
        .collect();
    Ok(other_maker(
        (&turn.agent_id, current, model),
        &vendor,
        &candidates,
        &turn.project_id,
    ))
}

/// Names a candidate of another maker than the current agent's, else
/// says whose maker is not known and how to name one.
fn other_maker(
    (agent, current, model): (&str, &str, &str),
    vendor: &wefton_contracts::runtime_list::vendor::Vendor,
    candidates: &[wefton_feature_ports::launch_judge::LaunchPlan],
    project: &str,
) -> Option<String> {
    use wefton_contracts::runtime_list::vendor::{Vendor, unknown_vendor_sentence};
    if let Some(other) = candidates
        .iter()
        .find(|candidate| Vendor::differs(vendor, &candidate.vendor()))
    {
        let with = other
            .model
            .as_ref()
            .map(|model| format!(" (--model {model})"))
            .unwrap_or_default();
        return Some(format!(
            "Available alternative / 可改用: {}{with}. ",
            other.runtime
        ));
    }
    let spawn = |runtime: &str| {
        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
            .flag("role", "researcher")
            .flag("runtime", runtime)
            .flag_raw("model", "<model-id>")
            .flag("project", project)
            .flag_raw("actor", "human:<name>")
            .to_string()
    };
    let sentence = |who: (&str, &str), runtime: &str, model: &str, command: String| {
        unknown_vendor_sentence(
            who.0,
            who.1,
            runtime,
            if model.is_empty() { "unset" } else { model },
            &format!("name one yourself with `{command}`"),
            &format!("請以 `{command}` 自行指定"),
        )
    };
    let (en, zh) = if vendor.is_unknown() {
        sentence((agent, agent), current, model, spawn("<runtime>"))
    } else {
        let other = candidates
            .iter()
            .find(|candidate| candidate.vendor().is_unknown())?;
        let id = other.runtime.as_str();
        sentence(
            (&format!("candidate {id}"), &format!("候選 {id}")),
            id,
            other.model.as_deref().unwrap_or(""),
            spawn(id),
        )
    };
    Some(format!("{en} / {zh}. "))
}

/// Refusals the worker can repair itself: asked once with the exact
/// commands, the leader hears them only when the worker fails again. A
/// refused join merge names the exact redo command, so the worker can
/// repair it by merging the right main and reporting again. A dirty seat
/// or a seat on the wrong branch is the worker's own mess to clean; a
/// wrong tip (Windows, where the host cannot read the seat) is resent.
/// A bare `?` without a report line is asked as a report, not a blocker.
/// A report refused for waiting leader words is asked again with the
/// words riding the re-ask.
fn askable(reason: &str) -> bool {
    matches!(
        reason,
        "worker_report_missing"
            | "worker_report_malformed"
            | "worker_report_task_mismatch"
            | "worker_complete_tip_missing"
            | "worker_report_status_unsupported"
            | "worker_reply_question"
            | "leader_words_waiting"
            | "report_same_commit"
            | "report_tip_mismatch"
            | "worktree_dirty"
            | "worktree_branch_mismatch"
            | "join_foreign_merge"
            | "join_wrong_parent"
            | "join_octopus"
    )
}

/// A refused join merge: the worker repairs it inside its turn.
fn join_reason(reason: &str) -> bool {
    matches!(
        reason,
        "join_foreign_merge" | "join_wrong_parent" | "join_octopus"
    )
}

// The Windows host cannot verify an unchanged seat. An answer without
// a commit must go back to the leader as partial work.
fn missing_windows_commit(
    task_id: &str,
    seat: Option<&str>,
    complete: &str,
    partial: &str,
) -> String {
    let at = seat.map_or_else(String::new, |seat| {
        format!("-C {} ", wefton_foundation::next_command::quote(seat))
    });
    format!(
        "Your last turn ended with COMPLETE for {task_id} but no commit was found (worker_complete_tip_missing). Do not redo the task. Commit the work and put the SHA from `git {at}rev-parse HEAD` after tip=. End your reply with `{complete}` on its own line. If no change is needed or you cannot finish, give your answer and end with `{partial}` instead.\n你上一回合對 {task_id} 回報 COMPLETE 但找不到提交。不要重做任務。請提交成果並將 `git {at}rev-parse HEAD` 的 SHA 寫在 tip= 之後，最後一行單獨寫 `{complete}`。若不需修改或無法完成，請附上答案，最後一行改寫 `{partial}`。"
    )
}

fn completion_text(
    task_id: &str,
    reason: &str,
    seat: Option<&str>,
    dirty_tracked: &[String],
) -> String {
    let complete =
        format!("TASK_REPORT {task_id}: COMPLETE{WORKER_REPORT_TIP_FIELD} <one sentence>");
    let partial = format!("TASK_REPORT {task_id}: PARTIAL <what is left>");
    if reason == "report_same_commit" {
        return format!(
            "Not registered: {task_id} was reported at the commit the review just failed. Commit the repair and report it with `{complete}`, or, if no change is right, run `wefton task ask \"<why>\"`.\n未登記：{task_id} 回報的仍是剛被審查打回的提交。請提交修正後重新回報；若認為不需修改，執行 `wefton task ask \"<理由>\"`。"
        );
    }
    if reason == "worker_reply_question" {
        return format!(
            "Your last turn for {task_id} ended with a question but no report ({reason}). If the work is done, write this line, on its own line, as the last line of your reply: `{complete}`. If it is not done, write `{partial}` instead. If you cannot go on without an answer, run `wefton task ask \"<what you need>\"`.\n你上一回合 {task_id} 只問了問題，沒有報告（{reason}）。若工作已完成，把這一行單獨寫在回覆的最後一行：`{complete}`。若未完成，改寫 `{partial}`。若沒有答覆就無法繼續，執行 `wefton task ask \"<需求>\"`。"
        );
    }
    if reason == "leader_words_waiting" {
        return format!(
            "Your last turn ended with a report for {task_id} but the leader's words for it still wait ({reason}). They ride with this message, oldest first; where they differ from the task text, they decide. Do what they ask, then write this line, on its own line, as the last line of your reply: `{complete}`. If you cannot finish, write `{partial}` instead.\n你上一回合回報了 {task_id}，但領導者對它的指示尚未讀取（{reason}）。它們附在這則訊息裡（舊的在前）；與任務文字不一致時以它們為準。請照做，完成後把這一行單獨寫在回覆的最後一行：`{complete}`。若無法完成，改寫 `{partial}`。"
        );
    }
    if reason == "worker_complete_tip_missing" {
        if cfg!(windows) {
            return missing_windows_commit(task_id, seat, &complete, &partial);
        }
        return format!(
            "Your last turn ended with COMPLETE for {task_id} but no commit was found ({reason}). Do not redo the task: either commit the work on your assigned branch and leave the worktree clean, or, if nothing had to change, say exactly 'Nothing to commit' on a line of its own and give the answer, then write this line, on its own line, as the last line of your reply: `{complete}`. If you cannot finish, write `{partial}` instead.\n你上一回合對 {task_id} 回報 COMPLETE 但找不到提交（{reason}）。不要重做任務：請在指派的分支提交成果並保持工作區乾淨；若不需修改，請另起一行原樣寫出 'Nothing to commit'（該行不寫別的）並附上答案，然後把這一行單獨寫在回覆的最後一行：`{complete}`。若無法完成，改寫 `{partial}`。"
        );
    }
    let mut text = format!(
        "Your last turn ended without a report the host can register for {task_id} ({reason}). Finish the task, then write this line, on its own line, as the last line of your reply: `{complete}`. If you cannot finish, write `{partial}` instead.\n你上一回合沒有可登記的 {task_id} 報告（{reason}）。請完成任務，然後把這一行單獨寫在回覆的最後一行：`{complete}`。若無法完成，改寫 `{partial}`。"
    );
    let seat = seat.map(wefton_foundation::next_command::quote);
    if matches!(
        reason,
        "worker_complete_tip_missing" | "report_tip_mismatch"
    ) {
        if cfg!(windows) {
            let at = seat
                .as_deref()
                .map_or(String::new(), |seat| format!("-C {seat} "));
            text.push_str(&format!(
                "\nRun `git {at}rev-parse HEAD` and put the commit after tip=. / 執行 `git {at}rev-parse HEAD`，把提交寫在 tip= 之後。"
            ));
        } else {
            text.push_str("\nCommit the work on your assigned branch and leave the worktree clean. / 請在指派的分支提交成果，並保持工作區乾淨。");
        }
    }
    if reason == "worktree_dirty" {
        let at = seat
            .as_deref()
            .map(|seat| format!("-C {seat} "))
            .unwrap_or_default();
        let paths = if dirty_tracked.is_empty() {
            String::new()
        } else {
            format!(" ({})", dirty_tracked.join(", "))
        };
        let (what, what_zh, leftovers, leftovers_zh) = if cfg!(windows) {
            (
                "files",
                "檔案",
                "remove only known disposable leftovers before reporting",
                "回報前僅移除確定可丟棄的殘留檔案",
            )
        } else {
            (
                "tracked files",
                "已追蹤檔案",
                "unrelated untracked files may stay",
                "不相關的未追蹤檔案可保留",
            )
        };
        text.push_str(&format!(
            "\nUncommitted {what}{paths}: inspect `git {at}status --porcelain`, resolve conflicts and handle changes inside submodules first, stage intended changes including new and renamed files, use `git {at}commit -am \"<message>\"` only if all tracked and staged changes belong to this task, then report again with `{complete}` ({leftovers}). / {what_zh}{paths}尚未提交：請用 `git {at}status --porcelain` 檢查，先解決衝突並處理子模組內的變更，暫存要交付的變更（含新增和重新命名的檔案），僅在所有已追蹤和已暫存的變更都屬於此任務時才用 `git {at}commit -am \"<訊息>\"` 提交，再以 `{complete}` 回報（{leftovers_zh}）。"
        ));
    }
    if reason == "worktree_branch_mismatch" {
        let at = seat
            .as_deref()
            .map(|seat| format!("-C {seat} "))
            .unwrap_or_default();
        text.push_str(&format!(
            "\nYour seat is not on its assigned worker branch: run `git {at}rev-parse --abbrev-ref HEAD` to see where it stands, move it back with `git {at}checkout <your assigned branch>`, and report again with `{complete}`. / 你的工作區不在指派的工作分支上：執行 `git {at}rev-parse --abbrev-ref HEAD` 查看，再以 `git {at}checkout <指派的分支>` 切回，然後重新回報 `{complete}`。"
        ));
    }
    text
}

/// The full redo command for a refused join merge, with the passed
/// commit and the asked main from the join row. One builder for the
/// worker re-ask and the leader escalation, so both name the same redo.
fn join_redo(reviewed: Option<&str>, target: Option<&str>) -> String {
    match (reviewed, target) {
        (Some(reviewed), Some(target)) => format!(
            "git fetch origin && git branch -f join-backup && git reset --hard {} && git merge {}",
            wefton_foundation::next_command::quote(reviewed),
            wefton_foundation::next_command::quote(target),
        ),
        _ => "git fetch origin && git merge <the asked main>".to_string(),
    }
}

/// The re-ask for a refused join merge: the full redo command with the
/// passed commit and the asked main from the join row, then the report
/// line, the same way a missing report line is asked for.
fn join_completion_text(task: &StoredRecord, reason: &str) -> String {
    let complete = format!(
        "TASK_REPORT {}: COMPLETE{WORKER_REPORT_TIP_FIELD} <one sentence>",
        task.id
    );
    let (reviewed, target) = match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => (text(restack, "reviewed"), text(restack, "target")),
        _ => (None, None),
    };
    let redo = join_redo(reviewed, target);
    format!(
        "Your reported merge for {} was refused ({reason}). / 合併遭拒絕。請用下列指令重新合併，手動解決衝突並執行 CHECKS，再將回報單獨寫在回覆的最後一行。\nRedo it with `{redo}`, resolve the conflicting files by hand, run the CHECKS, then write this line, on its own line, as the last line of your reply: `{complete}`.",
        task.id
    )
}

/// How many times a refused join merge is asked again before the leader
/// hears it: the first and the second refusal re-ask the worker at once,
/// the third goes to the leader.
const JOIN_REDO_ASKS: usize = 2;

/// How many refusals a join request row keeps. Past this the count
/// saturates: the leader has long heard it, so nothing new is decided.
const JOIN_REFUSALS_MAX: usize = 32;

/// One refused join report on its request: the reported tip plus the turn
/// that reported it. A genuine second report of the same tip is a new
/// refusal, while a rerun of the same turn after a crash finds its entry
/// and counts nothing twice.
struct JoinRefusal {
    tip: String,
    turn: String,
}

/// A join request as the refusal count sees it: its three commit ids plus
/// the refusals recorded for them, oldest first.
struct JoinRequest {
    old_base: String,
    reviewed: String,
    target: String,
    refusals: Vec<JoinRefusal>,
}

/// THE join refusal count: the refusals recorded on the join request row
/// whose three commit ids still match the request. One function, no
/// message ids: stored message ids are hashes no readable prefix matches,
/// so counting them never leaves zero.
fn join_request(task: &StoredRecord) -> Option<JoinRequest> {
    let restack = match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => restack,
        _ => return None,
    };
    if text(restack, "kind") != Some("join") {
        return None;
    }
    let (Some(old_base), Some(reviewed), Some(target)) = (
        text(restack, "oldBase"),
        text(restack, "reviewed"),
        text(restack, "target"),
    ) else {
        return None;
    };
    let mut refusals = Vec::new();
    if let Some(JsonValue::Array(entries)) = restack.get("refusals") {
        for entry in entries {
            let JsonValue::Object(entry) = entry else {
                continue;
            };
            let matches = text(entry, "oldBase") == Some(old_base)
                && text(entry, "reviewed") == Some(reviewed)
                && text(entry, "target") == Some(target);
            match (matches, text(entry, "tip"), text(entry, "turn")) {
                (true, Some(tip), Some(turn)) if !tip.is_empty() && !turn.is_empty() => {
                    refusals.push(JoinRefusal {
                        tip: tip.to_string(),
                        turn: turn.to_string(),
                    });
                }
                _ => continue,
            }
            if refusals.len() >= JOIN_REFUSALS_MAX {
                break;
            }
        }
    }
    Some(JoinRequest {
        old_base: old_base.to_string(),
        reviewed: reviewed.to_string(),
        target: target.to_string(),
        refusals,
    })
}

/// The deterministic id of a join message: the same ask or escalation is
/// never sent twice, however often its turn is rerun.
fn join_message_id(key: &str) -> String {
    format!(
        "msg_{}",
        &wefton_foundation::sha256_hex(key.as_bytes())[..32]
    )
}

/// The three commit ids of a join request, hashed into the 128-char
/// idempotency key alphabet: three full ids never fit the key.
fn join_triple_tag(request: &JoinRequest) -> String {
    let joined = format!(
        "{}:{}:{}",
        request.old_base, request.reviewed, request.target
    );
    wefton_foundation::sha256_hex(joined.as_bytes())[..32].to_string()
}

/// Sends the worker's re-ask for refusal `index` unless it is already
/// there: the full redo command with the report line.
fn ensure_join_ask(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    request: &JoinRequest,
    reason: &str,
    index: usize,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let key = format!(
        "join-refusal:{}:{}:{index}",
        task.id,
        join_triple_tag(request),
    );
    let message_id = join_message_id(&key);
    if store.get("messages", &message_id)?.is_some() {
        return Ok(());
    }
    let Some(source) = store.get("messages", &turn.message_id)? else {
        return Err(bad_id());
    };
    let continuation = match source.fields.get("body") {
        Some(JsonValue::Object(body)) if text(body, "kind") == Some("worker_completion") => {
            Some(body.get("continuation") == Some(&JsonValue::Bool(true)))
        }
        _ => None,
    };
    let origin = match continuation {
        Some(true) => text(&source.fields, "correlation_id").unwrap_or(&turn.message_id),
        _ => &turn.message_id,
    }
    .to_string();
    let Some(from) = text(&source.fields, "from").filter(|from| *from != turn.agent_id) else {
        return Err(bad_id());
    };
    coordinator._services.send(&EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: from.into(),
        to: turn.agent_id.clone(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), JsonValue::String("worker_completion".into())),
            (
                "text".into(),
                JsonValue::String(join_completion_text(task, reason)),
            ),
        ]
        .into(),
        idempotency_key: key,
        task_id: Some(task.id.clone()),
        thread_id: text(&source.fields, "thread_id").map(str::to_string),
        correlation_id: Some(origin),
        priority: None,
        response_required: Some(true),
        message_id: Some(message_id),
        context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
    })?;
    Ok(())
}

/// Tells the leader, once per join request, that the worker's merge keeps
/// failing verification: the count, the reason, and the complete redo
/// command. False when there is no leader to tell.
fn ensure_join_escalation(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    request: &JoinRequest,
    reason: &str,
    index: usize,
    processes: &[String],
) -> Result<bool, WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let leader = match wefton_state_ports::leader_inbox::leader_of_record(store, &turn.project_id)?
    {
        Some(leader) => leader,
        None => match coordinator._services.current_leader(&turn.project_id)? {
            Some(leader) => leader,
            None => return Ok(false),
        },
    };
    let key = format!("join-escalation:{}:{}", task.id, join_triple_tag(request),);
    let message_id = join_message_id(&key);
    if store.get("messages", &message_id)?.is_some() {
        return Ok(true);
    }
    let redo = join_redo(Some(&request.reviewed), Some(&request.target));
    let running = if processes.is_empty() {
        String::new()
    } else {
        format!(
            " Processes still running when the turn ended: {}.",
            capped_names(processes, coordinator._held.as_ref())
        )
    };
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
        .arg(&task.id)
        .flag("actor", format!("agent:{leader}"))
        .to_string();
    let complete = format!(
        "TASK_REPORT {}: COMPLETE{WORKER_REPORT_TIP_FIELD} <one sentence>",
        task.id
    );
    // The wait view caps each message at 300 characters: the command stays
    // next to the reason so longer advice never obscures it.
    let message = format!(
        "No report ({reason}) / 未登記報告：工作者的合併遭拒絕，請檢查任務並重新合併。下一步：{command}。請用下列指令重新合併，手動解決衝突並執行 CHECKS，再回報結果。 The worker's join merge for {} was refused {} times; the last two refusals were asked again with the redo command and still report a merge that is not the join that was asked for.{running}\nNext {command}\nRedo it with `{redo}`, resolve by hand, run the CHECKS, then report with `{complete}`.",
        task.id,
        index + 1,
    );
    let input = EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: turn.agent_id.clone(),
        to: leader,
        message_type: MessageType::Info,
        body: [
            (
                "kind".into(),
                JsonValue::String("worker_report_unregistered".into()),
            ),
            ("text".into(), JsonValue::String(message)),
        ]
        .into(),
        idempotency_key: key,
        task_id: Some(task.id.clone()),
        thread_id: None,
        correlation_id: Some(turn.message_id.clone()),
        priority: None,
        response_required: None,
        message_id: Some(message_id),
        context_policy: None,
    };
    send_addressed_user_notice(coordinator._services.as_ref(), &input)?;
    Ok(true)
}

/// Audits one refused join report under a key of its own: the same turn
/// rerun appends the same key, so the audit log holds it exactly once.
/// The action stays `worker.report_unregistered`, with the join request
/// and the refusal index added, so runner status keeps working. A failed
/// write is an error the caller hears, so the intent stays and the round
/// runs again; only an already-present key is success without writing.
#[allow(clippy::too_many_arguments)]
fn audit_join_refusal(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    request: &JoinRequest,
    reason: &str,
    tip: &str,
    index: usize,
    leader_notified: bool,
) -> Result<(), WeftonError> {
    let (en, zh) = super::unregistered_text(reason);
    let joined = format!(
        "{}:{}:{}:{}:{}:{}",
        task.id, request.old_base, request.reviewed, request.target, tip, turn.turn_id,
    );
    let outbox = format!(
        "task.join_refused:{}:{}",
        task.id,
        &wefton_foundation::sha256_hex(joined.as_bytes())[..32],
    );
    let data = std::collections::BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        ("taskId".into(), JsonValue::String(task.id.clone())),
        ("leaderNotified".into(), JsonValue::Bool(leader_notified)),
        ("message".into(), JsonValue::String(en.into())),
        ("messageZh".into(), JsonValue::String(zh.into())),
        (
            "joinOldBase".into(),
            JsonValue::String(request.old_base.clone()),
        ),
        (
            "joinReviewed".into(),
            JsonValue::String(request.reviewed.clone()),
        ),
        (
            "joinTarget".into(),
            JsonValue::String(request.target.clone()),
        ),
        ("joinTip".into(), JsonValue::String(tip.to_string())),
        (
            "joinRefusalIndex".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                index as u64,
            )),
        ),
        ("outboxKey".into(), JsonValue::String(outbox)),
    ]);
    super::append_audit(coordinator, turn, "worker.report_unregistered", data)
}

/// Records one refused join report on its request: the reported tip plus
/// the turn that reported it. A rerun finds its entry and records nothing
/// twice; past the cap the count saturates and the entry is dropped.
fn record_join_refusal(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    request: &JoinRequest,
    reason: &str,
    tip: &str,
    turn_id: &str,
) -> Result<(), WeftonError> {
    // The row the turn began with: the live row must still belong to the
    // same project and seat, and still carry the same three commit ids.
    let project = text(&task.fields, "projectId")
        .unwrap_or_default()
        .to_string();
    let assignee = text(&task.fields, "assignee")
        .unwrap_or_default()
        .to_string();
    store.update("tasks", &task.id, None, &mut |row| {
        if text(&row.fields, "projectId") != Some(project.as_str())
            || text(&row.fields, "assignee") != Some(assignee.as_str())
        {
            return Err(bad_id());
        }
        let Some(JsonValue::Object(restack)) = row.fields.get_mut("restack") else {
            return Err(bad_id());
        };
        if text(restack, "oldBase") != Some(request.old_base.as_str())
            || text(restack, "reviewed") != Some(request.reviewed.as_str())
            || text(restack, "target") != Some(request.target.as_str())
        {
            return Err(bad_id());
        }
        let entries = match restack.get_mut("refusals") {
            Some(JsonValue::Array(entries)) => entries,
            Some(JsonValue::Null) | None => {
                restack.insert("refusals".into(), JsonValue::Array(Vec::new()));
                match restack.get_mut("refusals") {
                    Some(JsonValue::Array(entries)) => entries,
                    _ => return Err(bad_id()),
                }
            }
            Some(_) => return Err(bad_id()),
        };
        let present = entries.iter().any(|entry| match entry {
            JsonValue::Object(entry) => {
                text(entry, "tip") == Some(tip) && text(entry, "turn") == Some(turn_id)
            }
            _ => false,
        });
        if !present && entries.len() < JOIN_REFUSALS_MAX {
            entries.push(JsonValue::Object(
                [
                    (
                        "oldBase".into(),
                        JsonValue::String(request.old_base.clone()),
                    ),
                    (
                        "reviewed".into(),
                        JsonValue::String(request.reviewed.clone()),
                    ),
                    ("target".into(), JsonValue::String(request.target.clone())),
                    ("tip".into(), JsonValue::String(tip.to_string())),
                    ("turn".into(), JsonValue::String(turn_id.to_string())),
                    ("reason".into(), JsonValue::String(reason.to_string())),
                ]
                .into(),
            ));
        }
        Ok(None)
    })?;
    Ok(())
}

/// Handles one refused join merge: the first and the second refusal ask
/// the worker again at once with the full redo command, the third tells
/// the leader, once, with the complete command. True when handled; false
/// falls through to the ordinary unregistered path. Order matters: the
/// refusal row FIRST, then its ask or escalation (keyed by the join
/// request and the refusal's number, ensured by id, never sent twice),
/// then the keyed audit. A rerun after any stop finds the refusal entry,
/// finds its message or sends it, and lands the audit. Any failed write
/// is an error the caller hears, so the intent stays and the round runs
/// again; nothing is asked twice and nothing is counted twice.
fn handle_join_refusal(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    tip: Option<&str>,
    reason: &str,
    can_continue: bool,
    processes: &[String],
) -> Result<bool, WeftonError> {
    if !matches!(
        text(&task.fields, "state"),
        Some("ASSIGNED" | "IN_PROGRESS")
    ) || matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)))
    {
        return Ok(false);
    }
    let Some(tip) = tip.filter(|tip| !tip.is_empty()) else {
        return Ok(false);
    };
    let store = coordinator._store.project_store(&turn.project_id)?;
    // The live row: save() already ran above and the request may have
    // moved since the turn began.
    let live = store
        .get("tasks", &task.id)?
        .unwrap_or_else(|| task.clone());
    let Some(request) = join_request(&live) else {
        return Ok(false);
    };
    let known = request
        .refusals
        .iter()
        .position(|entry| entry.tip == tip && entry.turn == turn.turn_id);
    let index = known.unwrap_or(request.refusals.len());
    let again = can_continue && processes.is_empty() && index < JOIN_REDO_ASKS;
    if known.is_none() {
        record_join_refusal(store, &live, &request, reason, tip, &turn.turn_id)?;
    }
    // With no leader to tell, the refusal still counts and is still
    // audited; there is only no message to send.
    let notified = if again {
        ensure_join_ask(coordinator, turn, &live, &request, reason, index)?;
        false
    } else {
        ensure_join_escalation(coordinator, turn, &live, &request, reason, index, processes)?
    };
    audit_join_refusal(
        coordinator,
        turn,
        &live,
        &request,
        reason,
        tip,
        index,
        notified,
    )?;
    Ok(true)
}

/// Up to five tracked names out of `-z` porcelain bytes: single-line
/// and bounded each. Untracked entries never qualify (the status call
/// excludes them; the test pins the shape anyway), malformed entries are
/// skipped, and the caller falls back when nothing qualifies.
fn parse_tracked_names(status: &[u8]) -> Vec<String> {
    const MAX_NAMES: usize = 5;
    const MAX_NAME_BYTES: usize = 128;
    let mut names = Vec::new();
    for entry in status.split(|byte| *byte == 0) {
        if names.len() >= MAX_NAMES {
            break;
        }
        let Some(path) = entry.get(3..).filter(|path| !path.is_empty()) else {
            continue;
        };
        if entry[2] != b' ' || entry.starts_with(b"  ") || entry.starts_with(b"??") {
            continue;
        }
        let mut display: String = path
            .iter()
            .copied()
            .take(MAX_NAME_BYTES)
            .flat_map(std::ascii::escape_default)
            .map(char::from)
            .collect();
        if path.len() > MAX_NAME_BYTES {
            display.push_str("...");
        }
        names.push(display);
    }
    names
}

/// The tracked files with uncommitted changes in the seat, re-derived
/// from git (never stored): the send-back names them. Best-effort and
/// bounded: on any failure the re-ask falls back to naming no file.
fn dirty_tracked_names(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
) -> Vec<String> {
    let read = || -> Option<Vec<u8>> {
        let store = coordinator._store.project_store(project).ok()?;
        let folder = worker_worktree(store, agent).ok()??;
        let folder = std::path::PathBuf::from(folder);
        if !folder.is_absolute() {
            return None;
        }
        let whose = super::super::seat_repo_for(coordinator, project, &folder);
        let args: Vec<String> = [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=no",
            "--ignore-submodules=none",
            "--no-renames",
        ]
        .iter()
        .map(|arg| (*arg).to_string())
        .collect();
        coordinator
            ._git_run
            .run_git(&folder, &args, &coordinator._child_env, None, &whose)
            .ok()
            .filter(|output| output.exit_code == 0)
            .map(|output| output.stdout)
    };
    read()
        .map(|status| parse_tracked_names(&status))
        .unwrap_or_default()
}

fn request_completion(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    reason: &str,
) -> Result<bool, WeftonError> {
    // Refused join merges are owned by handle_join_refusal, which counts
    // the refusals on the join request itself; here they fall through to
    // the ordinary unregistered path.
    if join_reason(reason) {
        return Ok(false);
    }
    if !matches!(
        text(&task.fields, "state"),
        Some("ASSIGNED" | "IN_PROGRESS")
    ) || matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)))
    {
        return Ok(false);
    }
    let store = coordinator._store.project_store(&turn.project_id)?;
    let Some(source) = store.get("messages", &turn.message_id)? else {
        return Ok(false);
    };
    let asked = match source.fields.get("body") {
        Some(JsonValue::Object(body)) if text(body, "kind") == Some("worker_completion") => {
            Some(body.get("continuation") == Some(&JsonValue::Bool(true)))
        }
        _ => None,
    };
    // Asked for the report once; a turn that only went on was not yet.
    if asked == Some(false) {
        return Ok(false);
    }
    let origin = match asked {
        Some(true) => text(&source.fields, "correlation_id").unwrap_or(&turn.message_id),
        _ => &turn.message_id,
    }
    .to_string();
    let Some(from) = text(&source.fields, "from").filter(|from| *from != turn.agent_id) else {
        return Ok(false);
    };
    let revision = match task.fields.get("reportRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    };
    let key = format!("worker-completion:{}:{revision}", task.id);
    let message_id = format!(
        "msg_{}",
        &wefton_foundation::sha256_hex(key.as_bytes())[..32]
    );
    if let Some(existing) = store.get("messages", &message_id)? {
        return Ok(matches!(
            text(&existing.fields, "delivery_state"),
            Some("QUEUED" | "ROUTED" | "INJECTED")
        ));
    }
    let seat = worker_worktree(store, &turn.agent_id)?;
    let dirty_tracked = if reason == "worktree_dirty" {
        dirty_tracked_names(coordinator, &turn.project_id, &turn.agent_id)
    } else {
        Vec::new()
    };
    coordinator._services.send(&EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: from.into(),
        to: turn.agent_id.clone(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), JsonValue::String("worker_completion".into())),
            (
                "text".into(),
                JsonValue::String(completion_text(
                    &task.id,
                    reason,
                    seat.as_deref(),
                    &dirty_tracked,
                )),
            ),
        ]
        .into(),
        idempotency_key: key,
        task_id: Some(task.id.clone()),
        thread_id: text(&source.fields, "thread_id").map(str::to_string),
        correlation_id: Some(origin),
        priority: None,
        response_required: Some(true),
        message_id: Some(message_id),
        context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
    })?;
    Ok(true)
}

fn save(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
    reason: Option<&str>,
    processes: &[String],
    notice_key: Option<&str>,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let reply =
        wefton_messages::task_lifecycle::bounded_worker_reply(reply, coordinator._held.as_ref());
    store.update("tasks", task_id, None, &mut |task| {
        if text(&task.fields, "projectId") != Some(turn.project_id.as_str())
            || text(&task.fields, "assignee") != Some(turn.agent_id.as_str())
        {
            return Err(bad_id());
        }
        let mut replies = match task.fields.remove("workerTurnReplies") {
            Some(JsonValue::Array(replies)) => replies,
            None | Some(JsonValue::Null) => Vec::new(),
            Some(_) => {
                return Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "Stored worker replies are invalid / 儲存的工作者回覆無效".into(),
                    details: [(
                        "reason".into(),
                        JsonValue::String("worker_replies_invalid".into()),
                    )]
                    .into(),
                });
            }
        };
        replies.retain(|entry| match entry {
            JsonValue::Object(fields) => text(fields, "turnId") != Some(turn.turn_id.as_str()),
            _ => true,
        });
        replies.push(JsonValue::Object(
            [
                ("turnId".into(), JsonValue::String(turn.turn_id.clone())),
                ("reply".into(), JsonValue::String(reply.clone())),
            ]
            .into(),
        ));
        let message = reason.map(|reason| match reason {
            "worker_report_missing" => "No report line was found / 找不到報告行".to_owned(),
            "runtime_topic_declined" => {
                "The runtime declined the topic / 執行環境拒絕此主題".to_owned()
            }
            _ => wefton_messages::wait_events::refused_report_text(task_id, reason),
        });
        task.fields
            .insert("workerTurnReplies".into(), JsonValue::Array(replies));
        task.fields.insert(
            "workerReportNoticeId".into(),
            JsonValue::String(join_message_id(
                &notice_key
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("worker-report:{}", turn.turn_id)),
            )),
        );
        task.fields.insert(
            "workerReportFailure".into(),
            reason.map_or(JsonValue::Null, |reason| JsonValue::String(reason.into())),
        );
        task.fields.insert(
            "workerReportMessage".into(),
            message.map_or(JsonValue::Null, JsonValue::String),
        );
        if !processes.is_empty() {
            task.fields.insert(
                "workerRunningProcesses".into(),
                JsonValue::Array(
                    processes
                        .iter()
                        .map(|name| {
                            JsonValue::String(wefton_foundation::redact::scrub_secrets(
                                name,
                                coordinator._held.as_ref(),
                            ))
                        })
                        .collect(),
                ),
            );
        } else if reason.is_none() {
            task.fields.remove("workerRunningProcesses");
        }
        Ok(None)
    })?;
    Ok(())
}

/// A process list that stays short: names sanitized, joined to a cap, the rest
/// counted. The notice carries its command before worker text, so an
/// unbounded list must never push the command out of view.
fn capped_names(names: &[String], held: &wefton_foundation::redact::HeldValueRegistry) -> String {
    const CAP: usize = 120;
    let mut kept: Vec<String> = Vec::new();
    let mut len = 0;
    let mut rest = 0;
    for raw in names {
        let name = OutsideText::new(raw).plain_for_person(held, PersonStyle::OneLine, 64);
        let add = name.len() + if kept.is_empty() { 0 } else { 2 };
        if len + add > CAP {
            rest += 1;
        } else {
            len += add;
            kept.push(name);
        }
    }
    let mut out = kept.join(", ");
    if rest > 0 {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&format!("+{rest} more"));
    }
    out
}

struct Notice<'a> {
    kind: &'a str,
    explanation: &'a str,
    advice: &'a str,
    key: &'a str,
    worker_text: Option<&'a OutsideText>,
    manual_answer: bool,
}

pub(in crate::session_command) fn worker_worktree(
    store: &dyn wefton_state_ports::store::StorePort,
    agent_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get("agents", agent_id)?
        .and_then(|agent| text(&agent.fields, "worktree").map(str::to_string)))
}

pub(in crate::session_command) fn request_leftover_notice(
    store: &dyn wefton_state_ports::store::StorePort,
    message_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get("messages", message_id)?
        .and_then(|request| wefton_messages::task_message::leftover_words_notice(&request.fields)))
}

fn notify(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    notice: Notice<'_>,
) -> Result<bool, WeftonError> {
    let Notice {
        kind,
        explanation,
        advice,
        key,
        worker_text,
        manual_answer,
    } = notice;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let leader = match wefton_state_ports::leader_inbox::leader_of_record(store, &turn.project_id)?
    {
        Some(leader) => leader,
        None => match coordinator._services.current_leader(&turn.project_id)? {
            Some(leader) => leader,
            None => return Ok(false),
        },
    };
    let message_id = join_message_id(key);
    if store.get("messages", &message_id)?.is_some() {
        return Ok(true);
    }
    let mut show =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"]).arg(task_id);
    if kind == "runtime_topic_declined" {
        show = show.arg("--brief-raw");
    }
    let command = show.flag("actor", format!("agent:{leader}")).to_string();
    // Put host explanation and actionable commands BEFORE any worker text so
    // a long question can never push the command past display limits.
    let mut message = if manual_answer {
        let actor = format!("agent:{leader}");
        let data_dir = coordinator._data_dir.to_string_lossy();
        let close = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
            .arg(task_id)
            .arg("--answered")
            .flag("project", &turn.project_id)
            .flag("actor", &actor)
            .flag("data-dir", &data_dir)
            .to_string();
        let reply_cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "reply"])
            .arg(&turn.turn_id)
            .flag("project", &turn.project_id)
            .flag("actor", &actor)
            .flag("data-dir", &data_dir)
            .to_string();
        format!("{explanation}\nNext: / 下一步： `{close}`\nFull reply / 完整回覆： `{reply_cmd}`")
    } else if kind == "worker_report_unregistered"
        && (explanation.contains("worker_reply_blocker")
            || explanation.contains("worker_reply_question"))
    {
        let actor = format!("agent:{leader}");
        let reply = if turn.agent_id.starts_with('-') {
            wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
                .flag("task", task_id)
                .flag("project", &turn.project_id)
                .flag("actor", &actor)
                .dash()
                .arg(&turn.agent_id)
                .arg("<answer>")
        } else {
            wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
                .arg(&turn.agent_id)
                .arg("<answer>")
                .flag("task", task_id)
                .flag("project", &turn.project_id)
                .flag("actor", &actor)
        };
        format!("{explanation}\nNext: / 下一步： {command}\nAnswer: / 回答： `{reply}`")
    } else {
        format!("{explanation}\nNext / 下一步  {command}\n{advice}")
    };
    if let Some(line) = request_leftover_notice(store, &turn.message_id)? {
        message.push('\n');
        message.push_str(&line);
    }
    if let Some(outside) = worker_text.filter(|text| !text.is_empty()) {
        message.push('\n');
        message.push_str(&outside.quoted_for_agent(coordinator._held.as_ref(), 1500));
    }
    let mut body = BTreeMap::from([
        ("kind".into(), JsonValue::String(kind.into())),
        ("text".into(), JsonValue::String(message)),
    ]);
    if manual_answer {
        body.insert("answerTurn".into(), JsonValue::String(turn.turn_id.clone()));
    }
    let input = EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: turn.agent_id.clone(),
        to: leader,
        message_type: MessageType::Info,
        body,
        idempotency_key: key.to_string(),
        task_id: Some(task_id.into()),
        thread_id: None,
        correlation_id: Some(turn.message_id.clone()),
        priority: None,
        response_required: None,
        message_id: Some(message_id),
        context_policy: None,
    };
    send_addressed_user_notice(coordinator._services.as_ref(), &input)?;
    Ok(true)
}

/// A worker question parks the task: blocked, the question stored, the
/// turn outcome blocked so no follow-up wakes the worker again, and a
/// `task.worker_blocked` audit so `wait`, `status` and `inbox` show the
/// question with the exact answer command (T3). Only worker-open tasks are
/// marked; anything else keeps its state.
fn blocker_text(reply: &str) -> OutsideText {
    let scan = wefton_contracts::directive_lines::fence_scan_of(reply);
    let mut selected = Vec::new();
    let mut collecting = false;
    for (idx, line) in reply.split('\n').enumerate() {
        let trimmed = line.strip_suffix('\r').unwrap_or(line).trim();
        if scan.hidden[idx] {
            collecting = false;
            continue;
        }
        if trimmed.starts_with('>') {
            continue;
        }
        if wefton_messages::task_lifecycle::report_field(trimmed).is_some_and(|(head, _)| {
            ["QUESTION", "BLOCKER", "BLOCKERS", "NOT DONE"]
                .iter()
                .any(|name| head.eq_ignore_ascii_case(name))
        }) {
            collecting = true;
            selected.push(trimmed);
        } else if collecting && (trimmed.starts_with('-') || trimmed.starts_with('*')) {
            selected.push(trimmed);
        } else if !trimmed.is_empty() {
            collecting = false;
        }
    }
    if selected.is_empty() {
        let lines: Vec<&str> = reply.split('\n').collect();
        if let Some((idx, last)) = lines
            .into_iter()
            .enumerate()
            .rev()
            .find(|(_, line)| !line.strip_suffix('\r').unwrap_or(line).trim().is_empty())
        {
            let last = last.strip_suffix('\r').unwrap_or(last).trim();
            if !scan.hidden[idx] && last.ends_with('?') && !last.starts_with('>') {
                selected.push(last);
            }
        }
    }
    OutsideText::new(selected.join("\n"))
}

fn mark_worker_blocked(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
) {
    let question = blocker_text(reply);
    if question.is_empty() {
        return;
    }
    let store = match coordinator._store.project_store(&turn.project_id) {
        Ok(store) => store,
        Err(_) => return,
    };
    let at = wefton_messages::msg_send::message_time::format_time(coordinator._clock.now())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into());
    const MAX_STORED_BLOCKER_CHARS: usize = 1500;
    let mut cap = MAX_STORED_BLOCKER_CHARS;
    let mut kept =
        question.plain_for_person(coordinator._held.as_ref(), PersonStyle::MultiLine, cap);
    // `plain_for_person` appends "... N more" after `cap` chars; shrink `cap`
    // so the stored string (including suffix) stays within 1500 chars.
    for _ in 0..2 {
        let len = kept.chars().count();
        if len <= MAX_STORED_BLOCKER_CHARS {
            break;
        }
        cap = cap.saturating_sub(len - MAX_STORED_BLOCKER_CHARS);
        kept = question.plain_for_person(coordinator._held.as_ref(), PersonStyle::MultiLine, cap);
    }
    let mut marked = false;
    let updated = store.update("tasks", task_id, None, &mut |task| {
        if text(&task.fields, "projectId") != Some(turn.project_id.as_str())
            || text(&task.fields, "assignee") != Some(turn.agent_id.as_str())
            || !matches!(
                text(&task.fields, "state"),
                Some("ASSIGNED" | "IN_PROGRESS")
            )
        {
            return Ok(None);
        }
        marked = true;
        task.fields.insert("blocked".into(), JsonValue::Bool(true));
        task.fields.insert(
            "lastBlocker".into(),
            JsonValue::Object(
                [
                    ("text".into(), JsonValue::String(kept.clone())),
                    (
                        "messageId".into(),
                        JsonValue::String(turn.message_id.clone()),
                    ),
                    (
                        "replyRef".into(),
                        JsonValue::String(wefton_feature_ports::messages::settled_reply_id(
                            &turn.runtime_session_id,
                            &turn.turn_id,
                        )),
                    ),
                    ("at".into(), JsonValue::String(at.clone())),
                ]
                .into(),
            ),
        );
        task.fields.insert(
            wefton_messages::task_lifecycle::loopguard::OUTCOME_FIELD.into(),
            JsonValue::String("blocked".into()),
        );
        Ok(None)
    });
    if updated.is_err() || !marked {
        return;
    }
    let scope = JsonValue::Object(
        [
            (
                "projectId".into(),
                JsonValue::String(turn.project_id.clone()),
            ),
            ("agentId".into(), JsonValue::String(turn.agent_id.clone())),
            ("taskId".into(), JsonValue::String(task_id.into())),
            (
                "messageId".into(),
                JsonValue::String(turn.message_id.clone()),
            ),
        ]
        .into(),
    );
    let data = JsonValue::Object(
        [
            (
                "reason".into(),
                JsonValue::String("worker_reply_blocker".into()),
            ),
            ("taskId".into(), JsonValue::String(task_id.into())),
        ]
        .into(),
    );
    if let Ok(event) = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", turn.agent_id),
        "task.worker_blocked",
        &scope,
        &JsonValue::String(turn.turn_id.clone()),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    ) {
        let _ = coordinator._store.audit().append(&event, &mut |_| {});
    }
}

/// The retry brief named commits the turn's report left out of its history:
/// the turn went its own way instead of the brief's. Both are kept in the
/// seat; the leader judges whether the turn redid the brief-named work.
fn notify_brief_commits_left_out(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    tip: &str,
) {
    if tip.len() > 40 || tip.is_empty() || !tip.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return;
    }
    let briefed = super::super::retry_brief::brief_commits_for(
        coordinator,
        &turn.project_id,
        &turn.agent_id,
        task_id,
    );
    if briefed.is_empty() {
        return;
    }
    let folder = coordinator
        ._services
        .get_agent(&turn.agent_id)
        .ok()
        .and_then(|agent| match agent {
            JsonValue::Object(fields) => match fields.get("worktree") {
                Some(JsonValue::String(path)) => Some(std::path::PathBuf::from(path)),
                _ => None,
            },
            _ => None,
        })
        .filter(|path| path.is_absolute());
    let Some(folder) = folder else {
        return;
    };
    let whose = super::super::seat_repo_for(coordinator, &turn.project_id, &folder);
    let mut left_out = Vec::new();
    for id in briefed.iter().take(40) {
        let args: Vec<String> = ["merge-base", "--is-ancestor", id, tip]
            .into_iter()
            .map(str::to_string)
            .collect();
        let ancestor = coordinator
            ._git_run
            .run_git(&folder, &args, &coordinator._child_env, None, &whose)
            .is_ok_and(|output| output.exit_code == 0);
        if !ancestor {
            left_out.push(id.clone());
        }
    }
    if left_out.is_empty() {
        return;
    }
    let _ = notify(
        coordinator,
        turn,
        task_id,
        Notice {
            kind: "worker_retry_extra_commits",
            explanation: &format!(
                "Task {task_id} was reported at {tip}, but these brief-named commit(s) are not in its history and are kept in the seat: {}. The turn did not go on from the retry brief. / 任務 {task_id} 回報於 {tip}，但以下簡報點名的提交不在其歷史中，仍保留在席位：{}。該回合沒有接續重試簡報。",
                left_out.join(", "),
                left_out.join(", "),
            ),
            advice: "Judge whether the turn redid the brief-named work; keep or drop either side with git. / 請判斷該回合是否重做了簡報點名的成果，再以 git 保留或捨棄任一邊。",
            key: &format!("worker-retry-extra:{}", turn.turn_id),
            worker_text: None,
            manual_answer: false,
        },
    );
}

fn notify_running_processes(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    processes: &[String],
) {
    if processes.is_empty() {
        return;
    }
    let explanation = format!(
        "Processes still running when the turn ended: {} / 回合結束時程序仍在執行",
        capped_names(processes, coordinator._held.as_ref())
    );
    let key = format!("worker-report:{}", turn.turn_id);
    let _ = notify(
        coordinator,
        turn,
        task_id,
        Notice {
            kind: "worker_processes_running",
            explanation: &explanation,
            advice: "Check the running processes before proceeding. / 繼續前請檢查仍在執行的程序。",
            key: &key,
            worker_text: None,
            manual_answer: false,
        },
    );
}

/// Read the facts used by the report classifier; a failed read must leave the
/// kept result for a later attempt rather than classify it using empty facts.
pub(in crate::session_command) fn report_scope(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    task_id: &str,
    reply: &str,
) -> Result<wefton_messages::task_lifecycle::ReportScope, WeftonError> {
    use wefton_messages::task_lifecycle::{ReportScope, report_line_task};
    let store = coordinator._store.project_store(project)?;
    let label_is_other_task = match report_line_task(reply) {
        Some(label) if label.trim() != task_id => {
            super::super::host_turn::task_exists(coordinator._store.as_ref(), label.trim())?
        }
        _ => false,
    };
    let seat_open_tasks = super::super::host_turn::open_task_count(store, project, agent)?;
    Ok(ReportScope {
        label_is_other_task,
        seat_open_tasks,
    })
}

/// The label as written (blanks too), scrubbed like the reply and capped
/// at the label length limit: what the audit may carry. `None` for the
/// exact id (which carries no label) or an empty label.
fn bounded_written_label(
    label: Option<String>,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Option<String> {
    const LABEL_LIMIT: usize = 128;
    let label = label?;
    let clean = wefton_foundation::redact::scrub_secrets(&label, held);
    let kept: String = clean.chars().take(LABEL_LIMIT).collect();
    (!kept.is_empty()).then_some(kept)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: &StoredRecord,
    said: &wefton_contracts::turn_text::FinalAnswer,
    can_continue: bool,
    stopped: bool,
    processes: &[String],
    counted: bool,
    epoch: u64,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::messages::WorkerReportCommit;

    let reply = said.text();
    let id = task.id.as_str();
    let repair_question =
        wefton_feature_ports::review_freshness::repair_confirmation_request(&task.fields)
            .as_deref()
            == Some(turn.message_id.as_str());
    if repair_question
        && !matches!(
            classify_worker_reply(
                reply,
                id,
                text(&task.fields, "description"),
                report_scope(coordinator, &turn.project_id, &turn.agent_id, id, reply)?
            ),
            WorkerReply::Complete { .. }
        )
    {
        // The runner settles CONFIRM from the durable final answer. There is
        // no generic report retry for an answer to this one question.
        return Ok(());
    }
    // `counted`: the task holds this turn's report already.
    // The worker CLI can have registered a report during this very turn.
    if (!repair_question
        && matches!(
            text(&task.fields, "state"),
            Some("REPORTED" | "VERIFIED" | "DONE")
        ))
        || wefton_feature_ports::required_checks::return_for_report(&task.fields).is_some_and(
            |pending| text(pending, "triggerMessageId") == Some(turn.message_id.as_str()),
        )
    {
        save(coordinator, turn, id, reply, None, processes, None)?;
        notify_running_processes(coordinator, turn, id, processes);
        return Ok(());
    }
    let scope = report_scope(coordinator, &turn.project_id, &turn.agent_id, id, reply)?;
    let mut partial = None;
    // The commit a COMPLETE reply claims (re-classified or as read): a join
    // refusal is counted per reported tip and turn, and the retry brief's
    // commits are looked for in its history.
    let mut complete_tip: Option<String> = None;
    let outcome_reason =
        |res: Result<wefton_feature_ports::FilingOutcome<()>, WeftonError>| match res? {
            wefton_feature_ports::FilingOutcome::Filed(()) => Ok(None),
            wefton_feature_ports::FilingOutcome::Refused { reason } => Ok(Some(reason)),
        };
    let failure = match classify_worker_reply(reply, id, text(&task.fields, "description"), scope) {
        _ if topic_declined(reply) => Some("runtime_topic_declined".to_string()),
        WorkerReply::NotReport => Some("worker_report_missing".to_string()),
        WorkerReply::Refused("worker_complete_tip_missing") => {
            // The commit is a fact the folder shows: a clean folder at a new
            // commit of its own names it; a clean folder still at the task's
            // base commit delivers the answer when the report says there is
            // nothing to commit (same road as a researcher report). Dirty or
            // unconfirmed folders are asked for the commit as today.
            use wefton_feature_ports::messages::SeatCommitState;
            let state = stopped
                .then(|| coordinator._services.seat_commit_state(id))
                .and_then(Result::ok);
            match state {
                Some(SeatCommitState::NewCommit(tip)) => {
                    match wefton_messages::task_lifecycle::with_read_tip(reply, &tip) {
                        Some(read) => {
                            complete_tip = Some(tip.clone());
                            outcome_reason(super::filing(coordinator, turn, id, || {
                                let (filing_reply, filing_tip, filing_label) =
                                    match classify_worker_reply(
                                        &read,
                                        id,
                                        text(&task.fields, "description"),
                                        scope,
                                    ) {
                                        WorkerReply::Complete {
                                            reply,
                                            tip,
                                            written_label,
                                        } => (reply, tip, written_label),
                                        _ => (read.clone(), tip.clone(), None),
                                    };
                                let filing_label =
                                    bounded_written_label(filing_label, coordinator._held.as_ref());
                                record_worker_complete(
                                    coordinator,
                                    turn,
                                    id,
                                    &filing_reply,
                                    &filing_tip,
                                    epoch,
                                    scope,
                                    filing_label.as_deref(),
                                    WorkerReportCommit::Observed(&tip),
                                )
                            }))?
                        }
                        None => Some("worker_complete_tip_missing".to_string()),
                    }
                }
                Some(SeatCommitState::Unchanged(_))
                    if wefton_messages::task_lifecycle::claims_nothing_to_commit(reply) =>
                {
                    let scrubbed =
                        wefton_foundation::redact::scrub_secrets(reply, coordinator._held.as_ref());
                    let path = super::save_report_file(
                        coordinator._store.filesystem(),
                        &coordinator._data_dir,
                        &turn.project_id,
                        id,
                        &scrubbed,
                    )?;
                    outcome_reason(super::filing(coordinator, turn, id, || {
                        super::report_answer_no_change_at_epoch(
                            coordinator._services.as_ref(),
                            id,
                            &turn.agent_id,
                            &path,
                            &scrubbed,
                            epoch,
                            None,
                        )
                    }))?
                }
                Some(SeatCommitState::UnknownOrDirty)
                    if cfg!(target_os = "linux")
                        && !dirty_tracked_names(coordinator, &turn.project_id, &turn.agent_id)
                            .is_empty() =>
                {
                    Some("worktree_dirty".to_string())
                }
                // Only after the commit and answer checks fail: a report with
                // a real tip may quote a question without asking for help.
                _ if matches!(
                    wefton_messages::task_lifecycle::reply_question_kind(reply),
                    Some((wefton_messages::task_lifecycle::ReplyQuestion::Explicit, _))
                ) =>
                {
                    Some("worker_reply_blocker".to_string())
                }
                _ => Some("worker_complete_tip_missing".to_string()),
            }
        }
        WorkerReply::Refused(reason) => Some(reason.to_string()),
        WorkerReply::Partial {
            status,
            reply,
            written_label,
        } => {
            partial = Some((status, wefton_feature_ports::task_wait::too_big(&reply)));
            let written_label = bounded_written_label(written_label, coordinator._held.as_ref());
            if counted {
                None
            } else {
                outcome_reason(super::filing(coordinator, turn, id, || {
                    record_worker_partial(
                        coordinator,
                        turn,
                        id,
                        &reply,
                        status,
                        epoch,
                        scope,
                        written_label.as_deref(),
                    )
                }))?
            }
        }
        WorkerReply::Complete { .. } if counted => None,
        WorkerReply::Complete {
            reply,
            tip,
            written_label,
        } => {
            let observed = stopped
                .then(|| coordinator._services.own_new_commit(id))
                .and_then(Result::ok)
                .flatten();
            let commit = observed.as_deref().map_or(
                WorkerReportCommit::Claimed(&tip),
                WorkerReportCommit::Observed,
            );
            complete_tip = Some(observed.clone().unwrap_or_else(|| tip.clone()));
            let written_label = bounded_written_label(written_label, coordinator._held.as_ref());
            outcome_reason(super::filing(coordinator, turn, id, || {
                record_worker_complete(
                    coordinator,
                    turn,
                    id,
                    &reply,
                    &tip,
                    epoch,
                    scope,
                    written_label.as_deref(),
                    commit,
                )
            }))?
        }
    };
    let report_key = format!("worker-report:{}", turn.turn_id);
    save(
        coordinator,
        turn,
        id,
        reply,
        failure.as_deref(),
        processes,
        None,
    )?;
    if repair_question {
        return Ok(());
    }
    if let Some(reason) = failure {
        // A refused join merge is counted on the join request itself: two
        // re-asks with the full redo command, then the leader hears it once.
        // A failed write is an error the caller hears, so the intent stays
        // and the round runs again; only "not ours" falls through.
        if join_reason(&reason)
            && handle_join_refusal(
                coordinator,
                turn,
                task,
                complete_tip.as_deref(),
                &reason,
                can_continue,
                processes,
            )?
        {
            return Ok(());
        }
        if reason == "worker_reply_blocker" {
            mark_worker_blocked(coordinator, turn, id, reply);
        }
        if reason == "runtime_topic_declined" {
            let alternative = alternate_vendor(coordinator, turn)?.unwrap_or_default();
            let running = if processes.is_empty() {
                String::new()
            } else {
                format!(
                    " Processes still running / 仍在執行的程序: {}.",
                    capped_names(processes, coordinator._held.as_ref())
                )
            };
            let sent = notify(
                coordinator,
                turn,
                id,
                Notice {
                    kind: "runtime_topic_declined",
                    explanation: &format!(
                        "The runtime declined the topic (runtime_topic_declined). / 執行環境拒絕處理此主題。{running}"
                    ),
                    advice: &format!(
                        "{alternative}Use another vendor with the task text unchanged. / 請改用另一家供應商，任務文字不要更動。"
                    ),
                    key: &report_key,
                    worker_text: None,
                    manual_answer: false,
                },
            )?;
            audit_unregistered(coordinator, turn, id, &reason, sent);
            return Ok(());
        }
        if askable(&reason)
            && can_continue
            && processes.is_empty()
            && request_completion(coordinator, turn, task, &reason)?
        {
            // Visible in runner status; the leader hears of it only if the
            // asked worker fails again.
            audit_unregistered(coordinator, turn, id, &reason, false);
            return Ok(());
        }
        let (en, zh) = wefton_messages::wait_events::report_refused_next_step(id, &reason);
        let observed: Vec<String> = if processes.is_empty() {
            match task.fields.get("workerRunningProcesses") {
                Some(JsonValue::Array(names)) => names
                    .iter()
                    .filter_map(|name| match name {
                        JsonValue::String(name) => Some(name.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        } else {
            processes.to_vec()
        };
        // A bare `?` reaches the leader only after the re-ask failed: the
        // task is marked blocked now, not when first asked.
        if reason == "worker_reply_question" {
            mark_worker_blocked(coordinator, turn, id, reply);
        }
        let answer_candidate = matches!(
            reason.as_str(),
            "worker_report_missing" | "worker_complete_tip_missing"
        ) && stopped
            && processes.is_empty()
            && matches!(
                coordinator._services.seat_commit_state(id),
                Ok(wefton_feature_ports::messages::SeatCommitState::Unchanged(
                    _
                ))
            );
        let detail = if matches!(
            reason.as_str(),
            "worker_report_missing" | "worker_complete_tip_missing"
        ) {
            Some(OutsideText::new(reply))
        } else {
            matches!(
                reason.as_str(),
                "worker_reply_blocker" | "worker_reply_question"
            )
            .then(|| blocker_text(reply))
        };
        let explanation = if observed.is_empty() {
            format!("No report ({reason}) / 未登記報告")
        } else {
            format!(
                "No report ({reason}); processes still running when a turn ended: {} / 未登記報告",
                capped_names(&observed, coordinator._held.as_ref())
            )
        };
        let sent = notify(
            coordinator,
            turn,
            id,
            Notice {
                kind: "worker_report_unregistered",
                explanation: &explanation,
                advice: &format!("{en} / {zh}"),
                key: &report_key,
                worker_text: detail.as_ref(),
                manual_answer: answer_candidate,
            },
        )?;
        // Keep the audit for runner status and as a fallback when there is no inbox.
        audit_unregistered(coordinator, turn, id, &reason, sent);
    } else if let Some((status, oversized)) = partial {
        // The blocked report itself is the durable inbox and wait question.
        // A second INFO would repeat it and survive the leader's answer.
        if status == "PARTIAL BLOCKED" && oversized {
            notify_running_processes(coordinator, turn, id, processes);
            return Ok(());
        }
        if status != "PARTIAL" {
            mark_worker_blocked(coordinator, turn, id, reply);
        }
        if processes.is_empty() {
            let _ = enqueue_followup(coordinator, turn, id);
        }
        let action = if status == "PARTIAL" {
            "Check remaining work before retrying. / 重新執行前請確認未完成事項。".to_string()
        } else {
            // A named blocker is a question: the notice names the one answer
            // command, like a refused blocker reply (T3).
            let (en, zh) =
                wefton_messages::wait_events::report_refused_next_step(id, "worker_reply_blocker");
            format!("{en} / {zh}")
        };
        let detail = blocker_text(reply);
        let message = if processes.is_empty() {
            format!("Worker filed a partial report ({status}) / 工作者已提交部分報告")
        } else {
            format!(
                "Worker filed a partial report ({status}); processes still running when the turn ended: {} / 工作者已提交部分報告",
                capped_names(processes, coordinator._held.as_ref())
            )
        };
        if let Err(error) = notify(
            coordinator,
            turn,
            id,
            Notice {
                kind: "task_report_partial",
                explanation: &message,
                advice: &action,
                key: &report_key,
                worker_text: Some(&detail),
                manual_answer: false,
            },
        ) {
            // A delivery error cannot turn an accepted partial into a refusal.
            wefton_foundation::eprintln_clean!(
                "Partial report notice failed / 部分報告通知失敗 ({})",
                stable_reason(&error)
            );
        }
    } else {
        if complete_tip.is_some()
            && let Ok(Some(filed)) = coordinator
                ._store
                .project_store(&turn.project_id)
                .and_then(|store| store.get("tasks", id))
            && let Some(tip) = text(&filed.fields, "tip")
        {
            notify_brief_commits_left_out(coordinator, turn, id, tip);
        }
        notify_running_processes(coordinator, turn, id, processes);
    }
    Ok(())
}

/// A report the host holds and could not write down: the leader hears of it
/// once. Without the task or a leader nothing is written and `Ok(false)`
/// leaves the notice owed; both the notice and its invariant keyed audit must
/// succeed before the caller marks the intent `told`.
pub(super) fn unregistered(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
    reason: &str,
    processes: &[String],
) -> Result<bool, WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    if store.get("tasks", task_id)?.is_none() {
        return Ok(false);
    }
    let key = format!("worker-report-waiting:{}", turn.turn_id);
    let (en, zh) = wefton_messages::wait_events::report_refused_next_step(task_id, reason);
    let answer_candidate = matches!(
        reason,
        "worker_report_missing" | "worker_complete_tip_missing"
    ) && processes.is_empty()
        && matches!(
            coordinator._services.seat_commit_state(task_id),
            Ok(wefton_feature_ports::messages::SeatCommitState::Unchanged(
                _
            ))
        );
    let detail = if matches!(
        reason,
        "worker_report_missing" | "worker_complete_tip_missing"
    ) {
        Some(OutsideText::new(reply))
    } else {
        matches!(reason, "worker_reply_blocker" | "worker_reply_question")
            .then(|| blocker_text(reply))
    };
    let sent = notify(
        coordinator,
        turn,
        task_id,
        Notice {
            kind: "worker_report_unregistered",
            explanation: &format!("No report ({reason}) / 未登記報告"),
            advice: &format!("{en} / {zh}"),
            key: &key,
            worker_text: detail.as_ref(),
            manual_answer: answer_candidate,
        },
    )?;
    if !sent {
        return Ok(false);
    }
    // Keep the intent owed until both the reply and its notice id are durable.
    save(
        coordinator,
        turn,
        task_id,
        reply,
        Some(reason),
        processes,
        Some(&key),
    )?;
    super::audit_waiting_notice(coordinator, turn, task_id, &key)?;
    Ok(true)
}

#[cfg(test)]
mod capped_names_tests {
    use super::capped_names;

    #[test]
    fn long_process_lists_are_counted_not_listed() {
        let held = wefton_foundation::redact::held_value_registry();
        let names: Vec<String> = (0..50)
            .map(|n| format!("build-worker-{n}-with-a-long-name"))
            .collect();
        let capped = capped_names(&names, &held);
        assert!(capped.len() <= 140, "stays short: {capped}");
        assert!(capped.contains('+'), "the rest is counted: {capped}");
        assert!(
            capped.starts_with("build-worker-0"),
            "keeps the head: {capped}"
        );
        let short = vec!["cargo".to_string(), "rustc".to_string()];
        assert_eq!(capped_names(&short, &held), "cargo, rustc");
        assert!(capped_names(&[], &held).is_empty());
    }
}

/// A refused join merge must re-ask the worker with the redo command
/// instead of stalling the leader: the worker can repair it in its turn.
#[cfg(test)]
mod join_askable_tests {
    use super::{askable, completion_text};

    #[test]
    fn join_refusals_are_worker_repairable() {
        // A refused join merge names the exact redo command; the worker can
        // repair it by merging the right main and reporting again, so the
        // refusal must re-ask the worker instead of stalling the leader.
        for reason in ["join_foreign_merge", "join_wrong_parent", "join_octopus"] {
            assert!(askable(reason), "{reason} should re-ask the worker");
        }
    }

    #[test]
    fn seat_and_tip_refusals_are_asked_once_before_the_leader_hears() {
        // A dirty seat, a seat on the wrong branch, and a wrong tip are the
        // worker's own mess: asked once with the exact commands, the leader
        // hears them only when the worker fails again.
        for reason in [
            "worktree_dirty",
            "worktree_branch_mismatch",
            "report_tip_mismatch",
        ] {
            assert!(askable(reason), "{reason} should re-ask the worker");
        }
        // Owner-unconfirmed and status-limit refusals are not the worker's
        // to repair: the leader hears them at once.
        for reason in ["report_owner_unconfirmed", "worktree_status_limit"] {
            assert!(!askable(reason), "{reason} must go to the leader at once");
        }
    }

    #[test]
    fn a_bare_question_is_asked_as_a_report_not_a_blocker() {
        assert!(askable("worker_reply_question"));
        assert!(!askable("worker_reply_blocker"));
    }

    #[test]
    fn waiting_leader_words_reask_the_worker_with_the_words() {
        assert!(askable("leader_words_waiting"));
        let text = completion_text("task_9", "leader_words_waiting", None, &[]);
        assert!(text.contains("task_9"), "{text}");
        assert!(text.contains("leader_words_waiting"), "{text}");
        assert!(text.contains("They ride with this message"), "{text}");
        assert!(text.contains("TASK_REPORT task_9: COMPLETE"), "{text}");
    }

    #[test]
    fn windows_missing_tip_offers_only_a_commit_or_partial_report() {
        let text =
            super::missing_windows_commit("t1", Some("seat"), "COMPLETE tip=<sha>", "PARTIAL");
        assert!(text.contains("git -C seat rev-parse HEAD"), "{text}");
        assert!(text.contains("If no change is needed") && text.contains("PARTIAL"));
        assert!(!text.contains("Nothing to commit"));
    }

    #[cfg(not(windows))]
    #[test]
    fn the_answer_only_words_are_asked_for_on_their_own_line() {
        // The host accepts them only so: a worker that does what it is told
        // must pass.
        let text = completion_text("task_1", "worker_complete_tip_missing", None, &[]);
        assert!(
            text.contains("say exactly 'Nothing to commit' on a line of its own"),
            "{text}"
        );
        assert!(
            text.contains("另起一行原樣寫出 'Nothing to commit'"),
            "{text}"
        );
    }

    #[test]
    fn tracked_names_are_capped_single_line_and_never_untracked() {
        assert_eq!(
            super::parse_tracked_names(b" M work.txt\0A  staged.rs\0 D gone\0"),
            ["work.txt", "staged.rs", "gone"]
        );
        assert_eq!(
            super::parse_tracked_names(b"?? turn-1.mark\0 M work.txt\0"),
            ["work.txt"]
        );
        assert_eq!(super::parse_tracked_names(b" M a\nb\0"), ["a\\nb"]);
        assert!(super::parse_tracked_names(b"").is_empty());
        assert!(super::parse_tracked_names(b"?? only-untracked\0").is_empty());
        let mut many = Vec::new();
        for n in 0..7 {
            many.extend(format!(" M file-{n}\0").bytes());
        }
        let names = super::parse_tracked_names(&many);
        assert_eq!(names.len(), 5);
        assert_eq!(names[0], "file-0");
    }

    #[test]
    fn worker_report_reasks_name_the_task_and_exact_commands() {
        let seat = Some("/tmp/seat-1");
        for reason in [
            "worker_report_missing",
            "worker_report_malformed",
            "worker_report_task_mismatch",
            "worker_complete_tip_missing",
            "worker_report_status_unsupported",
            "worker_reply_question",
            "report_same_commit",
            "report_tip_mismatch",
            "worktree_dirty",
            "worktree_branch_mismatch",
        ] {
            let text = completion_text("task_1", reason, seat, &[]);
            assert!(
                text.contains(&format!(
                    "TASK_REPORT task_1: COMPLETE{} <one sentence>",
                    super::WORKER_REPORT_TIP_FIELD,
                )),
                "{reason} asks for the exact task: {text}"
            );
            assert!(
                text.contains("tip=") == cfg!(windows),
                "{reason} uses the host's tip rule: {text}"
            );
        }
        let dirty = completion_text("task_1", "worktree_dirty", seat, &["work.txt".to_string()]);
        assert!(
            dirty.contains("resolve conflicts") && !dirty.contains("checkout -- ."),
            "{dirty}"
        );
        assert!(
            dirty.contains("work.txt")
                && dirty.contains("git -C /tmp/seat-1 commit -am")
                && dirty.contains("may stay") != cfg!(windows),
            "dirty seat names the tracked files and what to do: {dirty}"
        );
        let unreadable = completion_text("task_1", "worktree_dirty", seat, &[]);
        assert!(
            unreadable.contains("git -C /tmp/seat-1 status --porcelain")
                && unreadable.contains("git -C /tmp/seat-1 commit -am"),
            "an unreadable seat still says what to do: {unreadable}"
        );
        let branch = completion_text("task_1", "worktree_branch_mismatch", seat, &[]);
        assert!(
            branch.contains("git -C /tmp/seat-1 rev-parse --abbrev-ref HEAD")
                && branch.contains("git -C /tmp/seat-1 checkout"),
            "wrong branch names the exact commands: {branch}"
        );
        let question = completion_text("task_1", "worker_reply_question", seat, &[]);
        assert!(
            question.contains("TASK_REPORT task_1: PARTIAL <what is left>")
                && question.contains("wefton task ask \"<what you need>\""),
            "a bare question is asked as COMPLETE, PARTIAL or task ask: {question}"
        );
        let tip_missing = completion_text("task_1", "worker_complete_tip_missing", seat, &[]);
        assert!(
            tip_missing.contains("Do not redo the task")
                && tip_missing.contains("Nothing to commit") != cfg!(windows)
                && tip_missing.contains("PARTIAL <what is left>"),
            "missing commit re-ask must offer only supported choices: {tip_missing}"
        );
    }
}

#[cfg(test)]
mod other_maker_tests {
    use super::other_maker;
    use wefton_contracts::runtime_list::vendor::vendor_of_runtime_model;
    use wefton_feature_ports::launch_judge::plan;

    #[test]
    fn an_unknown_maker_is_named_with_the_command() {
        let many = plan(None, "github.copilot", "worker", None, None, None);
        let ask = |runtime: &str, model: &str| {
            let vendor = vendor_of_runtime_model(runtime, model);
            other_maker(
                ("a1", runtime, model),
                &vendor,
                std::slice::from_ref(&many),
                "p1",
            )
            .expect("a sentence")
        };
        for (text, who) in [
            (ask("openai.codex", ""), "candidate github.copilot"),
            (ask("pi.pi", "auto"), "a1"),
        ] {
            assert!(text.contains(who), "{text}");
            assert!(text.contains("has no known vendor"), "{text}");
            assert!(text.contains("wefton agent spawn"), "{text}");
            assert!(text.contains("供應商不明"), "{text}");
        }
    }
}

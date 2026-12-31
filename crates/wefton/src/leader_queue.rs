//! The leader's queue: everything that waits for the leader right now,
//! each with the exact next command. Shared by `status` (a section) and
//! `inbox` (the whole output), so a leader back from idle sees the same
//! queue on both (A10/B12/T3/T8).

mod review_advice;
pub(crate) use review_advice::Advice;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_messages::reader::{Reader, seat};
use wefton_state_ports::leader_inbox::Notice;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

/// An ephemeral receipt belongs only to a line that actually made the
/// final screen. Nothing about delivery is stored in the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Receipt {
    Message(u64),
    Notice(Notice),
    Overflow(u64),
}

/// One thing waiting for the leader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    /// `question`, `reported`, `failed`, or `notice`.
    pub kind: &'static str,
    pub project: String,
    pub task: Option<String>,
    /// The bilingual one-liner, next command included (except notices, whose
    /// own text guides).
    pub text: String,
    /// The bare next command, when there is one.
    pub next: Option<String>,
    /// Stable id for the wait `open` list: the task id or the notice id;
    /// empty on `+N more` rows, which are counts, not items.
    pub item_id: String,
    /// Stable state marker for the open hash: the task state or the
    /// notice kind, so the same item in a new state hashes anew.
    pub state: String,
    /// When the wait started, for display (`-` when the row says nothing).
    pub since: String,
    /// The same moment in unix ms, for oldest-first order (0 when unknown).
    pub since_ms: u64,
    /// Hidden count on `+N more` rows; 0 on real items.
    pub more: u64,
    receipt: Option<Receipt>,
}

impl QueueItem {
    pub(crate) fn notice_event(&self) -> Option<JsonValue> {
        let notice = match &self.receipt {
            Some(Receipt::Notice(notice)) => notice.clone(),
            Some(Receipt::Overflow(_)) => wefton_state_ports::leader_inbox::Notice {
                id: self.item_id.clone(),
                kind: "leader_inbox_overflow".into(),
                agent: String::new(),
                text: self.text.clone(),
                at_ms: 0,
            },
            _ => return None,
        };
        Some(wefton_messages::wait_events::notice_json(
            notice, &self.text,
        ))
    }
}

/// Items shown per kind before the overflow line.
const KIND_CAP: usize = 20;

fn text_of(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    }
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    row.fields.get(key).and_then(text_of)
}

fn is_blocked(row: &StoredRecord) -> bool {
    matches!(row.fields.get("blocked"), Some(JsonValue::Bool(true)))
}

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

/// A task may still name a retired seat: the orphaned task waits for
/// a new worker or reviewer, and the inbox names the handover instead
/// of staying silent about it. Worker orphans read as questions (the
/// leader must act); reported orphans keep the reported kind. A
/// reported task whose worker is gone stays silent until its review
/// says FAIL — only then must the leader give the rework to a new
/// worker.
fn orphan_item(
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

fn question_item(project: &str, row: &StoredRecord, actor: Option<&str>) -> QueueItem {
    let (text, next) = wefton_feature_ports::task_wait::question_statement(row, project, actor);
    let (since, since_ms) = task_since(row);
    // Include the displayed question and target without a reader-specific
    // actor flag, so a new answer command wakes the same waiter.
    let blocker = wefton_feature_ports::task_wait::question_statement(row, project, None).0;
    QueueItem {
        kind: "question",
        project: project.to_string(),
        task: Some(row.id.clone()),
        text,
        next: Some(next),
        item_id: row.id.clone(),
        state: format!("{}:blocked:{blocker}", field(row, "state").unwrap_or("?")),
        since,
        since_ms,
        more: 0,
        receipt: None,
    }
}

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub(crate) fn inject_runner_waiting(
    report: &str,
    state: &dyn StatePorts,
    projects: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
) -> String {
    crate::app_entry::n01_status::inject_runner_waiting_with(
        report,
        state,
        projects,
        |store, id| runner_running(store, id, &context.data_dir),
        |id| {
            crate::next_commands::command_at_data_dir(
                start_runner(id, None),
                &context.data_dir,
                &context.data_source,
            )
        },
    )
}

fn start_runner(project: &str, actor: Option<&str>) -> String {
    let words: &[&str] = if cfg!(windows) {
        &["runner", "run", "--once"]
    } else {
        &["runner", "start"]
    };
    wefton_foundation::next_command::PrintedCommand::wefton(words)
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string()
}

/// A single observation of the same runner used by status for this project.
pub(crate) fn runner_running(
    store: &dyn StorePort,
    project: &str,
    data_dir: &std::path::Path,
) -> Result<bool, WeftonError> {
    #[cfg(target_os = "linux")]
    {
        let _ = data_dir;
        crate::app_entry::n01_status::observe_runner_daemon(store, project)
            .map(|view| view.daemon.is_some_and(|daemon| daemon.alive))
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let _ = store;
        crate::commands::runner::runner_windows::runner_lock_held(data_dir, project)
    }
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    {
        let _ = (store, project, data_dir);
        Ok(false)
    }
}

pub(crate) fn observed_review(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    let situation = wefton_feature_ports::task_wait::review_situation(store, row)?;
    observed_refine(store, project, row, data_dir, situation, None)
}

/// The queue screen's entry: the observed review from the shared
/// review-state tables instead of reads per task, then the same live
/// runner refinement.
pub(crate) fn observed_review_indexed(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
    tables: &wefton_feature_ports::task_wait::ReviewStateTables,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    let situation = wefton_feature_ports::task_wait::review_situation_indexed(store, row, tables)?;
    observed_refine(store, project, row, data_dir, situation, Some(tables))
}

fn observed_refine(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
    situation: wefton_feature_ports::task_wait::ReviewWait,
    tables: Option<&wefton_feature_ports::task_wait::ReviewStateTables>,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    use wefton_feature_ports::task_wait::ReviewWait;
    let ReviewWait::Awaiting {
        ref reviewer,
        ref request,
    } = situation
    else {
        return Ok(situation);
    };
    if request.is_empty() {
        return Ok(situation);
    }
    // A review still waiting for pickup (its request message is still
    // queued) stays a verify: pickup is the runner's job, not the
    // leader's. Only a taken wait consults the live runner.
    let queued = match tables {
        Some(tables) => {
            tables
                .request_row(request)
                .and_then(|row| field(row, "delivery_state"))
                == Some("QUEUED")
        }
        None => {
            let row = store.get("messages", request)?;
            row.as_ref().and_then(|row| field(row, "delivery_state")) == Some("QUEUED")
        }
    };
    if queued {
        return Ok(situation);
    }
    let runner_alive = runner_running(store, project, data_dir)?;
    let waiting = || ReviewWait::NotRunning {
        reviewer: reviewer.clone(),
        runner_alive,
    };
    if !runner_alive {
        return Ok(waiting());
    }
    let wefton_state_ports::store::Bounded::Complete(runs) = store.list_bounded(
        "runs",
        &|run| field(run, "requestMessageId") == Some(request.as_str()),
        256,
        100_000,
    )?
    else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "runs cannot be read: scan limit exceeded".into(),
            details: Default::default(),
        });
    };
    let queued = runs
        .iter()
        .any(|r| matches!(field(r, "status"), Some("queued" | "pending")));
    let current = wefton_feature_ports::request::load(store, request)?;
    let queued = queued
        && current
            .as_ref()
            .is_none_or(|row| row.state == wefton_contracts::request::State::Queued);
    let running = current.as_ref().is_none_or(|row| !row.terminal())
        && turn_running(store, project, reviewer, request)?;
    if queued || running {
        Ok(ReviewWait::InProgress {
            reviewer: reviewer.clone(),
            since: field(row, "updatedAt").map(str::to_owned),
        })
    } else {
        Ok(waiting())
    }
}

fn turn_running(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<bool, WeftonError> {
    wefton_agents::runner_svc::observe_request_turn(
        store,
        project,
        reviewer,
        request,
        &wefton_process::runtime_probe::LocalExecutableProbe,
        &wefton_process::native_runner_host(None)?,
        &wefton_process::tree_supervision::native_tree_supervisor(false),
    )
}

#[allow(clippy::too_many_arguments)]
fn reported_item(
    advice: &Advice,
    root: &dyn StorePort,
    store: &dyn StorePort,
    policy: &JsonValue,
    project: &str,
    row: &StoredRecord,
    actor: Option<&str>,
    main: &dyn Fn() -> Option<String>,
    tables: &wefton_feature_ports::task_wait::ReviewStateTables,
    rounds: Option<wefton_review::review::loop_sync::RoundBudget>,
    situation: wefton_feature_ports::task_wait::ReviewWait,
) -> Result<QueueItem, WeftonError> {
    let actor_flag = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner");
    let (mut text, next, state) = if let Some(budget) = rounds {
        let (used, limit) = (budget.used, budget.limit);
        if budget.extras_exhausted {
            let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
                .arg(&row.id)
                .raw("--drop")
                .flag("reason", "rounds-exhausted")
                .flag("project", project)
                .opt_flag("actor", actor_flag)
                .to_string();
            let line = format!(
                "task {} REPORTED, all rework rounds used ({used}/{limit}). Next: `{cmd}` / 任務 {} 已回報，返工輪次已用盡（{used}/{limit}）。下一步：`{cmd}`",
                row.id, row.id
            );
            (
                line,
                Some(cmd),
                format!("REPORTED:rounds_exhausted:{limit}"),
            )
        } else {
            let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
                .arg(&row.id)
                .flag("reason", "one-more-round")
                .flag("project", project)
                .opt_flag("actor", actor_flag)
                .to_string();
            let line = format!(
                "task {} REPORTED, rework round limit reached ({used}/{limit}). Next: `{cmd}` / 任務 {} 已回報，已達返工輪次上限（{used}/{limit}）。下一步：`{cmd}`",
                row.id, row.id
            );
            (line, Some(cmd), format!("REPORTED:needs_owner:{limit}"))
        }
    } else if crate::task_close::task_settlement::ready_to_close_on_main(
        root, store, project, row, &situation,
    ) {
        let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
            .arg(&row.id)
            .flag("project", project)
            .opt_flag("actor", actor_flag)
            .to_string();
        let line = format!(
            "task {} REPORTED, already promoted on main. Next: `{cmd}` / 任務 {} 已回報並併入主分支。下一步：`{cmd}`",
            row.id, row.id
        );
        (line, Some(cmd), "REPORTED:promoted".to_string())
    } else if let Some((by, reason)) =
        wefton_feature_ports::messages::review_waiver_for_current(&row.fields)
        && let Some(oid) = main()
    {
        let cmd = wefton_foundation::next_command::command(
            &wefton_feature_ports::task_wait::promote_words(&row.id, project, actor_flag, &oid),
        );
        let line = format!(
            "task {} REPORTED, review waived by {by}: {reason}. Next: `{cmd}`",
            row.id
        );
        (line, Some(cmd), "REPORTED:waived".to_string())
    } else {
        let (line, cmd) = if matches!(
            situation,
            wefton_feature_ports::task_wait::ReviewWait::NoReviewer
        ) {
            advice.statement(&row.id, Some(row))
        } else {
            wefton_feature_ports::task_wait::review_statement(
                &situation,
                &row.id,
                Some(row),
                project,
                actor,
                main,
            )
        };
        let prefix = if matches!(&situation,wefton_feature_ports::task_wait::ReviewWait::Verdict { verdict,.. } if verdict=="PASS")
            && wefton_feature_ports::task_wait::delivery_step(row)
                == wefton_feature_ports::task_wait::DeliveryStep::PromoteWork
        {
            "REPORTED:land"
        } else {
            "REPORTED"
        };
        (line, cmd, format!("{prefix}:{}", situation_tag(&situation)))
    };
    if !matches!(
        situation,
        wefton_feature_ports::task_wait::ReviewWait::RepairConfirmation {
            leader_reason: Some(_),
            ..
        }
    ) {
        text = Screen::line(text);
    }
    if let Some(review) = wefton_feature_ports::task_wait::current_review_indexed(tables, row)?
        && let Some(notice) = wefton_feature_ports::task_wait::repair_refusal_notice(
            &review.fields,
            &row.id,
            project,
            actor,
            actor.is_some_and(|actor| actor.starts_with("agent:")),
        )
    {
        text.push_str(". ");
        text.push_str(&notice);
    }
    if let Some(warning) =
        wefton_feature_ports::task_wait::unrun_checks_indexed(store, policy, row, actor, tables)
    {
        text.push('\n');
        text.push_str(&warning);
    }
    if let Some(hold) =
        wefton_feature_ports::required_checks::not_run_here_promotion_hold(policy, &row.fields)
    {
        text.push('\n');
        text.push_str(&Screen::line(hold));
    }
    // Before any promotion the leader hears the same sentence the
    // reviewer and the record carry, one per unreviewed file. The
    // next command stays the promotion: a person can still promote
    // knowingly.
    for sentence in wefton_contracts::review_wait::unreviewed_sentences(&row.fields) {
        text.push_str(". ");
        text.push_str(&sentence);
    }
    let (since, since_ms) = task_since(row);
    Ok(QueueItem {
        kind: "reported",
        project: project.to_string(),
        task: Some(row.id.clone()),
        text,
        next,
        item_id: row.id.clone(),
        state,
        since,
        since_ms,
        more: 0,
        receipt: None,
    })
}

fn failed_item(project: &str, row: &StoredRecord, actor: Option<&str>) -> QueueItem {
    let id = row.id.as_str();
    let command = wefton_feature_ports::task_wait::show_command(id, project, actor);
    let (since, since_ms) = task_since(row);
    QueueItem {
        kind: "failed",
        project: project.to_string(),
        task: Some(id.to_string()),
        text: format!("task {id} FAILED. Next: `{command}` / 任務 {id} 失敗。下一步：`{command}`"),
        next: Some(command),
        item_id: id.to_string(),
        state: "FAILED".to_string(),
        since,
        since_ms,
        more: 0,
        receipt: None,
    }
}

/// The same request is shown on every command, including taskless work.
/// A stop wins over both a stale run and the presence of a live daemon.
pub(crate) fn request_lines(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project: &str,
    selection: wefton_feature_ports::request::Selection<'_>,
    agent: Option<&str>,
    actor: Option<&str>,
    data_dir: &std::path::Path,
) -> Result<Vec<QueueItem>, WeftonError> {
    use wefton_contracts::request::{self, State, Stop};
    let missing = root
        .get("projects", project)?
        .as_ref()
        .and_then(|row| field(row, "repo"))
        .is_some_and(|path| !path.is_empty() && !std::path::Path::new(path).is_dir());
    let mut alive = None;
    let records = wefton_feature_ports::request::lines(store, project, selection, |row| {
        if row.state == State::Stopped {
            return Ok(None);
        }
        if missing {
            return Ok(Some("the project folder is missing"));
        }
        if alive.is_none() {
            alive = Some(runner_running(store, project, data_dir)?);
        }
        if alive == Some(false) {
            return Ok(Some("no runner is running"));
        }
        if row.state == State::Runs && !turn_running(store, project, &row.agent_id, &row.id)? {
            return Ok(Some("the request turn is not running"));
        }
        Ok(None)
    })?;
    let actor = actor.filter(|s| !s.is_empty() && *s != "human:runner" && *s != "system:wefton");
    Ok(records
        .into_iter()
        .filter_map(|(row, line)| {
            if agent.is_some_and(|want| want != row.agent_id) {
                return None;
            }
            let since_ms = row.broken_ms.unwrap_or(0);
            let state = format!(
                "request:{:?}:{}:{:?}:{}",
                row.state, row.tries, row.next_ms, line
            );
            let mut next = request::next_command(&row).map(|cmd| match row.stop {
                Some(Stop::Seat) => row.task_id.as_deref().map_or_else(
                    || {
                        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "list"])
                            .flag("project", project)
                            .opt_flag("actor", actor)
                            .to_string()
                    },
                    |task| wefton_feature_ports::task_wait::show_command(task, project, actor),
                ),
                _ => format!(
                    "{cmd}{}",
                    wefton_feature_ports::task_wait::actor_flag(actor)
                ),
            });
            let mut screen = Screen::default();
            if let Some((reason, _)) = line.rsplit_once(", next: `")
                && next.is_some()
            {
                screen.ours(reason);
            } else {
                screen.ours(line);
            }
            if next.is_none() && row.state != State::Stopped && alive == Some(false) && !missing {
                next = Some(start_runner(project, actor));
            }
            if let Some(cmd) = next.as_ref() {
                screen.ours(format!("Next: `{cmd}`"));
            }
            Some(QueueItem {
                kind: "request",
                project: project.into(),
                task: row.task_id,
                text: screen.render(),
                next,
                item_id: row.id,
                state,
                since: iso_from_ms(since_ms),
                since_ms,
                more: 0,
                receipt: None,
            })
        })
        .collect())
}

/// The project folder is gone: no turn starts in this project, and it
/// goes on by itself when the folder is back.
fn project_missing_item(project: &str, path: &str) -> QueueItem {
    QueueItem {
        kind: "project-missing",
        project: project.to_string(),
        task: None,
        text: {
            let mut screen = Screen::default();
            screen.ours("project folder is gone / 專案資料夾不存在");
            screen.outside(Outside::read(path), None, 2048);
            screen.ours("No turn starts until the folder is back / 資料夾回來後自動接續");
            screen.render()
        },
        next: None,
        item_id: format!("project-missing:{project}"),
        receipt: None,
        state: format!("project-missing:{path}"),
        since: "-".to_string(),
        since_ms: 0,
        more: 0,
    }
}

/// The stable tag of a reported task's review situation, for the open
/// hash: a new reviewer, request, run or verdict shows the task again.
fn situation_tag(situation: &wefton_feature_ports::task_wait::ReviewWait) -> String {
    use wefton_feature_ports::task_wait::ReviewWait;
    match situation {
        ReviewWait::RepairConfirmation {
            reviewer,
            leader_reason,
        } => {
            format!("repair:{reviewer}:{leader_reason:?}")
        }
        ReviewWait::NoReviewer => "noreviewer".to_string(),
        ReviewWait::JoinReviewPending => "joinreview".to_string(),
        ReviewWait::DeliveredUnreviewed(reason) => format!("unreviewed:{reason:?}"),
        ReviewWait::Awaiting { reviewer, request } => format!("awaiting:{reviewer}:{request}"),
        ReviewWait::InProgress { reviewer, .. } => format!("inprogress:{reviewer}"),
        ReviewWait::NotRunning {
            reviewer,
            runner_alive,
        } => format!("notrunning:{reviewer}:{runner_alive}"),
        ReviewWait::Verdict {
            reviewer,
            verdict,
            worker,
        } => format!("verdict:{reviewer}:{verdict}:{worker}"),
        ReviewWait::NoVerdict {
            reviewer,
            request,
            question_cause,
        } => format!("noverdict:{reviewer}:{request}:{question_cause}"),
        ReviewWait::VendorExhausted => "exhausted".to_string(),
        ReviewWait::Stalled { reviewer, request } => format!("stalled:{reviewer}:{request}"),
        ReviewWait::ReviewUncertain { reviewer, request } => {
            format!("reviewuncertain:{reviewer}:{request}")
        }
        ReviewWait::Interrupted { request, .. } => format!("interrupted:{request}"),
        ReviewWait::RunFailed { reviewer, run, .. } => format!("runfailed:{reviewer}:{run}"),
    }
}

/// A task row's last change as display text and unix ms: the stored
/// ISO time, or unknown when the row predates stamps.
fn task_since(row: &StoredRecord) -> (String, u64) {
    match field(row, "updatedAt").or_else(|| field(row, "createdAt")) {
        Some(at) => (at.to_string(), iso_ms(at).unwrap_or(0)),
        None => ("-".to_string(), 0),
    }
}

fn iso_ms(at: &str) -> Option<u64> {
    let since = wefton_foundation::runtime_time::parse_iso_time(at)?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(since.as_millis()).ok()
}

/// Unix ms as an ISO instant: the notice `since` in the wait `open` list.
fn iso_from_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let clock = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        clock / 3600,
        (clock % 3600) / 60,
        clock % 60,
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// A vendor exit fails its delivery, not the task. Retry that exact
/// message, preserving its recipient, question or review and owner epoch.
/// Once requeued it no longer matches, including on a repeated inbox read.
fn exited_items(
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> Vec<QueueItem> {
    use wefton_state_ports::store::Bounded;
    // A scan that cannot be read is not "no exited deliveries": the
    // screen names the failed read instead of omitting the retries.
    let rows = match store.list_bounded(
        "messages",
        &|row| {
            field(row, "project_id") == Some(project)
                && field(row, "delivery_state") == Some("FAILED")
                && field(row, "outcome") == Some("process_exited")
                && matches!(
                    field(row, "type"),
                    Some("TASK_ASSIGN" | "REVIEW_REQUEST" | "QUESTION")
                )
                && agent.is_none_or(|seat| field(row, "to") == Some(seat))
        },
        256,
        100_000,
    ) {
        Ok(Bounded::Complete(rows)) => rows,
        Ok(_) => return vec![limit_item(project, "messages")],
        Err(e) => return vec![error_item(project, "messages", e)],
    };
    rows.iter().filter_map(|row| {
        let current = match wefton_messages::tasks_messages::exited_retry_current(store, row) {
            Ok(current) => current,
            Err(e) => return Some(message_recheck_failed(project, row, e)),
        };
        if !current {
            return None;
        }
        let seat = field(row, "to")?;
        let kind = field(row, "type")?;
        let task = field(row, "task_id");
        let target = task.unwrap_or(&row.id);
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
            .arg(&row.id)
            .opt_flag("actor", actor.filter(|a| !a.trim().is_empty() && *a != "human:runner"))
            .to_string();
        let since = field(row, "failed_at").unwrap_or("-");
        Some(QueueItem {
            kind: "failed",
            project: project.to_owned(),
            task: task.map(str::to_owned),
            text: format!("{kind} {target} ({seat}): vendor exited. Check its effects before retrying / 執行程式已結束，重試前請先確認已完成的操作。 `{command}`"),
            next: Some(command),
            item_id: row.id.clone(),
            state: "process_exited".into(),
            since: since.to_owned(),
            since_ms: iso_ms(since).unwrap_or_default(),
            more: 0,
            receipt: None,
        })
    }).collect()
}

/// The task rows of one project waiting for the leader, uncapped:
/// blocked questions, tasks awaiting review, failed tasks and assigned
/// tasks whose handover died. Shared by
/// `collect` (which caps per kind for display) and `collect_open`
/// (which sorts everything by time and cuts once).
#[allow(clippy::too_many_arguments)]
fn scan_tasks(
    advice: &Advice,
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    data_dir: &std::path::Path,
    deliveries: Vec<wefton_contracts::request::Row>,
) -> (Vec<QueueItem>, Vec<QueueItem>, Vec<QueueItem>) {
    let project = match root.get("projects", project_id) {
        Ok(project) => project,
        Err(e) => return (vec![error_item(project_id, "projects", e)], vec![], vec![]),
    };
    let policy = project
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    let tip = std::cell::OnceCell::new();
    let main = || {
        tip.get_or_init(|| crate::next_commands::main_oid(root, project_id))
            .clone()
    };
    let mut rows = match store.list_bounded(
        "tasks",
        &|row| {
            field(row, "projectId") == Some(project_id)
                && agent.is_none_or(|want| field(row, "assignee") == Some(want))
        },
        100_000,
        100_001,
    ) {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        Ok(_) => return (vec![limit_item(project_id, "tasks")], vec![], vec![]),
        Err(e) => return (vec![error_item(project_id, "tasks", e)], vec![], vec![]),
    };
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    // One screen reads the review state once into tables by task, and
    // every reported item looks there: per-task reads multiplied full
    // scans and hundreds of keyed reads by the number of reported tasks
    // (live 12-28, 12-29).
    let reported_rows: Vec<&StoredRecord> = rows
        .iter()
        .filter(|row| field(row, "state") == Some("REPORTED"))
        .collect();
    let tables = wefton_feature_ports::task_wait::ReviewStateTables::collect(store, &reported_rows);
    let task_ids: Vec<&str> = reported_rows.iter().map(|row| row.id.as_str()).collect();
    let budgets = wefton_review::review::loop_sync::round_budgets(store, &task_ids);
    let mut questions = Vec::new();
    let mut reported = Vec::new();
    let mut failed = Vec::new();
    failed.extend(exited_items(store, project_id, actor, agent));
    if let Some(path) = project
        .as_ref()
        .and_then(|row| field(row, "repo"))
        .filter(|path| !path.is_empty() && !std::path::Path::new(path).is_dir())
    {
        failed.push(project_missing_item(project_id, path));
    }
    let mut requests = std::collections::BTreeSet::new();
    match request_lines(
        root,
        store,
        project_id,
        wefton_feature_ports::request::Selection::Queue(deliveries),
        agent,
        actor,
        data_dir,
    ) {
        Err(error) => failed.push(error_item(project_id, "requests", error)),
        Ok(lines) => {
            for request in lines {
                requests.insert(request.item_id.clone());
                failed.push(request);
            }
        }
    }
    for row in &rows {
        // Retired seats first: an orphaned task names its handover,
        // even when it is not blocked and has nothing else to report.
        if let Some(item) = orphan_item(store, project_id, row, actor) {
            match item.kind {
                "reported" => reported.push(item),
                _ => questions.push(item),
            }
            continue;
        }
        if wefton_feature_ports::messages::answer_unconfirmed(&row.fields)
            && let Some(cmd) = wefton_feature_ports::messages::answer_retry_command(
                row,
                project_id,
                actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner"),
            )
        {
            let (since, since_ms) = task_since(row);
            let id = &row.id;
            reported.push(QueueItem {
                kind: "reported",
                project: project_id.into(),
                task: Some(id.clone()),
                text: format!("Task {id} remains open. Request a fresh report with `{cmd}` / 任務 {id} 的答案未確認，請用此命令要求重新回報"),
                next: Some(cmd.to_string()),
                item_id: id.clone(),
                state: format!("{}:answer_unconfirmed", field(row, "state").unwrap_or("?")),
                since,
                since_ms,
                more: 0,
                receipt: None,
            });
            continue;
        }
        match field(row, "state") {
            Some("ASSIGNED" | "IN_PROGRESS") if is_blocked(row) => {
                questions.push(question_item(project_id, row, actor));
            }
            Some("REPORTED")
                if !field(row, "reviewRequestMessageId")
                    .is_some_and(|id| requests.contains(id)) =>
            {
                // A review running normally is not the leader's to do.
                match observed_review_indexed(store, project_id, row, data_dir, &tables) {
                    Ok(wefton_feature_ports::task_wait::ReviewWait::InProgress { .. }) => {}
                    Ok(situation) => reported.push(
                        reported_item(
                            advice,
                            root,
                            store,
                            policy,
                            project_id,
                            row,
                            actor,
                            &main,
                            &tables,
                            budgets.get(&row.id).copied(),
                            situation,
                        )
                        .unwrap_or_else(|e| error_item(project_id, "review", e)),
                    ),
                    Err(e) => reported.push(error_item(project_id, "review", e)),
                }
            }
            Some("FAILED") => {
                failed.push(failed_item(project_id, row, actor));
            }
            _ => {}
        }
    }
    if let Some(oid) = tip.get().and_then(Option::as_deref) {
        combine_passes(store, project_id, actor, oid, &mut reported);
        if let Some(index) = reported
            .iter()
            .position(|item| item.state.starts_with("batch:") && item.next.is_some())
        {
            reported[..=index].rotate_right(1);
        }
    }
    (questions, reported, failed)
}

fn combine_passes(
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    main: &str,
    reported: &mut [QueueItem],
) {
    use crate::n01_commands::review_commands::review_refs::integrate::leader;
    let actor = actor.filter(|a| !a.is_empty() && *a != "human:runner");
    let mut passes = reported
        .iter_mut()
        .filter(|item| item.state.starts_with("REPORTED:land:") && item.next.is_some())
        .collect::<Vec<_>>();
    if passes.is_empty() {
        return;
    }
    let active = store.list_bounded(
        "integration-batches",
        &|row| {
            field(row, "projectId") == Some(project)
                && field(row, "base") == Some(main)
                && !matches!(field(row, "state"), Some("superseded" | "promoted"))
        },
        100_000,
        100,
    );
    let mut action = None;
    let mut note = String::new();
    let mut tag = format!("batch:plan:{main}");
    if let Ok(wefton_state_ports::store::Bounded::Complete(batches)) = active {
        for batch in batches {
            let Some(JsonValue::Array(members)) = batch.fields.get("members") else {
                continue;
            };
            if !members
                .iter()
                .any(|v| passes.iter().any(|item| text_of(v) == item.task.as_deref()))
            {
                continue;
            }
            if let Some(id) = field(&batch, "culpritTask") {
                let Some(task) = store.get("tasks", id).ok().flatten() else {
                    continue;
                };
                if !wefton_messages::task_lifecycle::current_batch_return(&batch, &task) {
                    continue;
                }
                let writer = field(&task, "assignee").unwrap_or("?");
                note = format!(
                    "Combined check failed. Return {id} to {writer}. / 合併檢查失敗，將 {id} 退回 {writer}。"
                );
            }
            if let Some((op, command)) = leader::step(project, actor, &batch) {
                tag = format!("batch:{op}:{}:{}", batch.id, batch.version);
                action = Some(command);
                break;
            }
        }
    }
    if passes.len() < 2 && action.is_none() {
        return;
    }
    let command = action.unwrap_or_else(|| leader::plan(project, actor, main));
    if note.is_empty() {
        note = "Check and land together / 一起檢查並合併".into();
    }
    passes.sort_by_key(|item| std::cmp::Reverse(item.since_ms));
    for (index, item) in passes.into_iter().enumerate() {
        let Some(previous) = item.next.take() else {
            continue;
        };
        item.text = item
            .text
            .replace(&format!(". Next: `{previous}`"), ".")
            .replace(&format!("下一步：`{previous}`"), "");
        item.state = tag.clone();
        if index == 0 {
            item.text.push_str(&format!(" {note} Next: `{command}`"));
            item.next = Some(command.clone());
        }
    }
}

/// Whether the open list keeps a notice under `--agent`, exactly as the
/// events do: a human watching one agent keeps only that agent's
/// notices; a leader naming another agent keeps none (delivery takes
/// none for them either); otherwise every notice stays.
fn keep_notice(actor: Option<&str>, agent: Option<&str>, notice_agent: &str) -> bool {
    match agent {
        None => true,
        Some(want) => match actor {
            Some(actor) if actor.starts_with("agent:") => {
                actor.strip_prefix("agent:") == Some(want) && notice_agent == want
            }
            _ => notice_agent == want,
        },
    }
}

fn notice_items(
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    requests: &mut [QueueItem],
) -> Vec<QueueItem> {
    let (pending, overflow) = match wefton_state_ports::leader_inbox::peek_result(store, project_id)
    {
        Ok(pair) => pair,
        Err(e) => return vec![error_item(project_id, "leader-inbox", e)],
    };
    let pending = wefton_state_ports::leader_inbox::collapse_timer_alerts(pending);
    let mut notices: Vec<_> = pending
        .into_iter()
        .filter(|notice| keep_notice(actor, agent, &notice.agent))
        .filter(|notice| {
            let Some(id) = wefton_state_ports::reminders::stopped_request(notice) else {
                return true;
            };
            if let Some(item) = requests
                .iter_mut()
                .find(|item| item.kind == "request" && item.item_id == id)
            {
                item.receipt = Some(Receipt::Notice(notice.clone()));
                return false;
            }
            true
        })
        .map(|notice| {
            let sender = if notice.agent.is_empty() {
                "system"
            } else {
                notice.agent.as_str()
            };
            let body = wefton_state_ports::reminders::notice_text(
                &notice.kind,
                &notice.text,
                actor.is_some_and(|a| a.starts_with("agent:")),
            );
            let mut text =
                Screen::words(Outside::read(body), Some(Outside::read(sender)), usize::MAX);
            let mut next = None;
            if notice.kind == "waiting_on_human" {
                match wefton_state_ports::reminders::subjects(store, &notice) {
                    Ok(ids) => {
                        if let [task] = ids.as_slice() {
                            let show = wefton_feature_ports::task_wait::show_command(
                                task, project_id, actor,
                            );
                            text.push_str(&format!("\nfull report / 完整報告：{show}"));
                            next = Some(show);
                        }
                    }
                    Err(e) => return error_item(project_id, "tasks", e),
                }
            }
            QueueItem {
                kind: "notice",
                project: project_id.into(),
                task: None,
                text,
                next,
                item_id: notice.id.clone(),
                state: format!("notice:{}:{}:{}", notice.kind, notice.agent, notice.text),
                since: iso_from_ms(notice.at_ms),
                since_ms: notice.at_ms,
                more: 0,
                receipt: Some(Receipt::Notice(notice)),
            }
        })
        .collect();
    // The overflow line is a notice addressed to no watched agent, so a
    // `--agent` watch leaves it out, as delivery does. It names how many
    // wait beyond the page and the wait that delivers them.
    if overflow > 0 && agent.is_none() {
        let text = wefton_state_ports::leader_inbox::overflow_text(project_id, overflow);
        notices.push(QueueItem {
            kind: "notice",
            project: project_id.into(),
            task: None,
            text,
            next: None,
            item_id: "leader-inbox-overflow".into(),
            state: format!("overflow:{overflow}"),
            since: "-".into(),
            since_ms: u64::MAX,
            more: 0,
            receipt: Some(Receipt::Overflow(overflow)),
        });
    }
    notices
}

/// The exited-delivery item when its own recheck cannot be read: the
/// message stays named, with the command to look, instead of vanishing
/// while the other retries read as always.
fn message_recheck_failed(project: &str, row: &StoredRecord, error: WeftonError) -> QueueItem {
    let mut screen = Screen::default();
    screen.ours(format!(
        "message {} cannot be rechecked: run `wefton doctor` to inspect the store / 訊息 {} 無法重新確認：請執行 `wefton doctor` 檢查儲存",
        row.id, row.id
    ));
    screen.outside(Outside::read(error.message), None, 2048);
    let since = field(row, "failed_at").unwrap_or("-");
    QueueItem {
        kind: "failed",
        project: project.to_owned(),
        task: field(row, "task_id").map(str::to_owned),
        text: screen.render(),
        next: Some("wefton doctor".to_string()),
        item_id: row.id.clone(),
        state: "recheck_unreadable".into(),
        since: since.to_owned(),
        since_ms: iso_ms(since).unwrap_or_default(),
        more: 0,
        receipt: None,
    }
}

fn error_item(project: &str, collection: &'static str, error: WeftonError) -> QueueItem {
    let mut screen = Screen::default();
    screen.ours(format!(
        "{collection} cannot be read / 無法讀取 {collection}:"
    ));
    screen.outside(Outside::read(error.message), None, 2048);
    // The one command to look with; no other next step for this item.
    // The screen binder adds the data directory to it at render.
    screen.ours("Run `wefton doctor` to inspect the store. / 請執行 `wefton doctor` 檢查儲存。");
    QueueItem {
        kind: "error",
        project: project.into(),
        task: None,
        text: screen.render(),
        next: Some("wefton doctor".to_string()),
        item_id: format!("read-error-{collection}"),
        state: "error".into(),
        since: "-".into(),
        since_ms: 0,
        more: 0,
        receipt: None,
    }
}

fn limit_item(project: &str, collection: &'static str) -> QueueItem {
    error_item(
        project,
        collection,
        WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: "scan limit reached / 已達讀取上限".into(),
            details: Default::default(),
        },
    )
}

pub(crate) fn message_body(row: &StoredRecord) -> String {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) if body.len() == 1 && body.contains_key("text") => match body
            .get("text")
            .and_then(text_of)
        {
            Some(text) if !text.trim().is_empty() => text.to_owned(),
            Some(_) => "(empty message / 空訊息)".into(),
            None => wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(body.clone())),
        },
        Some(JsonValue::Object(body))
            if body
                .get("text")
                .and_then(text_of)
                .is_some_and(|s| !s.trim().is_empty()) =>
        {
            body.get("text")
                .and_then(text_of)
                .unwrap_or_default()
                .into()
        }
        Some(body) => wefton_storage::st_audit_log::canonical_json(body),
        None => "(no body / 無訊息內容)".into(),
    }
}

fn sequence(row: &StoredRecord) -> u64 {
    match row.fields.get("seq") {
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0),
        _ => 0,
    }
}

/// Keep the oldest page, counting the rest. No secret scrubbing, sender
/// lookup or command construction for the rest of a large backlog.
fn leader_message_items(
    advice: &Advice,
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    reader: &Reader<'_>,
    whole: bool,
) -> (Vec<QueueItem>, Vec<wefton_contracts::request::Row>) {
    let mut failed = Vec::new();
    let mut rows = Vec::new();
    let mut after = String::new();
    let mut count = 0usize;
    let mut errors = Vec::new();
    const PAGE: usize = 512;
    for page in 0..2048 {
        let batch = match store.list_page("messages", &after, PAGE) {
            Ok(batch) => batch,
            Err(e) => {
                errors.push(error_item(project, "messages", e));
                break;
            }
        };
        let end = batch.len() < PAGE;
        if let Some(last) = batch.last() {
            if last.id <= after {
                errors.push(limit_item(project, "messages"));
                break;
            }
            after.clone_from(&last.id);
        }
        for row in batch {
            if field(&row, "project_id") == Some(project)
                && let Some(delivery) = wefton_feature_ports::request::legacy(&row)
            {
                if failed.len() < 4096 {
                    failed.push(delivery);
                } else if failed.len() == 4096 {
                    errors.push(limit_item(project, "requests"));
                    failed.push(delivery);
                }
                continue;
            }
            if field(&row, "delivery_state") == Some("QUEUED")
                && reader.to_office(&row)
                && reader.may_read(Some(&row))
                && agent.is_none_or(|want| {
                    field(&row, "to").map(seat) == Some(want)
                        || field(&row, "from").map(seat) == Some(want)
                })
            {
                count += 1;
                rows.push(row);
            }
        }
        rows.sort_unstable_by(|a, b| sequence(a).cmp(&sequence(b)).then_with(|| a.id.cmp(&b.id)));
        rows.truncate(KIND_CAP);
        if end {
            break;
        }
        if page == 2047 {
            errors.push(limit_item(project, "messages"));
        }
    }
    let mut items = errors;
    for row in rows {
        match message_item(advice, store, project, actor, reader, &row, whole) {
            Ok(item) => items.push(item),
            Err(e) => items.push(error_item(project, "tasks", e)),
        }
    }
    if count > KIND_CAP {
        items.push(more_item(project, "message", count - KIND_CAP, actor));
    }
    failed.truncate(4096);
    (items, failed)
}

fn message_item(
    advice: &Advice,
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    reader: &Reader<'_>,
    row: &StoredRecord,
    whole: bool,
) -> Result<QueueItem, WeftonError> {
    use wefton_foundation::next_command::PrintedCommand;
    let body = message_body(row);
    let from = seat(field(row, "from").unwrap_or("system"));
    let task_id = field(row, "task_id");
    let actor = actor.filter(|a| !a.is_empty() && *a != "human:runner");
    let show = PrintedCommand::wefton(&["message", "show"])
        .arg(&row.id)
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string();
    let mut screen = Screen::default();
    // Queued office mail appears only here, even in wait. Keep the type
    // the event would have shown alongside the message id.
    screen.ours(format!(
        "message {} {}",
        Screen::label(Outside::read(&row.id)),
        Screen::label(Outside::read(field(row, "type").unwrap_or("INFO"))),
    ));
    // A second report may have arrived since this notice was queued.
    // Render the current action without treating any message body as ours.
    let next = if let Some((statement, command)) = advice.notice(row) {
        screen.ours("from system:wefton:");
        screen.ours(statement);
        command.unwrap_or(show)
    } else {
        // A wait is delivery. The entire stored message is rendered there;
        // the non-consuming inbox may abbreviate with an exact reader command.
        let short = !whole && Screen::exceeds(&Outside::read(&body), 4, 800);
        let mut next = show.clone();
        screen.preview(
            Outside::read(body),
            Some(Outside::read(from)),
            if short { 4 } else { usize::MAX },
            if short { 800 } else { usize::MAX },
        );
        if short {
            screen.ours(format!("Full text: `{show}`."));
        }
        if reader.can_answer(from) {
            let mut answer = PrintedCommand::wefton(&["message", "send"])
                .arg(from)
                .raw("\"<answer>\"")
                .flag("project", project)
                .opt_flag("actor", actor);
            if let Some(task) = task_id
                && let Some(row) = store.get("tasks", task)?
                && field(&row, "projectId") == Some(project)
                && field(&row, "assignee") == Some(from)
                && matches!(field(&row, "state"), Some("ASSIGNED" | "IN_PROGRESS"))
            {
                answer = answer.flag("task", task);
            }
            let answer = answer.to_string();
            if !short {
                next.clone_from(&answer);
            }
            screen.ours(format!("Answer with `{answer}`."));
        } else if !short {
            screen.ours(format!("Full text: `{show}`."));
        }
        next
    };
    let queued = field(row, "queued_at").unwrap_or("-");
    Ok(QueueItem {
        kind: "message",
        project: project.into(),
        task: task_id.map(str::to_owned),
        text: screen.render(),
        next: Some(next),
        item_id: row.id.clone(),
        state: format!("message:{}:{}", sequence(row), row.version),
        since: queued.into(),
        since_ms: iso_ms(queued).unwrap_or(0),
        more: 0,
        receipt: Some(Receipt::Message(row.version)),
    })
}

/// Called only after a successful unshortened flush. Leadership transfer
/// takes the same lock. Retry only optimistic conflicts, rebuilding every
/// change from current rows without acknowledging a replacement.
pub(crate) fn mark_shown(
    state: &std::sync::Arc<dyn StatePorts>,
    project: &str,
    actor: &wefton_policy_rules::rbac::Principal,
    open: &WaitOpen,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::{AuditedChange, project_lock::ProjectLock};
    if !matches!(actor, wefton_policy_rules::rbac::Principal::Agent(_))
        || !open.shown.iter().any(|i| i.receipt.is_some())
    {
        return Ok(());
    }
    let _lock = ProjectLock::acquire(state.store(), project)?;
    let store = state.project_store(project)?;
    wefton_state_ports::leader_inbox::tell(store, || {
        let reader = crate::commands::inbox::inbox_command::reader(state, project, actor)?;
        if !reader.may_mark() {
            return Ok(Vec::new());
        }
        let mut writes = Vec::new();
        let mut messages = Vec::new();
        let mut notices = Vec::new();
        let mut overflow = 0;
        for item in &open.shown {
            match &item.receipt {
                Some(Receipt::Message(version)) => {
                    if let Some(mut row) = store.get("messages", &item.item_id)?
                        && row.version == *version
                        && reader.may_read(Some(&row))
                        && reader.to_office(&row)
                        && field(&row, "delivery_state") == Some("QUEUED")
                    {
                        row.fields.insert(
                            "delivery_state".into(),
                            JsonValue::String("ACKNOWLEDGED".into()),
                        );
                        writes.push(AuditedChange::Replace {
                            collection: "messages".into(),
                            record: row,
                        });
                        messages.push(item.item_id.as_str());
                    }
                }
                Some(Receipt::Notice(notice)) => notices.push(notice),
                Some(Receipt::Overflow(n)) => overflow = *n,
                None => {}
            }
        }
        wefton_state_ports::leader_inbox::plan_seen(
            store,
            project,
            &notices,
            overflow,
            &messages,
            &mut writes,
        )?;
        Ok(writes)
    })
}

/// Held seats from the same `runtime-holds` records `status` reads,
/// each with its held-until: taking the inbox never removes them. A
/// `--agent` watch keeps them: a hold stops a pool, not one agent.
fn hold_items(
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
fn ended_items(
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
fn failed_start_items(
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

fn more_item(project_id: &str, kind: &'static str, rest: usize, actor: Option<&str>) -> QueueItem {
    let actor = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner");
    let list = if kind == "notice" || kind == "message" {
        wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
            .flag("project", project_id)
            .opt_flag("actor", actor)
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "list"])
            .flag("project", project_id)
            .opt_flag("actor", actor)
            .to_string()
    };
    QueueItem {
        kind,
        project: project_id.to_string(),
        task: None,
        text: format!("+{rest} more {kind}; see `{list}` / 另有 {rest} 筆{kind}；請看 `{list}`"),
        next: Some(list),
        item_id: String::new(),
        state: "more".to_string(),
        since: "-".to_string(),
        since_ms: 0,
        more: rest as u64,
        receipt: None,
    }
}

/// Everything a `wait` carries as `open`: the same queue `status`
/// shows plus the held seats and ended turns from the records `status`
/// reads — uncapped, so `wait_open` sorts everything by time first and
/// cuts once, and `--agent` filters as it filters the events.
#[allow(clippy::too_many_arguments)]
pub fn collect_open(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    now_ms: u64,
    reader: &Reader<'_>,
    data_dir: &std::path::Path,
) -> Vec<QueueItem> {
    let advice = Advice::new(project_id, data_dir, actor);
    let (messages, failed_mail) =
        leader_message_items(&advice, store, project_id, actor, agent, reader, true);
    let (questions, reported, mut failed) = scan_tasks(
        &advice,
        root,
        store,
        project_id,
        actor,
        agent,
        data_dir,
        failed_mail,
    );
    let mut items = notice_items(store, project_id, actor, agent, &mut failed);
    items.extend(messages);
    items.extend(questions);
    items.extend(reported);
    items.extend(failed);
    items.extend(hold_items(root, project_id, actor, now_ms));
    let mut ended = ended_items(store, project_id, actor, agent);
    ended.extend(failed_start_items(store, project_id, actor, agent));
    items.extend(ended);
    items
}

/// Everything waiting for the leader in one project: pending notices
/// (spawn failures, holds), blocked questions, tasks awaiting review,
/// failed tasks. `actor` fills the `--actor` of each next command; without
/// it the commands rely on the reader's context. Items cap per kind; the
/// overflow names `task list`. Worker words are scrubbed at render, like
/// `wait` scrubs its events.
pub fn collect(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    reader: &Reader<'_>,
    data_dir: &std::path::Path,
) -> Vec<QueueItem> {
    let advice = Advice::new(project_id, data_dir, actor);
    let (messages, failed_mail) =
        leader_message_items(&advice, store, project_id, actor, None, reader, false);
    let (mut questions, mut reported, mut failed) = scan_tasks(
        &advice,
        root,
        store,
        project_id,
        actor,
        None,
        data_dir,
        failed_mail,
    );
    let hidden_questions = questions.len().saturating_sub(KIND_CAP);
    let hidden_reported = reported.len().saturating_sub(KIND_CAP);
    let hidden_failed = failed.len().saturating_sub(KIND_CAP);
    questions.truncate(KIND_CAP);
    reported.truncate(KIND_CAP);
    let mut notices = notice_items(store, project_id, actor, None, &mut failed);
    failed.truncate(KIND_CAP);
    let mut items = Vec::new();
    let hidden_notices = notices.len().saturating_sub(KIND_CAP);
    notices.truncate(KIND_CAP);
    for (kind, mut group, rest) in [
        ("notice", notices, hidden_notices),
        ("message", messages, 0),
        ("question", questions, hidden_questions),
        ("reported", reported, hidden_reported),
        ("failed", failed, hidden_failed),
    ] {
        if rest > 0 {
            // Notices are not tasks: `task list` cannot show them, but
            // `wait` delivers them.
            group.push(more_item(project_id, kind, rest, actor));
        }
        items.extend(group);
    }
    items
}

/// Tie a printed command to the same data root if it was selected by flag.
pub(crate) fn at_data_dir(items: &mut [QueueItem], data_dir: &std::path::Path, data_source: &str) {
    let bind =
        |command: String| crate::next_commands::command_at_data_dir(command, data_dir, data_source);
    for item in items {
        if matches!(item.kind, "failed" | "hold") {
            item.text = Screen::line(&item.text);
        }
        if item.state.starts_with("batch:")
            && let Some(cmd) = &item.next
        {
            item.text = item.text.replace(cmd, &bind(cmd.clone()));
        } else {
            item.text = Screen::steps(&item.text, &bind);
        }
        item.next = item.next.take().map(bind);
    }
}

/// All status routes bind their generated actions before composing
/// the human report. The queue's commands already carry this binding.
pub(crate) fn prepare_status(
    value: &mut serde_json::Value,
    context: &wefton_feature_ports::commands::GlobalContext,
) {
    if value.get("dataDir").is_none() {
        value["dataDir"] = context.data_dir.display().to_string().into();
    }
    Screen::status_fields(value, &|command| {
        crate::next_commands::command_at_data_dir(command, &context.data_dir, &context.data_source)
    });
}

pub(crate) fn queue_json(items: &[QueueItem]) -> impl Iterator<Item = serde_json::Value> + '_ {
    items.iter().map(|item| {
        serde_json::json!({
            "kind": item.kind,
            "project": item.project,
            "task": item.task,
            "text": item.text,
            "next": item.next,
        })
    })
}

/// JSON array of everything waiting for the leader across all projects: the
/// same queue `inbox` shows, so a leader back from idle sees what waits
/// without replaying cursors (A10/B12). Each item names its project, task,
/// bilingual line and exact next command. The next commands address the
/// leader of record where one is known.
pub(crate) fn status_json(
    state: std::sync::Arc<dyn StatePorts>,
    projects: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
) -> String {
    let actor = match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Agent(id) => format!("agent:{id}"),
        wefton_cli::caller::Binding::Absent => context
            .actor
            .clone()
            .unwrap_or_else(|| "human:operator".into()),
        wefton_cli::caller::Binding::Broken(_) => return "[]".into(),
    };
    let principal = wefton_policy_rules::rbac::parse_principal(&actor);
    let mut ids: Vec<&str> = projects.iter().map(String::as_str).collect();
    ids.sort();
    let mut items: Vec<serde_json::Value> = Vec::new();
    for id in ids {
        let mut queue = match crate::commands::inbox::inbox_command::reader(&state, id, &principal)
        {
            Ok(reader) if reader.may_read(None) => match state.project_store(id) {
                Ok(store) => collect(
                    state.store(),
                    store,
                    id,
                    Some(&actor),
                    &reader,
                    &context.data_dir,
                ),
                Err(e) => vec![error_item(id, "project", e)],
            },
            Ok(_) => continue,
            Err(e) => vec![error_item(id, "leader queue", e)],
        };
        at_data_dir(&mut queue, &context.data_dir, &context.data_source);
        items.extend(queue_json(&queue));
    }
    serde_json::Value::Array(items).to_string()
}

/// Splice the leader queue into a `status` JSON report object.
pub(crate) fn inject_status(report: &str, queue: &str) -> String {
    match report.strip_prefix('{') {
        Some(rest) => format!("{{\"leaderQueue\":{queue},{rest}"),
        None => report.to_string(),
    }
}

/// What a `wait` carries as `open`: the same queue `status` shows,
/// newest first, capped, every item with its one Next command.
pub struct WaitOpen {
    pub shown: Vec<QueueItem>,
    pub more: u64,
    pub more_command: String,
    /// Short hash of the ids and states of the whole open list (not
    /// just the shown cap), for the wait cursor.
    pub hash: String,
}

/// Items printed per `wait` before the overflow line.
pub const OPEN_CAP: usize = 20;

/// Urgency rank for the flat `wait` cut: blocked workers first, system
/// notices last. Unknown kinds sort with notices, never first.
fn kind_rank(kind: &str) -> u8 {
    match kind {
        "question" => 0,
        "reported" => 1,
        "failed" => 2,
        _ => 3,
    }
}

/// Reshape the leader queue into the wait `open` list: drop the
/// per-kind `+N more` rows into one hidden count, newest first, at most
/// `OPEN_CAP` shown. Notices point at the inbox, so every open item
/// carries the one Next command. Pure read: no writes for this.
pub fn wait_open(items: Vec<QueueItem>, project: &str, actor: &str) -> WaitOpen {
    let mut more = 0u64;
    let mut real: Vec<QueueItem> = items
        .into_iter()
        .filter(|item| {
            if item.more > 0 {
                more += item.more;
                false
            } else {
                true
            }
        })
        .collect();
    // The newest and most urgent first (live 12-28: oldest-first buried
    // the fresh work under days-old timers). The flat cut at OPEN_CAP
    // must not let a notice flood bury blocked work, so kinds rank
    // before time: a live blocked worker burns now (question), then
    // reviewable results (reported), failed triage (failed), and system
    // notices last (the inbox keeps every kind under its own cap, so
    // nothing is lost there). Newest first within a kind; ties stay
    // stable by id.
    // Delivery notices drain in inbox order. The overflow receipt was
    // appended last and keeps its reserved place at the end of the page.
    real.sort_by(|left, right| {
        match (left.kind == "notice", right.kind == "notice") {
            (true, true) => return std::cmp::Ordering::Equal,
            (true, false) => return std::cmp::Ordering::Greater,
            (false, true) => return std::cmp::Ordering::Less,
            (false, false) => {}
        }
        (kind_rank(left.kind), right.since_ms, &left.item_id).cmp(&(
            kind_rank(right.kind),
            left.since_ms,
            &right.item_id,
        ))
    });
    let hash = open_hash(&real, project);
    // Recurring task rows must not starve mail that only wait can drain.
    // Keep one place for each kind and the overflow count at the cut.
    if real.len() > OPEN_CAP {
        let mut reserved = std::collections::BTreeSet::new();
        let mut chosen: std::collections::BTreeSet<_> = real
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                reserved.insert((
                    item.kind,
                    matches!(item.receipt, Some(Receipt::Overflow(_))),
                ))
            })
            .map(|(index, _)| index)
            .take(OPEN_CAP)
            .collect();
        for index in 0..OPEN_CAP {
            if chosen.len() == OPEN_CAP {
                break;
            }
            chosen.insert(index);
        }
        more += (real.len() - chosen.len()) as u64;
        real = real
            .into_iter()
            .enumerate()
            .filter_map(|(index, item)| chosen.contains(&index).then_some(item))
            .collect();
    }
    let agent_reader = actor.starts_with("agent:");
    for item in &mut real {
        if item.next.is_none() {
            let command = wefton_foundation::next_command::PrintedCommand::wefton(&["inbox"])
                .flag("project", project)
                .opt_flag(
                    "actor",
                    Some(actor)
                        .filter(|actor| !actor.trim().is_empty() && *actor != "human:runner"),
                )
                .to_string();
            if agent_reader {
                item.text.push_str(&format!("\nNext: `{command}`"));
            } else {
                item.text
                    .push_str(&format!("\nNext: `{command}` / 下一步：`{command}`"));
            }
            item.next = Some(command);
        }
    }
    WaitOpen {
        shown: real,
        more_command: wefton_foundation::next_command::PrintedCommand::wefton(&["status"])
            .raw("--human")
            .to_string(),
        more,
        hash,
    }
}

/// Short FNV-1a hash of the open list, 12 hex chars: the project id,
/// then kind, id and state marker per item over the WHOLE list, not
/// just the shown cap — nothing that moves with the clock or the
/// reader, so the same list hashes the same, any new, resolved,
/// moved or hidden-beyond-the-cut item hashes anew, and no other
/// project's list hashes the same.
pub fn open_hash(items: &[QueueItem], project: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [project] {
        for byte in part.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let mut stable: Vec<_> = items.iter().collect();
    stable.sort_by(|a, b| (a.kind, &a.item_id, &a.state).cmp(&(b.kind, &b.item_id, &b.state)));
    for item in stable {
        for part in [item.kind, item.item_id.as_str(), item.state.as_str()] {
            for byte in part.bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

/// The `wait` human lines for the open list: one `open` line per item,
/// then the overflow line when items hide behind the cap.
pub fn open_text_lines(open: &WaitOpen) -> Vec<String> {
    let mut lines: Vec<String> = open
        .shown
        .iter()
        .map(|item| {
            format!(
                "open {} {} {}",
                Screen::label(Outside::read(&item.item_id)),
                Screen::label(Outside::read(&item.since)),
                item.text
            )
        })
        .collect();
    if open.more > 0 {
        lines.push(format!("and {} more: {}", open.more, open.more_command));
    }
    lines
}

/// The `status` human lines for the leader queue: `none / 無` when nothing
/// waits, otherwise one bilingual line with its next command per item.
pub(crate) fn human_status(value: &serde_json::Value) -> Vec<String> {
    let items = value
        .get("leaderQueue")
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return vec!["Leader queue / 負責人待辦: none / 無".to_string()];
    }
    let mut lines = vec![format!(
        "Leader queue / 負責人待辦: {} waiting / {} 等待中",
        items.len(),
        items.len()
    )];
    for item in &items {
        let project = item.get("project").and_then(|v| v.as_str()).unwrap_or("?");
        let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("?");
        let project = Screen::label(Outside::read(project));
        lines.push(format!("{project}: {text}"));
    }
    lines
}

#[cfg(test)]
mod open_tests {
    use super::*;

    fn item(id: &str, state: &str, since_ms: u64) -> QueueItem {
        QueueItem {
            kind: "question",
            project: "p".to_string(),
            task: Some(id.to_string()),
            text: format!("task {id} waits"),
            next: Some("wefton task show".to_string()),
            item_id: id.to_string(),
            state: state.to_string(),
            since: "-".to_string(),
            since_ms,
            more: 0,
            receipt: None,
        }
    }

    #[test]
    fn iso_round_trip() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1), "1970-01-01T00:00:00.001Z");
        assert_eq!(iso_from_ms(1_767_225_600_000), "2026-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1_767_225_661_234), "2026-01-01T00:01:01.234Z");
        for ms in [
            0,
            1,
            999,
            1_000,
            86_400_000,
            1_767_225_661_234,
            4_102_444_800_000,
        ] {
            assert_eq!(iso_ms(&iso_from_ms(ms)), Some(ms), "round trip {ms}");
        }
    }

    #[test]
    fn open_hash_moves_with_id_or_state_only() {
        let base = vec![item("a", "ASSIGNED:blocked", 10)];
        let same = vec![item("a", "ASSIGNED:blocked", 99)];
        assert_eq!(
            open_hash(&base, "p"),
            open_hash(&same, "p"),
            "time never moves the hash"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&[item("b", "ASSIGNED:blocked", 10)], "p"),
            "a new id hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&[item("a", "REPORTED:noreviewer", 10)], "p"),
            "a new state hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(
                &[item("a", "ASSIGNED:blocked", 10), item("b", "FAILED", 5)],
                "p"
            ),
            "a resolved item hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&base, "q"),
            "another project never hashes the same"
        );
        let hash = open_hash(&base, "p");
        assert_eq!(hash.len(), 12);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn wait_open_repeated_read_hashes_the_same() {
        let items = vec![
            item("taken", "notice:stall_notice", 1),
            item("kept", "ASSIGNED:blocked", 2),
            item("fresh", "FAILED", 3),
        ];
        let once = wait_open(items.clone(), "p", "human:op");
        let twice = wait_open(items, "p", "human:op");
        assert_eq!(once.hash, twice.hash, "a repeated read hashes the same");
    }

    #[test]
    fn wait_open_is_newest_first_capped_with_one_count() {
        let mut items: Vec<QueueItem> = (0..25)
            .map(|n| item(&format!("t{n:02}"), "ASSIGNED:blocked", 100 - n))
            .collect();
        items.push(QueueItem {
            more: 3,
            ..item("+", "more", 0)
        });
        let open = wait_open(items, "p", "agent:lead-1");
        assert_eq!(open.shown.len(), OPEN_CAP);
        assert_eq!(open.more, 3 + 5);
        assert_eq!(open.shown[0].item_id, "t00");
        assert_eq!(open.shown[19].item_id, "t19");
        let lines = open_text_lines(&open);
        assert_eq!(lines.len(), OPEN_CAP + 1);
        assert!(lines[0].starts_with("open t00 "), "{}", lines[0]);
        assert_eq!(lines[OPEN_CAP], "and 8 more: wefton status --human");
    }

    #[test]
    fn wait_open_gives_notices_the_inbox_command() {
        let mut notice = item("n1", "notice:stall_notice", 7);
        notice.kind = "notice";
        notice.text = "something waits".to_string();
        notice.next = None;
        let open = wait_open(vec![notice], "p", "agent:lead-1");
        assert_eq!(open.more, 0);
        let shown = &open.shown[0];
        assert_eq!(
            shown.next.as_deref(),
            Some("wefton inbox --project p --actor agent:lead-1")
        );
        assert!(
            shown
                .text
                .contains("Next: `wefton inbox --project p --actor agent:lead-1`"),
            "{}",
            shown.text
        );
    }
}

#[cfg(test)]
mod joinreads_tests {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };

    struct AgentsListFails<'a>(&'a dyn StorePort);

    fn injected() -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: "injected agents list failure".to_string(),
            details: Default::default(),
        }
    }

    impl StorePort for AgentsListFails<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.0.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == "agents" {
                return Err(injected());
            }
            self.0.list(collection, predicate)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.0.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.0.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.0.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.0
                .archive_and_prune(collection, archive, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            self.0.acquire_file_lock(lock_file, options)
        }
    }

    // An orphaned task whose free-seat scan cannot be read
    // names the failed scan plus the command to look, never "nobody
    // is free", and keeps no handover suggestion.
    #[test]
    fn joinreads_orphan_agents_unreadable_names_doctor() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "agents",
            StoredRecord {
                id: "worker-gone".into(),
                version: 1,
                fields: [
                    ("status".into(), JsonValue::String("RETIRED".into())),
                    ("projectId".into(), JsonValue::String("project_orph".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                ]
                .into(),
            },
        );
        let failing = AgentsListFails(&store);
        let row = StoredRecord {
            id: "task_orph".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("ASSIGNED".into())),
                ("assignee".into(), JsonValue::String("worker-gone".into())),
            ]
            .into(),
        };
        let item = super::orphan_item(&failing, "project_orph", &row, Some("human:lead"))
            .expect("orphaned task stays an item");
        assert!(
            item.text.contains("cannot be read"),
            "unreadable seat scan must be said: {}",
            item.text
        );
        assert!(
            !item.text.contains("hand the task over"),
            "no handover suggestion on an unreadable scan: {}",
            item.text
        );
        assert_eq!(item.next.as_deref(), Some("wefton doctor"));
    }

    // Every queue error item carries the one command to
    // look with, in text and in next, and no other next step.
    #[test]
    fn joinreads_error_item_names_doctor() {
        let item = super::error_item("project_err", "review", injected());
        assert!(item.text.contains("cannot be read"), "{}", item.text);
        assert!(
            item.text.contains("`wefton doctor`"),
            "error text names the look command: {}",
            item.text
        );
        assert_eq!(item.next.as_deref(), Some("wefton doctor"));
    }

    // Exited deliveries whose scan cannot be read are an
    // error item, never a silent empty list.
    #[test]
    fn joinreads_exited_items_unreadable_scan_is_said() {
        let store = wefton_testkit::store::FakeStore::new();
        store.inject_error(injected());
        let items = super::exited_items(&store, "project_exit", None, None);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].kind, "error");
        assert!(
            items[0].text.contains("cannot be read"),
            "unreadable scan must be said: {}",
            items[0].text
        );
    }
}

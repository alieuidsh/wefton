//! What waits for the leader about one task, read from the stored state.
//!
//! `wait`, `inbox` and `status` all read through this one function, so the
//! three cannot differ about a task: the open question or blocker, the
//! recorded verdict, exhausted verdict attempts, and a failed review run
//! each map to one statement with one next command.

use std::collections::BTreeMap;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

/// A sampled review is visible in the leader's task history only. It
/// cannot wait for delivery, promotion, rework or a verdict reminder.
pub fn delivery_task(task: &StoredRecord) -> bool {
    !task.fields.contains_key("second_look_of")
}

/// Follow the request's task instead of copying a flag into messages or runs.
pub fn delivery_message(
    store: &dyn StorePort,
    message: &StoredRecord,
) -> Result<bool, WeftonError> {
    let Some(id) = field(message, "task_id") else {
        return Ok(true);
    };
    Ok(store.get("tasks", id)?.as_ref().is_none_or(delivery_task))
}

fn text_of(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    }
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    row.fields.get(key).and_then(text_of)
}

fn non_empty<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    field(row, key).filter(|value| !value.is_empty())
}

/// The seat needed to finish an interrupted hand-over. The assignee
/// changes before the last write, so either end can still own the task.
/// A marker left behind on a closed or subsequently moved task is stale.
pub fn pending_handover_target(task: &StoredRecord) -> Option<&str> {
    if !matches!(
        field(task, "state"),
        Some("READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "VERIFIED" | "FAILED")
    ) {
        return None;
    }
    let JsonValue::Object(work) = task.fields.get("carriedWork")? else {
        return None;
    };
    let value = |key: &str| work.get(key).and_then(text_of);
    if value("state") != Some("pending") {
        return None;
    }
    let from = value("from")?;
    let to = value("to").filter(|id| !id.trim().is_empty())?;
    let owner = field(task, "assignee").unwrap_or_default();
    (owner == from || owner == to).then_some(to)
}

/// An idle seat can still be paused after failures. Suggest it for
/// replacement work only when the runner can pick it up again.
pub fn handover_candidate(seat: &StoredRecord, project: &str, role: &str) -> bool {
    field(seat, "projectId") == Some(project)
        && field(seat, "role") == Some(role)
        && field(seat, "status") == Some("IDLE")
        && !super::request::retired(seat)
        && seat.fields.get("paused") != Some(&JsonValue::Bool(true))
        && matches!(seat.fields.get("currentTurn"), None | Some(JsonValue::Null))
}

fn count_field(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

/// The stored worker question: the blocker line first, else the payload
/// after the status word on the partial report line. Every surface reads
/// through here, so all prefer the same source.
pub fn stored_blocker_text(task: &StoredRecord) -> Option<&str> {
    if let Some(JsonValue::Object(blocker)) = task.fields.get("lastBlocker")
        && let Some(text) = blocker.get("text").and_then(text_of)
    {
        return Some(text);
    }
    let summary = match task.fields.get("partialReport") {
        Some(JsonValue::Object(report)) => report.get("summary").and_then(text_of)?,
        _ => return None,
    };
    for line in summary.lines() {
        for status in ["PARTIAL BLOCKED", "PARTIAL STOPPED", "PARTIAL"] {
            if let Some((_, rest)) = line.split_once(status) {
                let payload = rest.trim_start_matches([' ', ':', ';']).trim();
                if !payload.is_empty() {
                    return Some(payload);
                }
            }
        }
    }
    Some(summary)
}

/// The partial report status word, when the task holds a partial report.
pub fn partial_status(task: &StoredRecord) -> Option<&str> {
    match task.fields.get("partialReport") {
        Some(JsonValue::Object(report)) => report.get("status").and_then(text_of),
        _ => None,
    }
}

fn park_state(task: &StoredRecord) -> Option<&str> {
    match task.fields.get("loopguard") {
        Some(JsonValue::Object(guard)) => guard.get("state").and_then(text_of),
        _ => None,
    }
}

/// The `--actor` flag for a next command, empty when the reader's context
/// carries the actor.
pub fn actor_flag(actor: Option<&str>) -> String {
    actor
        .filter(|actor| !actor.trim().is_empty() && *actor != "human:runner")
        .map_or_else(String::new, |actor| {
            let sep = if actor.starts_with('-') { "=" } else { " " };
            format!(
                " --actor{sep}{}",
                wefton_foundation::next_command::quote(actor)
            )
        })
}

/// The repository recorded for a project, if it names an absolute path.
pub fn project_repository(store: &dyn StorePort, project: &str) -> Option<std::path::PathBuf> {
    let row = store.get("projects", project).ok()??;
    let repo = std::path::PathBuf::from(field(&row, "repo")?);
    repo.is_absolute().then_some(repo)
}

/// Read the direct main tip from bounded Git output.
pub fn main_tip(stdout: &[u8]) -> Option<String> {
    let tip = std::str::from_utf8(stdout).ok()?.trim();
    (tip.len() == 40 && tip.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| tip.into())
}

/// One promotion command for every surface.
pub fn promote_words(task: &str, project: &str, actor: Option<&str>, main: &str) -> Vec<String> {
    let mut words = [
        "review",
        "promote",
        "--task",
        task,
        "--project",
        project,
        "--expect-main",
        main,
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(actor) = actor.filter(|a| !a.trim().is_empty() && *a != "human:runner") {
        words.extend(["--actor".into(), actor.into()]);
    }
    words
}

/// The actor a next command carries: empty actors and the runner's own actor
/// stay out, since the reader's context already carries them.
fn opt_actor(actor: Option<&str>) -> Option<&str> {
    actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner")
}

pub fn answer_command(project: &str, task: &str, worker: &str, actor: Option<&str>) -> String {
    let actor = opt_actor(actor);
    if worker.starts_with('-') {
        wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .flag("task", task)
            .flag("project", project)
            .opt_flag("actor", actor)
            .dash()
            .arg(worker)
            .raw("\"<answer>\"")
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .arg(worker)
            .raw("\"<answer>\"")
            .flag("task", task)
            .flag("project", project)
            .opt_flag("actor", actor)
            .to_string()
    }
}

/// The `task show` next command.
pub fn show_command(task: &str, project: &str, actor: Option<&str>) -> String {
    let actor = opt_actor(actor);
    if task.starts_with('-') {
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .flag("project", project)
            .opt_flag("actor", actor)
            .dash()
            .arg(task)
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .arg(task)
            .flag("project", project)
            .opt_flag("actor", actor)
            .to_string()
    }
}

/// Scope questions use plain words, including the worker packet's example.
pub fn too_big(question: &str) -> bool {
    let lower = question.to_ascii_lowercase();
    ["too big", "too large", "任務太大", "範圍太大"]
        .iter()
        .any(|phrase| lower.contains(phrase))
}

/// The bilingual line and next command for one blocked task: the stored
/// question with the exact answer command, or the parked fallback with
/// `task show` when no question is stored.
pub fn question_statement(
    task: &StoredRecord,
    project: &str,
    actor: Option<&str>,
) -> (String, String) {
    let id = task.id.as_str();
    let worker = non_empty(task, "assignee").unwrap_or("-");
    let command = answer_command(project, id, worker, actor);
    if let Some(question) = stored_blocker_text(task).filter(|text| !text.trim().is_empty()) {
        let label = match partial_status(task) {
            Some(status) if status != "PARTIAL" => status.to_string(),
            _ => "blocked".to_string(),
        };
        let label = Screen::label(Outside::read(label));
        let outside = Outside::read(question);
        let shortened = Screen::exceeds(&outside, usize::MAX, 1500)
            || (question.contains("... ") && question.ends_with(" more"));
        let (next, whole) = if shortened {
            let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                .arg(id)
                .flag("project", project)
                .opt_flag("actor", opt_actor(actor))
                .to_string();
            let whole = if actor.is_some_and(|actor| actor.starts_with("agent:")) {
                format!(" Full question: `{show}`.")
            } else {
                format!(" Full question: `{show}` / 用 `{show}` 查看完整問題。")
            };
            (show, whole)
        } else {
            (command.clone(), String::new())
        };
        let choice = if too_big(question) {
            let create =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "create"])
                    .flag("brief-file", "part-one.md")
                    .flag("project", project)
                    .opt_flag("actor", opt_actor(actor));
            format!(
                " Tell the same worker to continue in one piece or do only part one. Or create each part separately (for example, `{create}`) and cancel this task. / 請原工作者繼續整件任務或只做第一部分，也可分別建立任務後取消本件。"
            )
        } else {
            String::new()
        };
        let marked = Screen::words(outside, Some(Outside::read(worker)), 1500);
        let worker = Screen::label(Outside::read(worker));
        let id = Screen::label(Outside::read(id));
        let text = format!(
            "task {id} {label} by its worker {worker}. Answer with `{command}` / 任務 {id} 被工作者 {worker} 以{label}阻擋。用 `{command}` 回答。{whole}{choice}\n{marked}"
        );
        return (text, next);
    }
    let (parked, parked_zh) = match park_state(task) {
        Some("stalled") => ("stalled", "已停滯"),
        Some("hop_exhausted") => ("turn budget spent", "回合預算已用完"),
        _ => ("blocked", "被阻擋"),
    };
    let show = show_command(id, project, actor);
    let id = Screen::label(Outside::read(id));
    let text = format!(
        "Next: `{show}` for task {id} parked ({parked}), no question stored / 下一步：`{show}`，任務 {id} 已暫停（{parked_zh}），沒有存下的問題"
    );
    (text, show)
}

/// One task's review situation, read from the stored state: the recorded
/// verdict wins, then an exhausted review set, then exhausted verdict
/// attempts, then a failed review run, else the wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewWait {
    RepairConfirmation {
        reviewer: String,
        leader_reason: Option<String>,
    },
    /// Reported, no reviewer assigned yet.
    NoReviewer,
    /// A reported join requires its own review before promotion.
    JoinReviewPending,
    /// The policy delivered this report without opening a review.
    DeliveredUnreviewed(crate::messages::ReviewSkip),
    /// Reviewer assigned, verdict still due.
    Awaiting { reviewer: String, request: String },
    /// A review turn is queued or running: not the leader's to do.
    InProgress {
        reviewer: String,
        since: Option<String>,
    },
    /// No runner can take the request, or its claimed turn has gone away.
    NotRunning {
        reviewer: String,
        runner_alive: bool,
    },
    /// The assigned review ended without a verdict and nothing of it is
    /// still open: a fresh review is needed, not a verify of nothing.
    Stalled { reviewer: String, request: String },
    /// The review state could not be fully read (a bounded scan hit its
    /// limit), so nobody knows whether the review still runs or ended
    /// without a verdict. Shown as unknown, never as a verify that may
    /// answer nothing.
    ReviewUncertain { reviewer: String, request: String },
    /// A verdict is recorded.
    Verdict {
        reviewer: String,
        verdict: String,
        worker: String,
    },
    /// Two turns ended without a verdict; the leader records it.
    NoVerdict {
        reviewer: String,
        request: String,
        question_cause: bool,
    },
    /// No eligible reviewer is left; the leader assigns another.
    VendorExhausted,
    Interrupted {
        request: String,
        sentence: String,
        next: String,
    },
    /// The review run failed with no verdict; the leader inspects it.
    RunFailed {
        reviewer: String,
        request: String,
        run: String,
        sentence: String,
    },
}

/// Read one reported task's review situation from the stored state.
pub fn review_situation(
    store: &dyn StorePort,
    task: &StoredRecord,
) -> Result<ReviewWait, WeftonError> {
    review_situation_inner(store, task, None)
}

/// Read one reported task's review situation with the screen's shared
/// review-state tables instead of reading per task. The one situation
/// function stays [`review_situation_inner`]; this entry only feeds it
/// the tables the queue screen read once.
pub fn review_situation_indexed(
    store: &dyn StorePort,
    task: &StoredRecord,
    tables: &ReviewStateTables,
) -> Result<ReviewWait, WeftonError> {
    if tables.read_error.is_some() {
        // One bad batched row poisons only its own item: fall back to
        // this task's own reads, exactly like the single path. An item
        // whose own read fails still errors; the others read as always.
        return review_situation_inner(store, task, None);
    }
    review_situation_inner(store, task, Some(tables))
}

/// One function says what state a review is in; the optional tables only
/// change where the answers come from, never the states.
fn review_situation_inner(
    store: &dyn StorePort,
    task: &StoredRecord,
    tables: Option<&ReviewStateTables>,
) -> Result<ReviewWait, WeftonError> {
    let assigned = non_empty(task, "reviewerAgentId");
    if let Some(wait) = repair_wait(task) {
        return Ok(wait);
    }
    if let Some(JsonValue::Object(restack)) = task.fields.get("restack")
        && matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join")
        && matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "reported")
        && restack
            .get("joinTip")
            .is_some_and(|tip| Some(tip) == task.fields.get("tip"))
    {
        return Ok(ReviewWait::JoinReviewPending);
    }
    if let Some(reason) = crate::messages::delivered_without_review(&task.fields) {
        // A skip receipt may outlive a manually assigned FAIL. Promote still
        // requires a passing review; a failure of an older tip needs a fresh
        // review of this report, not a rework of that older tip.
        if let Some(review) = current_review_with(store, task, tables)?
            && field(&review, "verdict") == Some("FAIL")
        {
            if non_empty(&review, "reviewedOid") != non_empty(task, "tip")
                || non_empty(task, "tip").is_none()
            {
                return Ok(ReviewWait::NoReviewer);
            }
            return Ok(ReviewWait::Verdict {
                reviewer: field(&review, "reviewerAgentId")
                    .or(assigned)
                    .unwrap_or("-")
                    .into(),
                verdict: "FAIL".into(),
                worker: non_empty(task, "assignee").unwrap_or("").into(),
            });
        }
        return Ok(ReviewWait::DeliveredUnreviewed(reason));
    }
    if let Some(review) = current_review_with(store, task, tables)?
        && let Some(verdict) = field(&review, "verdict")
    {
        // A re-report clears the assigned seat but can still point at
        // the request whose FAIL prompted the previous round of work.
        if assigned.is_none()
            && verdict == "FAIL"
            && count_field(&review, "reportRevision").unwrap_or(1)
                < count_field(task, "reportRevision").unwrap_or(1)
        {
            return Ok(ReviewWait::NoReviewer);
        }
        return Ok(ReviewWait::Verdict {
            reviewer: field(&review, "reviewerAgentId")
                .or(assigned)
                .unwrap_or("-")
                .into(),
            verdict: verdict.into(),
            worker: non_empty(task, "assignee").unwrap_or("").into(),
        });
    }
    let Some(reviewer) = assigned else {
        return Ok(ReviewWait::NoReviewer);
    };
    let request = field(task, "reviewRequestMessageId").unwrap_or("");
    // An exhausted review set wants another reviewer, not a record.
    if review_set_exhausted(task) {
        return Ok(ReviewWait::VendorExhausted);
    }
    // Exhausted verdict attempts want a record, not another verify.
    if !request.is_empty() {
        let attempts = match tables {
            Some(tables) => verdict_attempts_indexed(tables, request),
            None => verdict_attempts(store, request)?,
        };
        if let Some((misses, question_cause)) = attempts
            && misses >= 2
        {
            return Ok(ReviewWait::NoVerdict {
                reviewer: reviewer.to_string(),
                request: request.to_string(),
                question_cause,
            });
        }
    }
    // A historic failed run is not a reason to replace an active retry.
    // A failed review run with no verdict wants an inspection. Unreadable
    // runs are unknown, never a verify that may answer nothing.
    if !request.is_empty() {
        let row = crate::request::load(store, request)?;
        if let Some(row) = &row
            && !row.terminal()
        {
            // An audit or a close has no live runner observation. Leave the
            // current wait to the queue, and only state a definitive stop.
            // A live retry outranks a historic failure: the queue refines
            // this wait with the runner observation.
            if row.stop.is_none() {
                return Ok(ReviewWait::Awaiting {
                    reviewer: reviewer.into(),
                    request: request.into(),
                });
            }
            return Ok(ReviewWait::Interrupted {
                request: request.into(),
                sentence: crate::request::describe(store, row, None)?,
                next: wefton_contracts::request::next_command(row).unwrap_or_default(),
            });
        }
        let failed = match tables {
            Some(tables) => match tables.failed_run(request) {
                None => {
                    return Ok(ReviewWait::ReviewUncertain {
                        reviewer: reviewer.to_string(),
                        request: request.to_string(),
                    });
                }
                Some(run) => run.map(str::to_string),
            },
            None => failed_review_run(store, request)?,
        };
        if let Some(run) = failed {
            let delivery = store.get("messages", request)?;
            let legacy = delivery.as_ref().and_then(crate::request::legacy);
            let sentence = match row.or(legacy) {
                Some(row) => crate::request::describe(store, &row, None)?,
                None => "the attempt ended".into(),
            };
            return Ok(ReviewWait::RunFailed {
                reviewer: reviewer.into(),
                request: request.into(),
                run,
                sentence,
            });
        }
        // A consumed review round with nothing still open wants a fresh
        // review, not a verify of a verdict that never comes. An unreadable
        // mail scan is unknown, never a verify that may answer nothing.
        match review_stalled(store, &task.id, reviewer, request, tables) {
            Some(true) => {
                return Ok(ReviewWait::Stalled {
                    reviewer: reviewer.to_string(),
                    request: request.to_string(),
                });
            }
            Some(false) => {}
            None => {
                return Ok(ReviewWait::ReviewUncertain {
                    reviewer: reviewer.to_string(),
                    request: request.to_string(),
                });
            }
        }
    }
    Ok(ReviewWait::Awaiting {
        reviewer: reviewer.to_string(),
        request: request.to_string(),
    })
}

/// One bounded read of the review mail behind a whole queue screen: the
/// leader's `inbox`, `status` and `wait` read the messages once into
/// this table, and every reported item looks its answer up here instead
/// of scanning the collections per task (live 12-28: that multiplied a
/// full scan by the number of reported tasks). `pairs` holds
/// (task, reviewer) for every REPORTED row with a reviewer; messages
/// match by pair, settled replies match by reviewer alone so check
/// evidence stays covered whatever request id a review row names. When
/// a scan hits its bound or fails, the table is incomplete and every
/// mail answer is unknown — the screen says so instead of silently
/// claiming the review still progresses.
pub struct ReviewMailIndex {
    /// (task, reviewer) to whether the reviewer still holds mail for the
    /// task that no turn has settled. Every requested pair is present.
    open: BTreeMap<(String, String), bool>,
    /// (agent, message) to its settled reply rows, for check evidence.
    settled: BTreeMap<(String, String), Vec<StoredRecord>>,
    /// False when a scan hit its bound or failed: all answers unknown.
    complete: bool,
}

impl ReviewMailIndex {
    /// Read the review mail for one screen, bounded: at most
    /// `MAIL_SCAN_ROWS` rows scanned and kept per collection.
    pub fn collect(store: &dyn StorePort, pairs: &[(&str, &str)]) -> Self {
        const MAIL_SCAN_ROWS: usize = 20_000;
        use wefton_state_ports::store::Bounded;
        let incomplete = Self {
            open: BTreeMap::new(),
            settled: BTreeMap::new(),
            complete: false,
        };
        if pairs.is_empty() {
            return Self {
                complete: true,
                ..incomplete
            };
        }
        let wanted: std::collections::BTreeSet<(&str, &str)> = pairs.iter().copied().collect();
        let reviewers: std::collections::BTreeSet<&str> =
            pairs.iter().map(|(_, reviewer)| *reviewer).collect();
        let Bounded::Complete(mail) = store
            .list_bounded(
                "messages",
                &|row| {
                    wanted.contains(&(
                        field(row, "task_id").unwrap_or_default(),
                        field(row, "to").unwrap_or_default(),
                    ))
                },
                MAIL_SCAN_ROWS,
                MAIL_SCAN_ROWS,
            )
            .unwrap_or(Bounded::Exceeded {
                matches_seen: 0,
                scanned: 0,
            })
        else {
            return incomplete;
        };
        let Bounded::Complete(replies) = store
            .list_bounded(
                "settled-replies",
                &|row| field(row, "agent_id").is_some_and(|agent| reviewers.contains(agent)),
                MAIL_SCAN_ROWS,
                MAIL_SCAN_ROWS,
            )
            .unwrap_or(Bounded::Exceeded {
                matches_seen: 0,
                scanned: 0,
            })
        else {
            return incomplete;
        };
        let mut settled: BTreeMap<(String, String), Vec<StoredRecord>> = BTreeMap::new();
        for row in replies {
            let (Some(agent), Some(message)) = (field(&row, "agent_id"), field(&row, "message_id"))
            else {
                continue;
            };
            settled
                .entry((agent.to_string(), message.to_string()))
                .or_default()
                .push(row);
        }
        let mut open = BTreeMap::new();
        for (task, reviewer) in &wanted {
            let has_open = mail.iter().any(|row| {
                field(row, "task_id") == Some(*task)
                    && field(row, "to") == Some(*reviewer)
                    && !settled.contains_key(&((*reviewer).to_string(), row.id.clone()))
            });
            open.insert(((*task).to_string(), (*reviewer).to_string()), has_open);
        }
        Self {
            open,
            settled,
            complete: true,
        }
    }

    /// Whether both scans finished inside their bounds.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Whether the reviewer still holds unsettled mail for the task:
    /// `None` when the table is incomplete or the pair was never asked
    /// for, which the caller surfaces as unknown, never as progress.
    fn open_mail(&self, task: &str, reviewer: &str) -> Option<bool> {
        if !self.complete {
            return None;
        }
        self.open
            .get(&(task.to_string(), reviewer.to_string()))
            .copied()
    }

    /// The settled reply rows one reviewer filed for one message: empty
    /// when the table is incomplete, like an exceeded scan reads nothing.
    fn settled_for(&self, reviewer: &str, message: &str) -> &[StoredRecord] {
        if !self.complete {
            return &[];
        }
        self.settled
            .get(&(reviewer.to_string(), message.to_string()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Everything one queue screen reads about reported reviews, once:
/// the review-mail table plus the keyed rows and run facts every item
/// looks up, so a screen costs a handful of reads however many tasks
/// report (live 12-29: eight store reads per item at ~500us each).
/// Built from the REPORTED rows; keyed rows come from exact id batches,
/// runs from two bounded scans. Absent rows read exactly like the single
/// path's missing rows; an unreadable mail or runs scan makes every
/// situation unknown, never silently progressing.
pub struct ReviewStateTables {
    mail: ReviewMailIndex,
    /// Review rows by record id: derived request ids plus selected-pass ids.
    reviews: BTreeMap<String, StoredRecord>,
    /// Verdict-attempt rows by request id.
    attempts: BTreeMap<String, StoredRecord>,
    /// Request message rows by message id.
    requests: BTreeMap<String, StoredRecord>,
    /// Failed review runs by request id.
    failed_runs: BTreeMap<String, String>,
    /// False when a runs scan hit its bound: run answers unknown.
    runs_complete: bool,
    /// The first batched-read error, if any: a row the screen cannot
    /// read must surface like the single read's error, never as absent.
    read_error: Option<WeftonError>,
}

impl ReviewStateTables {
    /// Read one screen's review state, bounded: the mail table plus one
    /// keyed batch per collection plus two bounded run scans. Empty
    /// tasks read nothing. A failed keyed batch reads no rows, exactly
    /// like the single path's failed read.
    pub fn collect(store: &dyn StorePort, tasks: &[&StoredRecord]) -> Self {
        let mut tables = Self {
            mail: ReviewMailIndex::collect(store, &[]),
            reviews: BTreeMap::new(),
            attempts: BTreeMap::new(),
            requests: BTreeMap::new(),
            failed_runs: BTreeMap::new(),
            runs_complete: true,
            read_error: None,
        };
        if tasks.is_empty() {
            return tables;
        }
        let mut pairs = Vec::new();
        let mut derived: Vec<String> = Vec::new();
        let mut review_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut request_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for task in tasks {
            if let Some(reviewer) = non_empty(task, "reviewerAgentId") {
                pairs.push((task.id.as_str(), reviewer));
            }
            if let Some(request) = non_empty(task, "reviewRequestMessageId") {
                request_ids.insert(request);
                derived.push(derived_review_id(request));
            }
            if let Some(pass) = crate::review_freshness::selected_pass(&task.fields)
                && let Some(id) = pass.get("id").and_then(text_of)
            {
                review_ids.insert(id);
            }
        }
        review_ids.extend(derived.iter().map(String::as_str));
        tables.mail = ReviewMailIndex::collect(store, &pairs);
        match store.list_ids("review-records", &review_ids) {
            Ok(rows) => {
                tables.reviews = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
            }
            Err(error) => {
                tables.read_error.get_or_insert(error);
            }
        }
        match store.list_ids("verdict-attempts", &request_ids) {
            Ok(rows) => {
                tables.attempts = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
            }
            Err(error) => {
                tables.read_error.get_or_insert(error);
            }
        }
        match store.list_ids("messages", &request_ids) {
            Ok(rows) => {
                tables.requests = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
            }
            Err(error) => {
                tables.read_error.get_or_insert(error);
            }
        }
        tables.collect_runs(store, &request_ids);
        tables
    }

    /// Whether the mail and runs scans both finished inside their bounds.
    pub fn complete(&self) -> bool {
        self.mail.complete() && self.runs_complete
    }

    /// Whether the reviewer still holds unsettled mail for the task:
    /// `None` when the table is incomplete or the pair was never asked
    /// for, which the caller surfaces as unknown, never as progress.
    fn open_mail(&self, task: &str, reviewer: &str) -> Option<bool> {
        self.mail.open_mail(task, reviewer)
    }

    /// The settled reply rows one reviewer filed for one message: empty
    /// when the table is incomplete, like an exceeded scan reads nothing.
    fn settled_for(&self, reviewer: &str, message: &str) -> &[StoredRecord] {
        self.mail.settled_for(reviewer, message)
    }

    fn review_row(&self, id: &str) -> Option<&StoredRecord> {
        self.reviews.get(id)
    }

    fn attempt_row(&self, request: &str) -> Option<&StoredRecord> {
        self.attempts.get(request)
    }

    pub fn request_row(&self, request: &str) -> Option<&StoredRecord> {
        self.requests.get(request)
    }

    fn failed_run(&self, request: &str) -> Option<Option<&str>> {
        if !self.runs_complete {
            return None;
        }
        Some(self.failed_runs.get(request).map(String::as_str))
    }

    /// The failed review run per request, from two bounded scans: the
    /// runs answering a reported request, then the host records of those
    /// runs. Same scan order as the single path's list, so the same run
    /// is named. A scan past its bound fails the whole table: a failed
    /// run the screen cannot see must not read as a clean wait.
    fn collect_runs(&mut self, store: &dyn StorePort, requests: &std::collections::HashSet<&str>) {
        use wefton_state_ports::store::Bounded;
        const RUN_SCAN_ROWS: usize = 20_000;
        if requests.is_empty() {
            return;
        }
        let Bounded::Complete(runs) = store
            .list_bounded(
                "runs",
                &|row| {
                    row.fields
                        .get("requestMessageId")
                        .and_then(text_of)
                        .is_some_and(|id| requests.contains(id))
                },
                RUN_SCAN_ROWS,
                RUN_SCAN_ROWS,
            )
            .unwrap_or(Bounded::Exceeded {
                matches_seen: 0,
                scanned: 0,
            })
        else {
            self.runs_complete = false;
            return;
        };
        let mut by_request: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut run_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for row in &runs {
            let (Some(request), Some(run_id)) = (
                row.fields.get("requestMessageId").and_then(text_of),
                row.fields.get("runId").and_then(text_of),
            ) else {
                continue;
            };
            by_request.entry(request).or_default().push(run_id);
            run_ids.insert(run_id);
        }
        if run_ids.is_empty() {
            return;
        }
        let Bounded::Complete(records) = store
            .list_bounded(
                "host-run-records",
                &|row| {
                    row.fields
                        .get("runId")
                        .and_then(text_of)
                        .is_some_and(|id| run_ids.contains(id))
                },
                RUN_SCAN_ROWS,
                RUN_SCAN_ROWS,
            )
            .unwrap_or(Bounded::Exceeded {
                matches_seen: 0,
                scanned: 0,
            })
        else {
            self.runs_complete = false;
            return;
        };
        let mut by_run: BTreeMap<&str, Vec<&StoredRecord>> = BTreeMap::new();
        for row in &records {
            if let Some(run) = row.fields.get("runId").and_then(text_of) {
                by_run.entry(run).or_default().push(row);
            }
        }
        for (request, ids) in &by_request {
            for run_id in ids {
                let failed = by_run
                    .get(run_id)
                    .is_some_and(|rows| run_failed_from_rows(rows.iter().copied()));
                if failed {
                    self.failed_runs
                        .insert((*request).to_string(), (*run_id).to_string());
                    break;
                }
            }
        }
    }
}

/// Whether the assigned review round is over without a verdict: its
/// request is consumed (or gone, which no pickup will ever serve) and
/// the reviewer holds no open message for this task — no re-ask is
/// queued and no turn is running. A queued request, a queued re-ask,
/// or a running turn is still progressing. `None` when the mail cannot
/// be fully read: unknown, never silently progressing.
fn review_stalled(
    store: &dyn StorePort,
    task: &str,
    reviewer: &str,
    request: &str,
    tables: Option<&ReviewStateTables>,
) -> Option<bool> {
    let pending = match tables {
        Some(tables) => tables
            .request_row(request)
            .is_none_or(|row| field(row, "delivery_state") == Some("QUEUED")),
        None => {
            // A request row that cannot be read is unknown, never
            // pending: pending would read as still progressing.
            let row = match store.get("messages", request) {
                Ok(row) => row,
                Err(_) => return None,
            };
            row.is_none_or(|row| field(&row, "delivery_state") == Some("QUEUED"))
        }
    };
    if pending {
        // No request row, or one still queued: the round never went out, so
        // it is pending, not a consumed round with nothing still open.
        return Some(false);
    }
    match tables {
        Some(tables) => tables.open_mail(task, reviewer).map(|open| !open),
        None => reviewer_has_open_message(store, task, reviewer).map(|open| !open),
    }
}

/// Whether the reviewer still holds mail for this task that no turn
/// has settled: the request on its way, a re-ask queued, or a turn
/// running. `None` when the scans hit their limit or fail.
fn reviewer_has_open_message(store: &dyn StorePort, task: &str, reviewer: &str) -> Option<bool> {
    use wefton_state_ports::store::Bounded;
    const MATCHES: usize = 128;
    const SCANNED: usize = 20_000;
    let Bounded::Complete(mail) = store
        .list_bounded(
            "messages",
            &|row| field(row, "to") == Some(reviewer) && field(row, "task_id") == Some(task),
            MATCHES,
            SCANNED,
        )
        .ok()?
    else {
        return None;
    };
    if mail.is_empty() {
        return Some(false);
    }
    let message_ids: std::collections::BTreeSet<&str> =
        mail.iter().map(|row| row.id.as_str()).collect();
    let Bounded::Complete(settled) = store
        .list_bounded(
            "settled-replies",
            &|row| {
                field(row, "agent_id") == Some(reviewer)
                    && field(row, "message_id").is_some_and(|id| message_ids.contains(id))
            },
            MATCHES,
            SCANNED,
        )
        .ok()?
    else {
        return None;
    };
    let answered: std::collections::BTreeSet<&str> = settled
        .iter()
        .filter_map(|row| field(row, "message_id"))
        .collect();
    Some(mail.iter().any(|row| !answered.contains(row.id.as_str())))
}

pub fn repair_wait(task: &StoredRecord) -> Option<ReviewWait> {
    use crate::review_freshness::{REPAIR_LEADER, repair_confirmation_pending};
    repair_confirmation_pending(&task.fields).then(|| ReviewWait::RepairConfirmation {
        reviewer: non_empty(task, "reviewerAgentId").unwrap_or("-").into(),
        leader_reason: field(task, REPAIR_LEADER).map(str::to_owned),
    })
}

pub fn repair_leader_statement(
    task: &str,
    project: &str,
    reviewer: &str,
    reason: &str,
    actor: Option<&str>,
) -> (String, String) {
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&["review", "record"])
        .flag("task", task)
        .flag("project", project)
        .flag("reviewer", reviewer)
        .flag("verdict", "PASS")
        .flag("summary", "CONFIRM")
        .opt_flag("actor", opt_actor(actor))
        .to_string();
    let reject = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
        .arg(task)
        .flag("project", project)
        .flag("reason", "Repair needs rework")
        .opt_flag("actor", opt_actor(actor))
        .to_string();
    let mut screen = Screen::default();
    let task = Screen::label(Outside::read(task));
    screen.ours(format!("Task {task} needs the leader's confirmation of the reviewer's repair. / 任務 {task} 的審查修補需要負責人確認。"));
    screen.outside(
        Outside::read(reason),
        Some(Outside::read(reviewer)),
        usize::MAX,
    );
    screen.ours(format!(
        "Confirm with `{command}`, or return it for rework with `{reject}` and give your reason. The dispatcher receives it by default. Add `--to <seat>` to name a seat or `--base before-repair` to start from the commit before the repair. / 請用 `{command}` 確認，或用 `{reject}` 退回重工並說明原因。預設交給派發者。可加上 `--to <seat>` 指定席位，或用 `--base before-repair` 從修補前的提交開始。"
    ));
    let text = screen.render();
    (text, command)
}

/// What remains after review passes or policy permits delivery. Only work
/// needs a check against main. An answer can name the unchanged base as its
/// tip, and a missing tip alone does not prove that the worker filed an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryStep {
    CloseAnswer,
    AnswerSaved,
    PromoteWork,
}

pub fn delivery_step(task: &StoredRecord) -> DeliveryStep {
    if task.fields.get("answerNoChange") != Some(&JsonValue::Bool(true)) {
        DeliveryStep::PromoteWork
    } else if field(task, "state") == Some("DONE") {
        DeliveryStep::AnswerSaved
    } else {
        DeliveryStep::CloseAnswer
    }
}

/// The leader queue and the automatic notice use the same action.
/// Without a known step the action is the assignment itself: it
/// recomputes the current choice and tells the leader the next viable
/// move, where a seat listing on an empty roster leads nowhere.
pub fn unassigned_statement(
    task: &str,
    project: &str,
    actor: Option<&str>,
    step: Option<&crate::review::ReviewStep>,
    task_row: Option<&StoredRecord>,
) -> (String, Option<String>) {
    use crate::review::ReviewStep;
    use wefton_foundation::next_command::PrintedCommand;
    let actor = opt_actor(actor);
    // The answer marker survives the advice, as on every other
    // reported line: closing needs --answered, not a promotion.
    let close_answer = task_row.is_some_and(|row| delivery_step(row) == DeliveryStep::CloseAnswer);
    let mark = |text: String| {
        if close_answer {
            format!("answer, no change. {text}")
        } else {
            text
        }
    };
    let command = match step {
        Some(ReviewStep::Open { vendor, runtime, model }) => {
            let command = wefton_contracts::review_choice::reviewer_seat_command_for_model(
                project,
                actor.unwrap_or("human:<you>"),
                runtime, model.as_deref(),
            );
            return (
                mark(format!("task {task} REPORTED, waiting for review. {vendor} can review but has no reviewer seat. Review starts by itself when the seat opens. Make one: `{command}` / {task} 已回報，正在等待 {vendor} 的審查席位。建立席位後會自動開始。建立席位： `{command}`")),
                Some(command),
            );
        }
        Some(ReviewStep::Assign) | None => {
            PrintedCommand::wefton(&["review", "assign"]).flag("task", task)
        }
        Some(ReviewStep::Wait) => PrintedCommand::wefton(&["wait"]),
    }
    .flag("project", project)
    .opt_flag("actor", actor)
    .to_string();
    (
        mark(format!(
            "task {task} REPORTED, awaiting review, no reviewer assigned. Next: `{command}` / 任務 {task} 已回報，等待審查，尚未指派審查者。下一步：`{command}`"
        )),
        Some(command),
    )
}

/// A bilingual line and its bare command. A wait event can outlive the
/// task or arrive after automatic delivery has already saved the answer.
pub fn review_statement(
    situation: &ReviewWait,
    task_id: &str,
    task: Option<&StoredRecord>,
    project: &str,
    actor: Option<&str>,
    main: &dyn Fn() -> Option<String>,
) -> (String, Option<String>) {
    let step = task.map(delivery_step).unwrap_or(DeliveryStep::PromoteWork);
    if step == DeliveryStep::AnswerSaved {
        let verdict = match situation {
            ReviewWait::Verdict { verdict, .. } => format!(" ({verdict})"),
            _ => String::new(),
        };
        return (
            format!(
                "task {task_id} DONE{verdict}, answer saved / 任務 {task_id} 已完成{verdict}，已儲存回答"
            ),
            None,
        );
    }
    let actor = opt_actor(actor);
    let delivery_command = || {
        use wefton_foundation::next_command::{PrintedCommand, command};
        if step == DeliveryStep::CloseAnswer {
            let close = PrintedCommand::wefton(&["task", "close"]);
            let cmd = if task_id.starts_with('-') {
                close
                    .flag("project", project)
                    .opt_flag("actor", actor)
                    .dash()
                    .arg(task_id)
            } else {
                close
                    .arg(task_id)
                    .flag("project", project)
                    .opt_flag("actor", actor)
            };
            Some(cmd.to_string())
        } else {
            main().map(|oid| command(&promote_words(task_id, project, actor, &oid)))
        }
    };
    let (text, command) = match situation {
        ReviewWait::RepairConfirmation {
            reviewer,
            leader_reason: Some(reason),
        } => repair_leader_statement(task_id, project, reviewer, reason, actor),
        ReviewWait::RepairConfirmation {
            leader_reason: None,
            ..
        } => {
            let command = show_command(task_id, project, actor);
            (
                format!(
                    "Task {task_id} awaits confirmation of the reviewer's repair. / 任務 {task_id} 正等待確認審查者的修補。"
                ),
                command,
            )
        }
        ReviewWait::NoReviewer => {
            // The event is historical. The live open queue carries the action.
            if task.is_some_and(|row| {
                row.fields
                    .contains_key(wefton_contracts::review_wait::SEAT_WAIT)
            }) {
                return (
                    format!(
                        "task {task_id} REPORTED, awaiting review, no reviewer assigned / 任務 {task_id} 已回報，等待審查，尚未指派審查者"
                    ),
                    None,
                );
            }
            return unassigned_statement(task_id, project, actor, None, task);
        }
        ReviewWait::JoinReviewPending => {
            let command = wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
                .flag("project", project)
                .opt_flag("actor", actor)
                .to_string();
            let text = format!(
                "task {task_id} awaits join review. Next: `{command}` / 任務 {task_id} 正等待合併審查。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::DeliveredUnreviewed(reason) => {
            use crate::messages::ReviewSkip;
            let command =
                delivery_command().unwrap_or_else(|| show_command(task_id, project, actor));
            let why = reason.reason();
            let why_zh = match reason {
                ReviewSkip::T0 => "T0",
                ReviewSkip::NotSampled => "未列入 T1 抽查",
                ReviewSkip::Off => "審查模式已關閉",
                ReviewSkip::T3Only => "審查模式僅限 T3",
            };
            let text = format!(
                "task {task_id} delivered, not reviewed: {why}. Next: `{command}` / 任務 {task_id} 已交付，未審查：{why_zh}。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::InProgress { reviewer, since } => {
            let command = wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
                .flag("project", project)
                .opt_flag("actor", actor)
                .to_string();
            let since_en = since
                .as_deref()
                .map_or_else(String::new, |at| format!(" since {at}"));
            let since_zh = since
                .as_deref()
                .map_or_else(String::new, |at| format!("，自 {at} 起"));
            let text = format!(
                "task {task_id} REPORTED, review by {reviewer} in progress{since_en}. Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer} 審查中{since_zh}。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::NotRunning {
            reviewer,
            runner_alive,
        } => {
            let (verb, why, zh) = if *runner_alive {
                (
                    "status",
                    "the review turn is not running",
                    "審查回合沒有執行",
                )
            } else {
                (
                    if cfg!(windows) { "run --once" } else { "start" },
                    "no runner is running to run it",
                    "沒有執行中的 runner 可以執行審查",
                )
            };
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["runner", verb])
                    .flag("project", project)
                    .opt_flag("actor", actor)
                    .to_string();
            let text = format!(
                "task {task_id} REPORTED, review assigned to {reviewer}, but {why}. Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer}，但{zh}。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::Awaiting { reviewer, .. } => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "verify"])
                    .flag("task", task_id)
                    .flag("project", project)
                    .opt_flag("actor", actor)
                    .to_string();
            let text = format!(
                "task {task_id} REPORTED, review assigned to {reviewer}, no verdict yet. Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer} 尚未給出 verdict。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::Verdict {
            reviewer,
            verdict,
            worker,
        } => match verdict.as_str() {
            "PASS" => {
                let command = delivery_command().unwrap_or_else(|| {
                    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "verify"])
                        .flag("task", task_id)
                        .flag("project", project)
                        .opt_flag("actor", actor)
                        .to_string()
                });
                let text = format!(
                    "task {task_id} REPORTED, review PASS by {reviewer}. Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer} 通過。下一步：`{command}`"
                );
                (text, command)
            }
            "FAIL" if !worker.is_empty() => {
                // A REPORTED task refuses `message send` ("already
                // REPORTED; use task hand-over"), so the fix note goes
                // nowhere: the next step reopens the task to its worker
                // instead, and the note travels with the new turn.
                let command =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "hand-over"])
                        .arg(task_id)
                        .flag("agent", worker)
                        .flag("project", project)
                        .opt_flag("actor", actor)
                        .to_string();
                let text = format!(
                    "task {task_id} REPORTED, review FAIL by {reviewer}. Next: `{command}` to reopen it for {worker} / 任務 {task_id} 已回報，審查者 {reviewer} 未通過。下一步：`{command}`，將任務重開給 {worker}"
                );
                (text, command)
            }
            _ => {
                let command =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "verify"])
                        .flag("task", task_id)
                        .flag("project", project)
                        .opt_flag("actor", actor)
                        .to_string();
                let text = if verdict == "FAIL" {
                    format!(
                        "task {task_id} REPORTED, review FAIL by {reviewer}. Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer} 未通過。下一步：`{command}`"
                    )
                } else {
                    format!(
                        "task {task_id} REPORTED, review by {reviewer} recorded ({verdict}). Next: `{command}` / 任務 {task_id} 已回報，審查者 {reviewer} 已記錄（{verdict}）。下一步：`{command}`"
                    )
                };
                (text, command)
            }
        },
        ReviewWait::NoVerdict {
            reviewer,
            request: _,
            question_cause,
        } => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .arg(task_id)
                    .flag("project", project)
                    .opt_flag("actor", actor)
                    .to_string();
            let waive = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
                .arg(task_id)
                .raw("--force")
                .flag("waive-review", "<reason>")
                .flag("project", project)
                .opt_flag("actor", actor)
                .to_string();
            let (cause, cause_zh) = if *question_cause {
                (
                    " (a question turn stayed without one)",
                    "（曾提問但無 verdict）",
                )
            } else {
                ("", "")
            };
            let text = format!(
                "task {task_id} REPORTED, reviewer {reviewer} gave no verdict after two turns{cause}. Next: `{command}` for another reviewer, or close with `{waive}` / 任務 {task_id} 已回報，審查者 {reviewer} 兩輪未給 verdict{cause_zh}。下一步：用 `{command}` 指派另一位審查者，或用 `{waive}` 結案"
            );
            (text, command)
        }
        ReviewWait::VendorExhausted => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task_id)
                    .flag("project", project)
                    .flag("reviewer", "<agent>")
                    .opt_flag("actor", actor)
                    .to_string();
            let text = format!(
                "task {task_id} REPORTED, no eligible reviewer left. Next: `{command}` / 任務 {task_id} 已回報，已無可用審查者。下一步：`{command}`"
            );
            (text, command)
        }
        ReviewWait::Stalled { reviewer, .. } => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task_id)
                    .flag("project", project)
                    .opt_flag("actor", actor)
                    .to_string();
            let text = format!(
                "task {task_id} REPORTED, reviewer {reviewer}'s review ended without a verdict. Next: `{command}` for a fresh review / 任務 {task_id} 已回報，審查者 {reviewer} 的審查已結束但未給出 verdict。下一步：`{command}`，重新指派審查"
            );
            (text, command)
        }
        ReviewWait::ReviewUncertain { reviewer, .. } => {
            let command = show_command(task_id, project, actor);
            let text = format!(
                "task {task_id} REPORTED, reviewer {reviewer}'s review state could not be fully checked, so it is unknown whether the review still runs. Next: `{command}` to look / 任務 {task_id} 已回報，審查者 {reviewer} 的審查狀態無法完整檢查，無法判斷審查是否仍在進行。下一步：`{command}` 查看"
            );
            (text, command)
        }
        ReviewWait::Interrupted {
            request,
            sentence,
            next,
        } => (
            format!("task {task_id} review request {request}: {sentence}"),
            next.clone(),
        ),
        ReviewWait::RunFailed {
            reviewer,
            run,
            sentence,
            ..
        } => {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task_id)
                    .flag("project", project)
                    .flag("reviewer", reviewer)
                    .opt_flag("actor", actor)
                    .to_string();
            let text = format!(
                "task {task_id} REPORTED, review run {run} failed ({reviewer}), no verdict yet, {sentence}. Restart review: `{command}`"
            );
            (text, command)
        }
    };
    let text = if step == DeliveryStep::CloseAnswer {
        format!("answer, no change. {text}")
    } else {
        text
    };
    (text, Some(command))
}

/// The current request's verdict, or the selected PASS recorded on the task.
pub fn current_review(
    store: &dyn StorePort,
    task: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    current_review_with(store, task, None)
}

/// The queue screen's entry: the same current review from the shared
/// tables instead of a read per task.
pub fn current_review_indexed(
    tables: &ReviewStateTables,
    task: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    current_review_fetch(task, &|id| Ok(tables.review_row(id).cloned()))
}

/// The current review from either row source: one logic, two feeds.
fn current_review_with(
    store: &dyn StorePort,
    task: &StoredRecord,
    tables: Option<&ReviewStateTables>,
) -> Result<Option<StoredRecord>, WeftonError> {
    match tables {
        Some(tables) => current_review_indexed(tables, task),
        None => current_review_fetch(task, &|id| store.get("review-records", id)),
    }
}

fn current_review_fetch(
    task: &StoredRecord,
    fetch: &dyn Fn(&str) -> Result<Option<StoredRecord>, WeftonError>,
) -> Result<Option<StoredRecord>, WeftonError> {
    if let Some(request) = non_empty(task, "reviewRequestMessageId") {
        return fetch(&derived_review_id(request));
    }
    let Some(pass) = crate::review_freshness::selected_pass(&task.fields) else {
        return Ok(None);
    };
    let Some(id) = pass.get("id").and_then(text_of) else {
        return Ok(None);
    };
    Ok(fetch(id)?.or_else(|| {
        Some(StoredRecord {
            id: id.into(),
            version: 0,
            fields: pass.clone(),
        })
    }))
}

/// The review recorded for one request, if its verdict has been saved.
pub fn review_by_request(
    store: &dyn StorePort,
    request: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    store.get("review-records", &derived_review_id(request))
}

/// The derived id of the review recorded for one request: the one
/// place that knows the shape, shared by the single read and the
/// screen's batched read.
fn derived_review_id(request: &str) -> String {
    let digest = wefton_foundation::sha256_hex(request.as_bytes());
    format!("review_{}", &digest[..32])
}

/// Whether a review request is finished: a PASS or FAIL verdict is
/// recorded for it — by derived id, by part verdict, or through the
/// task's bound review id. One function for close (which refuses to
/// abandon an unfinished review) and promote (which settles what a
/// promotion leaves open).
pub fn review_request_finished(
    store: &dyn StorePort,
    task: &StoredRecord,
    project: &str,
    task_id: &str,
    request: &str,
) -> Result<bool, WeftonError> {
    let Some(message) = store.get("messages", request)? else {
        return Ok(false);
    };
    if field(&message, "project_id") != Some(project)
        || field(&message, "task_id") != Some(task_id)
        || !matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&JsonValue::String("review_request".into())))
    {
        return Ok(false);
    }
    let has_verdict = |review: &StoredRecord| matches!(review.fields.get("verdict"), Some(JsonValue::String(verdict)) if matches!(verdict.as_str(), "PASS" | "FAIL"));
    if review_by_request(store, request)?.is_some_and(|review| has_verdict(&review)) {
        return Ok(true);
    }
    // A divided review settles its parts into one outcome: only the
    // finishing request owns a review-records row, so a part request is
    // finished once its own part's verdict is recorded.
    if let Some(JsonValue::Object(body)) = message.fields.get("body")
        && let Some(JsonValue::String(part)) = body.get("reviewPart")
        && !part.is_empty()
        && let Some(JsonValue::Object(manifest)) = task.fields.get("reviewParts")
        && let Some(JsonValue::Object(bound)) = manifest.get(part.as_str())
        && matches!(bound.get("request"), Some(JsonValue::String(id)) if id == request)
        && let Some(JsonValue::Object(verdicts)) = task.fields.get("reviewPartVerdicts")
        && let Some(JsonValue::Object(entry)) = verdicts.get(part.as_str())
        && matches!(entry.get("verdict"), Some(JsonValue::String(verdict)) if matches!(verdict.as_str(), "PASS" | "FAIL"))
        && !matches!(task.fields.get("reviewExportReask"), Some(JsonValue::Object(waiting)) if waiting.contains_key(part.as_str()))
    {
        return Ok(true);
    }
    // Some recorded reviews have a non-derived id. The task binds that id
    // to the request; the review record itself supplies the verdict.
    if let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") {
        for review in reviews.iter().rev().take(256) {
            let JsonValue::Object(fields) = review else {
                continue;
            };
            if !matches!(fields.get("requestMessageId"), Some(JsonValue::String(id)) if id == request)
            {
                continue;
            }
            if let Some(JsonValue::String(id)) = fields.get("id")
                && store
                    .get("review-records", id)?
                    .is_some_and(|row| has_verdict(&row))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Where the leader can read the text behind a PASS with an unusable repair.
pub fn repair_refusal_notice(
    review: &BTreeMap<String, JsonValue>,
    task: &str,
    project: &str,
    actor: Option<&str>,
    agent_reader: bool,
) -> Option<String> {
    let reason = Screen::label(Outside::read(
        review.get("repairRefused").and_then(text_of)?,
    ));
    let id = Screen::label(Outside::read(
        review.get("id").and_then(text_of).unwrap_or("-"),
    ));
    let mut words = ["task", "show", task, "--project", project]
        .map(str::to_owned)
        .to_vec();
    if let Some(actor) = actor.filter(|a| !a.trim().is_empty() && *a != "human:runner") {
        words.extend(["--actor".into(), actor.into()]);
    }
    let command = wefton_foundation::next_command::command(&words);
    let en = format!(
        "Reviewer's repair refused ({reason}). The reviewer's verdict text is in review {id} in `{command}`."
    );
    Some(if agent_reader {
        en
    } else {
        format!("{en} / 審查者的修補遭拒（{reason}）。審查原文在 `{command}` 的審查 {id}。")
    })
}

/// One warning for checks named as unrun without execution evidence from either seat.
pub fn unrun_checks(
    store: &dyn StorePort,
    policy: &JsonValue,
    task: &StoredRecord,
    actor: Option<&str>,
) -> Option<String> {
    unrun_checks_inner(store, policy, task, actor, None)
}

/// The queue screen's entry: check evidence comes from the shared
/// review-state tables instead of reads per task. One implementation in
/// [`check_claims`]; this entry only feeds it the tables.
pub fn unrun_checks_indexed(
    store: &dyn StorePort,
    policy: &JsonValue,
    task: &StoredRecord,
    actor: Option<&str>,
    tables: &ReviewStateTables,
) -> Option<String> {
    unrun_checks_inner(store, policy, task, actor, Some(tables))
}

fn unrun_checks_inner(
    store: &dyn StorePort,
    policy: &JsonValue,
    task: &StoredRecord,
    actor: Option<&str>,
    tables: Option<&ReviewStateTables>,
) -> Option<String> {
    let skipped = crate::required_checks::required_not_run_here(policy, &task.fields);
    let mut claims = match check_claims(store, task, tables) {
        Ok(claims) => claims,
        Err(e) => return Some(evidence_error(e)),
    };
    for (name, _) in skipped {
        if crate::required_checks::string(&task.fields, "integratedBatch").is_some() {
            claims.record(name, false);
        } else {
            // The promotion hold already names these checks and why they were skipped.
            claims.unrun.remove(name);
        }
    }
    format_unrun(claims.unrun_names(), actor)
}

/// A batch can contain the same unrun check in several member reports.
pub fn unrun_batch_checks(
    store: &dyn StorePort,
    policy: &JsonValue,
    tasks: impl Iterator<Item = StoredRecord>,
    actor: Option<&str>,
) -> Option<String> {
    let mut names = std::collections::BTreeSet::new();
    for task in tasks {
        let mut claims = match check_claims(store, &task, None) {
            Ok(claims) => claims,
            Err(e) => return Some(evidence_error(e)),
        };
        for (name, _) in crate::required_checks::required_not_run_here(policy, &task.fields) {
            claims.record(name, false);
        }
        names.extend(claims.unrun_names());
    }
    format_unrun(names, actor)
}

fn evidence_error(e: WeftonError) -> String {
    format!(
        "review evidence cannot be read:\n{}",
        Screen::words(Outside::read(e.message), None, 1024)
    )
}

/// The settled reply rows one reviewer filed for one request: from the
/// screen's shared tables when passed, else from one bounded scan.
/// `None` only when the single scan hits its bound or fails — the
/// tables path reads no evidence instead, like an exceeded scan.
fn settled_claim_rows(
    store: &dyn StorePort,
    tables: Option<&ReviewStateTables>,
    request: &str,
    reviewer: &str,
    project: &str,
) -> Option<Vec<StoredRecord>> {
    if let Some(tables) = tables {
        return Some(
            tables
                .settled_for(reviewer, request)
                .iter()
                .filter(|row| field(row, "project_id") == Some(project))
                .cloned()
                .collect(),
        );
    }
    match store.list_bounded(
        "settled-replies",
        &|row| {
            field(row, "message_id") == Some(request)
                && field(row, "agent_id") == Some(reviewer)
                && field(row, "project_id") == Some(project)
        },
        32,
        20_000,
    ) {
        Ok(wefton_state_ports::store::Bounded::Complete(replies)) => Some(replies),
        _ => None,
    }
}

/// A reply is settled before its verdict is recorded. Only a kept answer
/// for this very request can still supply that verdict after a restart.
pub fn review_reply_pending(
    store: &dyn StorePort,
    tables: Option<&ReviewStateTables>,
    request: &str,
    reviewer: &str,
    project: &str,
) -> Result<Option<bool>, WeftonError> {
    let Some(rows) = settled_claim_rows(store, tables, request, reviewer, project) else {
        return Ok(None);
    };
    let turns = rows
        .iter()
        .filter_map(|r| non_empty(r, "turn_id"))
        .collect();
    Ok(Some(store.list_ids("turn-intents", &turns)?.iter().any(
        |intent| {
            field(intent, "role") == Some("reviewer")
                && field(intent, "projectId") == Some(project)
                && field(intent, "agentId") == Some(reviewer)
                && field(intent, "messageId") == Some(request)
        },
    )))
}

fn check_claims(
    store: &dyn StorePort,
    task: &StoredRecord,
    tables: Option<&ReviewStateTables>,
) -> Result<CheckClaims, WeftonError> {
    let review = current_review_with(store, task, tables)?;
    let mut evidence = CheckClaims::default();
    evidence.read_report(&task.fields);
    if crate::required_checks::current_evidence(&task.fields).is_some() {
        evidence.read_checks(&task.fields, "checks");
    }
    if let Some(review) = &review {
        evidence.read(&review.fields);
        let request = field(review, "request_id").or_else(|| field(task, "reviewRequestMessageId"));
        let reviewer =
            field(review, "reviewer_agent_id").or_else(|| field(task, "reviewerAgentId"));
        if let (Some(request), Some(reviewer), Some(project)) =
            (request, reviewer, field(task, "projectId"))
        {
            let replies = if tables.is_some() {
                settled_claim_rows(store, tables, request, reviewer, project)
                    .ok_or_else(|| display_limit("settled-replies"))?
            } else {
                let wefton_state_ports::store::Bounded::Complete(replies) = store.list_bounded(
                    "settled-replies",
                    &|row| {
                        field(row, "message_id") == Some(request)
                            && field(row, "agent_id") == Some(reviewer)
                            && field(row, "project_id") == Some(project)
                    },
                    32,
                    20_000,
                )?
                else {
                    return Err(display_limit("settled-replies"));
                };
                replies
            };
            for reply in &replies {
                if let Some(raw) = field(reply, "reply")
                    .filter(|raw| raw.len() <= crate::messages::MAX_SETTLEMENT_REPLY_BYTES)
                    && let Some(final_answer) = wefton_contracts::turn_text::TurnText::from_stored(
                        raw.to_owned(),
                        match reply.fields.get("early") {
                            Some(JsonValue::Bool(early)) => Some(*early),
                            _ => None,
                        },
                    )
                    .final_answer()
                {
                    let raw = final_answer.text();
                    let parsed = serde_json::from_str::<serde_json::Value>(raw).ok();
                    evidence.read_text(
                        parsed
                            .as_ref()
                            .and_then(|body| body["text"].as_str())
                            .unwrap_or(raw),
                    );
                }
            }
        }
    }
    if let Some(JsonValue::Array(replies)) = task.fields.get("workerTurnReplies")
        && let Some(JsonValue::Object(last)) = replies.last()
        && let Some(reply) = last.get("reply").and_then(text_of)
    {
        evidence.read_text(reply);
    }
    if let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") {
        for review in reviews.iter().rev().take(64) {
            if let JsonValue::Object(review) = review
                && review.get("reportRevision").is_some()
                && review.get("reportRevision") == task.fields.get("reportRevision")
            {
                evidence.read(review);
            }
        }
    }
    Ok(evidence)
}

fn format_unrun(names: impl IntoIterator<Item = String>, actor: Option<&str>) -> Option<String> {
    let names = names.into_iter().collect::<Vec<_>>().join(", ");
    if names.is_empty() {
        return None;
    }
    let names = Screen::inline(Outside::read(names), 1500);
    Some(if actor.is_some_and(|actor| actor.starts_with("agent:")) {
        format!("not run by anyone: {names}")
    } else {
        format!("not run by anyone: {names} / 以上檢查無人執行")
    })
}

#[derive(Default)]
struct CheckClaims {
    ran: std::collections::BTreeSet<String>,
    unrun: std::collections::BTreeSet<String>,
}

impl CheckClaims {
    fn unrun_names(self) -> Vec<String> {
        self.unrun
            .into_iter()
            .filter(|name| !self.ran.contains(name))
            .collect()
    }

    fn read(&mut self, fields: &BTreeMap<String, JsonValue>) {
        self.read_report(fields);
        self.read_checks(fields, "checks");
    }

    fn read_report(&mut self, fields: &BTreeMap<String, JsonValue>) {
        if let Some(summary) = fields.get("summary").and_then(text_of) {
            self.read_text(summary);
        }
        self.read_checks(fields, "reportedChecks");
    }

    fn read_checks(&mut self, fields: &BTreeMap<String, JsonValue>, key: &str) {
        let Some(JsonValue::Array(checks)) = fields.get(key) else {
            return;
        };
        for check in checks.iter().take(128) {
            match check {
                JsonValue::String(line) => self.read_named_check(line),
                JsonValue::Object(fields) => {
                    let Some(name) = fields.get("name").and_then(text_of) else {
                        continue;
                    };
                    let facts = crate::required_checks::row_facts(fields);
                    use crate::required_checks::{CheckOutcome, check_outcome};
                    match check_outcome("", &facts) {
                        CheckOutcome::Passed
                        | CheckOutcome::Failed { .. }
                        | CheckOutcome::Unfinished { .. } => self.record(name, true),
                        CheckOutcome::CouldNotRun { .. } => self.record(name, false),
                    }
                }
                _ => {}
            }
        }
    }

    fn read_text(&mut self, text: &str) {
        let mut in_not_done = false;
        for line in text.lines().take(256) {
            let line = line.trim();
            let bare = line.trim_start_matches(['#', '*', '-', ' ']);
            if let Some(check) = bare.strip_prefix("CHECK ") {
                in_not_done = false;
                self.read_named_check(check);
            } else if let Some(rest) = bare.strip_prefix("NOT DONE:") {
                in_not_done = rest.trim().is_empty();
                let name = rest.trim().strip_prefix("run ").unwrap_or(rest.trim());
                self.record(name.split(" (").next().unwrap_or(""), false);
            } else if in_not_done && line.starts_with(['-', '*']) {
                let name = bare.strip_prefix("run ").unwrap_or(bare);
                self.record(name.split(" (").next().unwrap_or(""), false);
            } else if !line.is_empty() {
                in_not_done = false;
            }
        }
    }

    fn read_named_check(&mut self, line: &str) {
        let check = line.trim().strip_prefix("CHECK ").unwrap_or(line.trim());
        if let Some((name, result)) = check.split_once(": ").or_else(|| check.rsplit_once(':')) {
            if not_run(result) {
                self.record(name, false);
            } else if let Some(code) = result.trim_start().strip_prefix("exit ")
                && code
                    .split_whitespace()
                    .next()
                    .is_some_and(|word| word.parse::<i32>().is_ok())
            {
                self.record(name, true);
            }
        } else {
            let status = check.to_ascii_lowercase();
            if let Some(index) = [" (not run", " not run"]
                .into_iter()
                .filter_map(|mark| status.find(mark))
                .min()
            {
                self.record(&check[..index], false);
            }
        }
    }

    fn record(&mut self, name: &str, ran: bool) {
        let name = name.trim();
        if name.is_empty()
            || matches!(
                name.trim_end_matches('.').to_ascii_lowercase().as_str(),
                "none" | "n/a" | "-"
            )
        {
            return;
        }
        let target = if ran { &mut self.ran } else { &mut self.unrun };
        if target.len() < 128 {
            target.insert(name.chars().take(256).collect());
        }
    }
}

fn not_run(status: &str) -> bool {
    let words = status.trim().to_ascii_lowercase().replace(['_', '-'], " ");
    words.contains("not run") || words.contains("could not run")
}

/// True when the task's current review set is exhausted: the exhaustion
/// marker names the reported revision, so a newer report starts a new
/// generation.
fn review_set_exhausted(task: &StoredRecord) -> bool {
    let exhausted = count_field(task, "reviewExhaustedRevision");
    let Some(exhausted) = exhausted else {
        return false;
    };
    count_field(task, "reportRevision") == Some(exhausted)
}

/// Verdict attempts for a review request: the miss count, and whether a
/// turn asked a question without a verdict.
fn verdict_attempts(
    store: &dyn StorePort,
    request: &str,
) -> Result<Option<(u64, bool)>, WeftonError> {
    let Some(attempt) = store.get("verdict-attempts", request)? else {
        return Ok(None);
    };
    Ok(verdict_attempts_from(&attempt))
}

/// The same verdict attempts from the screen's shared tables.
fn verdict_attempts_indexed(tables: &ReviewStateTables, request: &str) -> Option<(u64, bool)> {
    verdict_attempts_from(tables.attempt_row(request)?)
}

/// Verdict attempts from one row: one parse, two feeds.
fn verdict_attempts_from(attempt: &StoredRecord) -> Option<(u64, bool)> {
    let question_cause =
        attempt.fields.get("cause").and_then(text_of) == Some("question_without_verdict");
    count_field(attempt, "misses").map(|misses| (misses, question_cause))
}

fn display_limit(collection: &str) -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
        message: format!("{collection} cannot be read: scan limit exceeded"),
        details: Default::default(),
    }
}

/// The failed run answering a review request, when the latest attempt of
/// such a run ended failed.
fn run_rows(
    store: &dyn StorePort,
    collection: &str,
    key: &str,
    id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    match store.list_bounded(
        collection,
        &|row| field(row, key) == Some(id),
        4096,
        100_000,
    )? {
        wefton_state_ports::store::Bounded::Complete(rows) => Ok(rows),
        wefton_state_ports::store::Bounded::Exceeded { .. } => Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "Review run scan limit / 已達審查執行掃描上限".into(),
            details: Default::default(),
        }),
    }
}

fn failed_review_run(store: &dyn StorePort, request: &str) -> Result<Option<String>, WeftonError> {
    for row in run_rows(store, "runs", "requestMessageId", request)? {
        let run_id = field(&row, "runId").unwrap_or(&row.id);
        if field(&row, "status") == Some("failed") || run_failed(store, run_id)? {
            return Ok(Some(run_id.to_string()));
        }
    }
    Ok(None)
}

/// Whether a run ended failed: the latest attempt by start reached a
/// terminal row without completing. This mirrors the wait run scan's
/// done rule (completed and never failed), so the state view and the
/// run events cannot disagree about a run.
fn run_failed(store: &dyn StorePort, run_id: &str) -> Result<bool, WeftonError> {
    let rows = store.list("host-run-records", &|row| {
        row.fields.get("runId").and_then(text_of) == Some(run_id)
    })?;
    Ok(run_failed_from_rows(&rows))
}

/// Whether a run ended failed, from its host records: the one fold,
/// shared by the single read and the screen's batched read.
fn run_failed_from_rows<'a>(rows: impl IntoIterator<Item = &'a StoredRecord>) -> bool {
    #[derive(Default)]
    struct Attempt {
        started_ms: Option<u64>,
        ended: bool,
        completed: bool,
        failed: bool,
    }
    impl Attempt {
        fn observe(&mut self, row: &StoredRecord) {
            let field = |key| row.fields.get(key).and_then(text_of);
            match (field("kind"), field("result")) {
                (Some("native-rpc"), Some("completed")) => self.completed = true,
                (Some("native-rpc"), Some("failed" | "error" | "timed_out" | "cancelled"))
                | (Some("cleanup"), Some("cleanup_unconfirmed"))
                | (Some("isolation"), Some("refused")) => self.failed = true,
                _ => {}
            }
            if let Some(at) = field("at").and_then(iso_ms) {
                self.started_ms = Some(self.started_ms.map_or(at, |start| start.min(at)));
                if is_terminal_row(field("kind"), field("result")) {
                    self.ended = true;
                }
            }
        }
    }
    let mut attempts: BTreeMap<Option<String>, Attempt> = BTreeMap::new();
    for row in rows {
        let attempt_id = row
            .fields
            .get("attemptId")
            .and_then(text_of)
            .map(str::to_string);
        attempts.entry(attempt_id).or_default().observe(row);
    }
    let Some(latest) = attempts
        .into_values()
        .max_by_key(|attempt| attempt.started_ms)
    else {
        return false;
    };
    latest.ended && !(latest.completed && !latest.failed)
}

fn is_terminal_row(kind: Option<&str>, result: Option<&str>) -> bool {
    (kind == Some("cleanup") && result == Some("verified_stopped"))
        || (kind == Some("native-rpc")
            && matches!(
                result,
                Some("completed" | "timed_out" | "cancelled" | "failed" | "error")
            ))
}

fn iso_ms(at: &str) -> Option<u64> {
    let since = wefton_foundation::runtime_time::parse_iso_time(at)?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(since.as_millis()).ok()
}

#[cfg(test)]
mod reported_next_tests {
    use super::*;

    fn every_situation() -> Vec<ReviewWait> {
        use crate::messages::ReviewSkip;
        vec![
            ReviewWait::NoReviewer,
            ReviewWait::JoinReviewPending,
            ReviewWait::DeliveredUnreviewed(ReviewSkip::T0),
            ReviewWait::DeliveredUnreviewed(ReviewSkip::NotSampled),
            ReviewWait::DeliveredUnreviewed(ReviewSkip::Off),
            ReviewWait::DeliveredUnreviewed(ReviewSkip::T3Only),
            ReviewWait::Awaiting {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
            },
            ReviewWait::Verdict {
                reviewer: "reviewer-1".into(),
                verdict: "PASS".into(),
                worker: "worker-1".into(),
            },
            ReviewWait::Verdict {
                reviewer: "reviewer-1".into(),
                verdict: "FAIL".into(),
                worker: "worker-1".into(),
            },
            ReviewWait::Verdict {
                reviewer: "reviewer-1".into(),
                verdict: "FAIL".into(),
                worker: "".into(),
            },
            ReviewWait::Verdict {
                reviewer: "reviewer-1".into(),
                verdict: "WEIRD".into(),
                worker: "worker-1".into(),
            },
            ReviewWait::NoVerdict {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
                question_cause: false,
            },
            ReviewWait::NoVerdict {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
                question_cause: true,
            },
            ReviewWait::VendorExhausted,
            ReviewWait::RunFailed {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
                run: "run-1".into(),
                sentence: wefton_contracts::request::words(
                    &wefton_contracts::request::Row::legacy("msg-1"),
                    None,
                    None,
                    None,
                ),
            },
            ReviewWait::Stalled {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
            },
            ReviewWait::ReviewUncertain {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
            },
        ]
    }

    #[test]
    fn reported_answer_closes_only_after_pass_or_policy_skip() {
        let task = StoredRecord {
            id: "task-answer".into(),
            version: 1,
            fields: BTreeMap::from([
                ("state".into(), JsonValue::String("REPORTED".into())),
                ("answerNoChange".into(), JsonValue::Bool(true)),
            ]),
        };
        for situation in every_situation() {
            let (line, command) = review_statement(
                &situation,
                &task.id,
                Some(&task),
                "project",
                Some("human:runner"),
                &|| panic!("answer advice must not resolve main"),
            );
            let command = command.unwrap();
            let ready = matches!(&situation, ReviewWait::DeliveredUnreviewed(_))
                || matches!(&situation, ReviewWait::Verdict { verdict, .. } if verdict == "PASS");
            assert_eq!(
                command == "wefton task close task-answer --project project",
                ready,
                "{line}"
            );
            assert!(
                line.contains(&command) && !line.contains("review promote"),
                "{line}"
            );
        }
    }

    #[test]
    fn every_reported_next_is_accepted_in_reported_state() {
        // Live 12-28: a REPORTED task's Next printed `message send`,
        // which the REPORTED state refuses ("already REPORTED; use task
        // hand-over"). Every printed Next must be one the state accepts:
        // a REPORTED task never takes `message send` (only a review
        // steer to its reviewer does, which the queue never prints).
        for situation in every_situation() {
            let (text, command) = review_statement(
                &situation,
                "task-1",
                None,
                "proj-1",
                Some("human:test"),
                &|| None,
            );
            let command = command.unwrap();
            assert!(
                !command.starts_with("wefton message send"),
                "{situation:?} prints a refused command: {command} ({text})"
            );
            let verb = command
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string();
            assert!(
                matches!(
                    verb.as_str(),
                    "review" | "task" | "status" | "runner" | "wait" | "agent"
                ),
                "{situation:?} prints an unexpected verb: {command}"
            );
            assert!(
                text.contains(&format!("`{command}`")),
                "{situation:?} line must carry its command: {text}"
            );
        }
    }

    #[test]
    fn failed_review_next_restarts_the_same_reviewer() {
        let (text, command) = review_statement(
            &ReviewWait::RunFailed {
                reviewer: "reviewer-1".into(),
                request: "msg-1".into(),
                run: "run-1".into(),
                sentence: wefton_contracts::request::words(
                    &wefton_contracts::request::Row::legacy("msg-1"),
                    None,
                    None,
                    None,
                ),
            },
            "task-1",
            None,
            "proj-1",
            Some("human:test"),
            &|| None,
        );
        let command = command.expect("a failed review names the next command");
        assert!(
            command.starts_with("wefton review assign --task task-1"),
            "a failed review's next step starts it again, not the status that printed it: {command}"
        );
        assert!(text.contains("stopped (from the version before)"), "{text}");
    }

    #[test]
    fn fail_verdict_next_reopens_with_hand_over() {
        let (text, command) = review_statement(
            &ReviewWait::Verdict {
                reviewer: "reviewer-1".into(),
                verdict: "FAIL".into(),
                worker: "worker-1".into(),
            },
            "task-1",
            None,
            "proj-1",
            Some("human:test"),
            &|| None,
        );
        let command = command.unwrap();
        assert!(
            command.starts_with("wefton task hand-over task-1 --agent worker-1"),
            "FAIL next reopens the task: {command}"
        );
        assert!(text.contains("FAIL"), "{text}");
    }
}

#[cfg(test)]
mod workertext_repro_tests {
    use super::*;

    #[test]
    fn quote_review_command_arguments_and_verdict_placeholder() {
        let state = ReviewWait::NoVerdict {
            reviewer: "a;b".into(),
            request: "-request".into(),
            question_cause: false,
        };
        let (_, command) = review_statement(&state, "task name", None, "project", None, &|| None);
        let command = command.unwrap();
        assert!(command.contains("review assign"), "{command}");
        assert!(command.contains("'task name'"), "{command}");
        assert!(!command.contains("review record"), "{command}");
    }

    #[test]
    fn a336_and_a338_stored_question_and_statement() {
        let secret = concat!("sample", "_redaction_fixture_12345");
        let summary = format!("plain summary token={secret} \x1b[2J\n{}", "q".repeat(1450));
        let task = StoredRecord {
            id: "task_repro".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), JsonValue::String("proj_1".into())),
                ("assignee".into(), JsonValue::String("worker-1".into())),
                (
                    "partialReport".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("status".into(), JsonValue::String("PARTIAL".into())),
                        ("summary".into(), JsonValue::String(summary)),
                    ])),
                ),
            ]),
        };
        let (statement, command) = question_statement(&task, "proj_1", Some("agent:lead-1"));
        assert!(
            !statement.contains(secret),
            "A336: raw secret exposed in question_statement: {statement}"
        );
        let cmd_pos = statement.find(&command).expect("command present");
        let q_pos = statement.find("qqqqqqqqqq").expect("question present");
        assert!(
            cmd_pos < q_pos,
            "A338: command must stand before worker text (cmd={cmd_pos}, q={q_pos}): {statement}"
        );
    }
}

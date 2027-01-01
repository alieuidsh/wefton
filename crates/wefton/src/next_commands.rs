//! Next-command builders for the leader flow.
//!
//! Every step of the leader flow prints its `next:` line (and zero or more
//! `also:` alternatives) on stderr: the complete next command, ready to be
//! copied. Stdout keeps its shape, so JSON answers stay pure. A test takes
//! the next command out of the last answer by reading these lines.

use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

fn push_data_dir(words: &mut Vec<String>, data_dir: &std::path::Path, data_source: &str) {
    words.extend(wefton_foundation::next_command::data_dir_args(
        data_dir,
        data_source,
    ));
}

/// The caller's own principal for printed commands: the flag or context
/// actor, else this process's agent binding. Empty when none is known.
pub(crate) fn caller_or_bound(actor: Option<&str>) -> String {
    if let Some(actor) = actor.filter(|actor| !actor.trim().is_empty()) {
        return actor.to_string();
    }
    match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Agent(id) => format!("agent:{id}"),
        _ => String::new(),
    }
}

/// Whether `actor` may open a leader round here: a person or the
/// project's current leader, through the one leadership question.
pub(crate) fn leader_round_actor(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project: &str,
    actor: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let leader = agents.current_leader(project)?;
    Ok(wefton_policy_rules::lead::may_lead(
        &wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: leader.as_deref(),
        },
    ))
}

/// Whether a seat is retired. An old store may still name a retired
/// seat on open tasks (retiring such a seat is refused now); the
/// task's next step hands it over instead of asking the gone seat.
pub(crate) fn seat_retired(project_store: &dyn StorePort, seat: &str) -> bool {
    project_store
        .get("agents", seat)
        .ok()
        .flatten()
        .is_some_and(|row| {
            matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED")
        })
}

/// The retired worker an open task still names, if any. One function
/// for `task show`, `inbox` and the retire refusal's follow-ups: the
/// answer is worked out from the store each time.
pub(crate) fn retired_assignee(
    project_store: &dyn StorePort,
    row: &StoredRecord,
) -> Option<String> {
    let assignee = match row.fields.get("assignee") {
        Some(JsonValue::String(assignee)) if !assignee.is_empty() => assignee,
        _ => return None,
    };
    seat_retired(project_store, assignee).then(|| assignee.clone())
}

/// The retired reviewer a task still waits on, if the verdict for the
/// present report is still outstanding (a recorded verdict or a policy
/// skip needs no reviewer anymore).
pub(crate) fn retired_reviewer_awaited(
    project_store: &dyn StorePort,
    row: &StoredRecord,
) -> Option<String> {
    let reviewer = match row.fields.get("reviewerAgentId") {
        Some(JsonValue::String(reviewer)) if !reviewer.is_empty() => reviewer,
        _ => return None,
    };
    if !seat_retired(project_store, reviewer) {
        return None;
    }
    let situation = match wefton_feature_ports::task_wait::review_situation(project_store, row) {
        Ok(situation) => situation,
        // A review that cannot be read is neither awaited nor settled:
        // this caller refuses to judge it, exactly like
        // `fail_with_worker_gone` does. The screen names the failed
        // read instead of printing an assign step for it.
        Err(_) => return None,
    };
    let settled = matches!(
        situation,
        wefton_feature_ports::task_wait::ReviewWait::Verdict { .. }
            | wefton_feature_ports::task_wait::ReviewWait::DeliveredUnreviewed(_)
    );
    (!settled).then(|| reviewer.clone())
}

/// Whether a task waits on its worker for a restack merge.
pub(crate) fn restack_pending(row: &StoredRecord) -> bool {
    matches!(row.fields.get("restack"), Some(JsonValue::Object(restack)) if matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "pending"))
}

/// The first idle reviewer seat of a project, for handing a review
/// over (the smallest id, so the suggestion is stable); None when no
/// reviewer is free. Bounded: an overflowing or failing lookup also
/// yields None, and the caller then uses words instead of a command —
/// a suggestion lookup never fails the line it serves.
pub(crate) fn first_idle_reviewer(project_store: &dyn StorePort, project: &str) -> Option<String> {
    use wefton_state_ports::store::Bounded;
    let occupied =
        wefton_agents::agent_lifecycle::occupied_seats(project_store, project, "reviewer").ok()?;
    let rows = match project_store.list_bounded(
        "agents",
        &|row| {
            wefton_feature_ports::task_wait::handover_candidate(row, project, "reviewer")
                && !occupied.contains(&row.id)
        },
        64,
        100_000,
    ) {
        Ok(Bounded::Complete(rows)) => rows,
        _ => return None,
    };
    rows.into_iter().map(|row| row.id).min()
}

/// A REPORTED task whose review said FAIL while its worker seat is
/// gone (retired): the leader must give the rework to a live worker,
/// never back to the gone seat. Returns the gone worker and the FAIL
/// reviewer, so the leader's line names both. Only FAIL speaks: a
/// report that still waits, passed, or will promote needs no worker.
pub(crate) fn fail_with_worker_gone(
    project_store: &dyn StorePort,
    row: &StoredRecord,
) -> Option<(String, String)> {
    if !matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "REPORTED") {
        return None;
    }
    let reviewer = match wefton_feature_ports::task_wait::review_situation(project_store, row) {
        Ok(wefton_feature_ports::task_wait::ReviewWait::Verdict {
            reviewer, verdict, ..
        }) if verdict == "FAIL" => reviewer,
        _ => return None,
    };
    let worker = retired_assignee(project_store, row)?;
    Some((worker, reviewer))
}

/// The principal leader steps run as in printed next commands: the current
/// leader seat when there is one, else whoever called.
pub(crate) fn leader_actor(project_store: &dyn StorePort, project: &str, caller: &str) -> String {
    project_store
        .get("leases", project)
        .ok()
        .flatten()
        .and_then(|row| {
            if row.fields.get("released") == Some(&JsonValue::Bool(true))
                || wefton_agents::lease_store::expiry_time(&row.fields)
                    .is_none_or(|expiry| expiry <= std::time::SystemTime::now())
            {
                return None;
            }
            match row
                .fields
                .get("holderId")
                .or_else(|| row.fields.get("leaderId"))
            {
                Some(JsonValue::String(id)) if !id.is_empty() => Some(format!("agent:{id}")),
                _ => None,
            }
        })
        .unwrap_or_else(|| {
            if caller == "human:runner" {
                // An empty word would leave `--actor` without its value.
                "human:<name>".to_string()
            } else {
                caller.to_string()
            }
        })
}

pub(crate) fn show_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "show".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

pub(crate) fn promote_words(
    id: &str,
    project: &str,
    actor: &str,
    main: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = wefton_feature_ports::task_wait::promote_words(id, project, Some(actor), main);
    push_data_dir(&mut words, data_dir, data_source);
    words
}

pub(crate) fn close_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "close".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The one command that finishes a stale promotion: an integrate
/// status, which reconciles every batch in state `publishing`. When a
/// promotion is still running it only says so. Complete and ready to be
/// copied, like the resolve step it mirrors.
pub(crate) fn integrate_status_command(
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> String {
    let payload = "{\"v\":1,\"op\":\"status\"}";
    let left = wefton_foundation::next_command::PrintedCommand::new("printf", &["%s"]).arg(payload);
    let mut right =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "integrate"])
            .arg("--json")
            .flag("project", project)
            .opt_flag(
                "actor",
                if actor.trim().is_empty() {
                    None
                } else {
                    Some(actor)
                },
            );
    if let [_, path] =
        wefton_foundation::next_command::data_dir_args(data_dir, data_source).as_slice()
    {
        right = right.flag("data-dir", path);
    }
    wefton_foundation::next_command::PrintedCommand::pipeline(&[&left, &right])
}

pub(crate) fn cancel_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "close".to_string(),
        id.to_string(),
        "--force".to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// "Waive again" after a stored waiver that does not count for the
/// present report (stale, or without the proof an old store never
/// wrote): the same forced close with the stored reason. Complete and
/// ready to be copied: on a REPORTED task it waive-closes, on a DONE
/// task it rewrites the waiver with fresh proof.
pub(crate) fn waive_again_words(
    id: &str,
    reason: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "close".to_string(),
        id.to_string(),
        "--force".to_string(),
        "--waive-review".to_string(),
        reason.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The reason a "waive again" command reuses: the stored waiver's own
/// reason, or a fallback when it names none, so the command always runs.
pub(crate) fn waive_again_reason(row: &StoredRecord) -> String {
    match row.fields.get("reviewWaiver") {
        Some(JsonValue::Object(waiver)) => match waiver.get("reason") {
            Some(JsonValue::String(reason)) if !reason.trim().is_empty() => reason.clone(),
            _ => "waived again".to_string(),
        },
        _ => "waived again".to_string(),
    }
}

/// The printed drop of a task the leader gives up on: complete and
/// ready to be copied.
pub(crate) fn drop_words(
    id: &str,
    project: &str,
    actor: &str,
    reason: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "close".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
        "--drop".to_string(),
        "--reason".to_string(),
        reason.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

pub(crate) fn assign_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "review".to_string(),
        "assign".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The leader's return that opens one more round past a spent budget.
pub(crate) fn return_round_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "return".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
        "--reason".to_string(),
        "one-more-round".to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The leader's re-assignment that opens one more round past a spent
/// budget, with the seat that reviewed last when it is known.
pub(crate) fn assign_round_words(
    id: &str,
    project: &str,
    actor: &str,
    reviewer: Option<&str>,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "review".to_string(),
        "assign".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
    ];
    if let Some(reviewer) = reviewer {
        words.push("--reviewer".to_string());
        words.push(reviewer.to_string());
    }
    words.push("--actor".to_string());
    words.push(actor.to_string());
    push_data_dir(&mut words, data_dir, data_source);
    words
}

pub(crate) fn verify_words(
    id: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "review".to_string(),
        "verify".to_string(),
        "--task".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// A task's stored assignment generation, for the printed report line: zero
/// when the task predates transfers or was never handed over.
pub(crate) fn task_epoch(fields: &std::collections::BTreeMap<String, JsonValue>) -> u64 {
    match fields.get("ownerEpoch") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(0)
        }
        _ => 0,
    }
}

pub(crate) fn report_words(
    id: &str,
    project: &str,
    worker_actor: &str,
    summary: &str,
    epoch: u64,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "report".to_string(),
        id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        worker_actor.to_string(),
        "--summary".to_string(),
        summary.to_string(),
    ];
    // A copied line replays the assignment it was printed for: a nonzero
    // stored epoch travels with it, or the guard refuses the report.
    if epoch != 0 {
        words.push("--owner-epoch".to_string());
        words.push(epoch.to_string());
    }
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The summary of each printed re-report command. Windows requires
/// the seat's commit in the summary.
pub(crate) fn report_summary(task_id: &str, rest: &str) -> String {
    use wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD;
    format!("TASK_REPORT {task_id}: COMPLETE{WORKER_REPORT_TIP_FIELD} {rest}")
}

/// The seat's worktree for the printed restack command, when the assignee
/// record names one. Best effort: never fails the caller.
pub(crate) fn seat_worktree(project_store: &dyn StorePort, assignee: &str) -> Option<String> {
    let agent = project_store.get("agents", assignee).ok().flatten()?;
    match agent.fields.get("worktree") {
        Some(JsonValue::String(worktree)) if !worktree.is_empty() => Some(worktree.clone()),
        _ => match agent.fields.get("worktreePath") {
            Some(JsonValue::String(worktree)) if !worktree.is_empty() => Some(worktree.clone()),
            _ => None,
        },
    }
}

pub(crate) fn missing_restack_worktree_line() -> String {
    "next: none (the worker's worktree is not recorded; ask the project leader to restore it before restacking / 未記錄工作者的工作目錄；請專案負責人先還原，再重新整理分支)".into()
}

/// The one command that restacks a seat onto its target, ready to copy: the
/// report is not the next step until this has run.
pub(crate) fn rebase_line(worktree: &str, target: &str) -> String {
    use wefton_foundation::next_command::quote;
    format!("next: git -C {} rebase {}", quote(worktree), quote(target))
}

/// The one command that joins a seat with its target, ready to copy: merge
/// main in, resolve by hand, then report. The report is not the next step
/// until this has run.
pub(crate) fn merge_line(worktree: &str, target: &str) -> String {
    use wefton_foundation::next_command::quote;
    format!("next: git -C {} merge {}", quote(worktree), quote(target))
}

/// The one command that asks another seat the same question, ready to
/// copy: the same task, text and flags, a fresh request id. No
/// placeholder: every word runs as it stands. With no extras it is also
/// the ask that starts the seat's turn, as `task hand-over` prints it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ask_words(
    seat: &str,
    project: &str,
    actor: &str,
    task: &str,
    task_text: Option<&str>,
    from: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    tier: Option<&str>,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "agent".to_string(),
        "ask".to_string(),
        "--agent".to_string(),
        seat.to_string(),
        "--task".to_string(),
        task.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    for (flag, value) in [
        ("--task-text", task_text),
        ("--from", from),
        ("--model", model),
        ("--effort", effort),
        ("--tier", tier),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            words.push(flag.to_string());
            words.push(value.to_string());
        }
    }
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The one command that gives a task to another seat, ready to copy: an
/// ask never moves a task, so every suggestion to move one names this.
pub(crate) fn handover_words(
    task: &str,
    agent: &str,
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "task".to_string(),
        "hand-over".to_string(),
        task.to_string(),
        "--agent".to_string(),
        agent.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// Seat a new worker without queuing a turn: the hire step for a task
/// nobody can take yet. The re-shown task then names the hand-over.
/// `<worker>` is the name the person picks, as in the guide.
pub(crate) fn hire_words(
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "agent".to_string(),
        "spawn".to_string(),
        "--name".to_string(),
        "<worker>".to_string(),
        "--seat".to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// The store inspection command a read failure names: `wefton doctor`
/// looks at the same data directory the failed read used.
pub(crate) fn doctor_words(data_dir: &std::path::Path, data_source: &str) -> Vec<String> {
    let mut words = vec!["doctor".to_string()];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

/// Print prepared `next:`/`also:` lines on stderr.
pub(crate) fn emit(lines: &[String]) {
    if !lines.is_empty() {
        crate::guide_hint::printed();
    }
    for line in lines {
        wefton_foundation::eprintln_clean!("{line}");
    }
}

/// The one decision behind every `next:`/`also:` line: a person at the
/// terminal reads them; a machine's stdout and stderr stay as they were on
/// main. A machine reads where `--json` was asked, inside a `batch` line, on
/// a worker's or reviewer's channel, or in a command the runner runs (those
/// reach the handler with a scoped agent).
pub(crate) fn person_reads(json: bool, channeled: bool) -> bool {
    !json && !channeled && !wefton_cli::cli_batch::in_batch()
}

/// The `--json` signal for the gate: the context flag or the raw flag, the
/// way the top-level error rendering reads it.
pub(crate) fn json_flag(context: &GlobalContext, args: &[String]) -> bool {
    context.json_output || args.iter().any(|arg| arg == "--json")
}

/// Print prepared `next:`/`also:` lines on stderr, unless a machine reads
/// the answer. Every success path prints through here.
pub(crate) fn emit_for(
    context: &GlobalContext,
    args: &[String],
    channeled: bool,
    lines: &[String],
) {
    emit_gated(json_flag(context, args), channeled, lines);
}

/// The same gate without an argv in scope: `--json` can only arrive through
/// the context there.
pub(crate) fn emit_gated(json: bool, channeled: bool, lines: &[String]) {
    if !lines.is_empty() && person_reads(json, channeled) {
        defer_or_emit(lines);
    }
}

/// A refusal carries the one command that helps as error detail `next`
/// (the bare `wefton ...` command, without the `next: ` prefix). The
/// top-level rendering prints it after the error, only for a person; a
/// machine's stderr stays as it was on main, and a batch line only keeps
/// the reason code.
pub(crate) fn refusal_next(
    mut error: wefton_foundation::core_error::WeftonError,
    words: &[String],
) -> wefton_foundation::core_error::WeftonError {
    error.details.insert(
        "next".into(),
        wefton_foundation::core_error::JsonValue::String(wefton_foundation::next_command::command(
            words,
        )),
    );
    error
}

std::thread_local! {
    static DEFERRED: std::cell::RefCell<Vec<Vec<String>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn defer_or_emit(lines: &[String]) {
    let buffered = DEFERRED.with(|stack| {
        if let Some(top) = stack.borrow_mut().last_mut() {
            top.extend(lines.iter().cloned());
            true
        } else {
            false
        }
    });
    if !buffered {
        emit(lines);
    }
}

/// Hold every `next:`/`also:` line printed inside `body` and hand them back:
/// `agent ask --run` prints its lines only after the whole command has
/// succeeded, never before a refusal it has not survived. Its only caller
/// is Linux-only, so other platforms keep it without a use.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn defer_next<T>(body: impl FnOnce() -> T) -> (T, Vec<String>) {
    DEFERRED.with(|stack| stack.borrow_mut().push(Vec::new()));
    let out = body();
    let lines = DEFERRED.with(|stack| stack.borrow_mut().pop().unwrap_or_default());
    (out, lines)
}

/// Keep a printed command in the data directory selected by this caller.
pub fn command_at_data_dir(
    mut command: String,
    data_dir: &std::path::Path,
    data_source: &str,
) -> String {
    let args = wefton_foundation::next_command::data_dir_args(data_dir, data_source);
    if !args.is_empty() {
        let suffix = args
            .iter()
            .map(|word| format!(" {}", wefton_foundation::next_command::quote(word)))
            .collect::<String>();
        // The rendered ` -- ` is an option terminator only outside quotes.
        let mut quote = None;
        let mut escaped = false;
        let mut boundary = None;
        for (index, ch) in command.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && quote != Some('\'') {
                escaped = true;
                continue;
            }
            if (ch == '\'' || ch == '"') && (quote.is_none() || quote == Some(ch)) {
                quote = if quote.is_none() { Some(ch) } else { None };
                continue;
            }
            if quote.is_none() && command[index..].starts_with(" --data-dir ") {
                return command;
            }
            if quote.is_none() && command[index..].starts_with(" -- ") {
                boundary = Some(index);
                break;
            }
        }
        if let Some(index) = boundary {
            command.insert_str(index, &suffix);
        } else {
            command.push_str(&suffix);
        }
    }
    command
}

pub(crate) fn set_main_branch_words(
    project: &str,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    let mut words = vec![
        "project".to_string(),
        "set-main-branch".to_string(),
        "<name>".to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ];
    push_data_dir(&mut words, data_dir, data_source);
    words
}

pub(crate) fn project_main(
    root_store: &dyn StorePort,
    project: &str,
) -> Result<
    Option<wefton_feature_ports::main_ref::ResolvedMain>,
    wefton_foundation::core_error::WeftonError,
> {
    crate::project_main::resolve_for_project(root_store, project)
        .map(|resolved| resolved.map(|(_, main, _)| main))
}

/// The commit of the project's main branch for a command that names it; `None` keeps the placeholder.
pub(crate) fn main_oid(root_store: &dyn StorePort, project: &str) -> Option<String> {
    project_main(root_store, project)
        .ok()
        .flatten()
        .map(|main| main.oid)
}

/// Verification and promotion retries can both revisit a published task.
/// Recheck the receipt against today's main before suggesting close.
pub(crate) fn after_promotion(
    state: &dyn StatePorts,
    project: &str,
    row: &StoredRecord,
    leader: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Option<String> {
    use wefton_feature_ports::required_checks::string;
    use wefton_foundation::next_command::{next_line, next_none};
    let batch = string(&row.fields, "integratedBatch")?;
    let store = state.project_store(project).ok()?;
    let receipt = store.get("integration-batches", batch).ok()??;
    wefton_feature_ports::main_ref::promoted_tip_for_report(row, &receipt)?;
    match string(&row.fields, "state")? {
        "REPORTED" => {
            let situation = wefton_feature_ports::task_wait::review_situation(store, row).ok()?;
            crate::task_close::task_settlement::ready_to_close_on_main(
                state.store(),
                store,
                project,
                row,
                &situation,
            )
            .then(|| {
                next_line(&close_words(
                    &row.id,
                    project,
                    leader,
                    data_dir,
                    data_source,
                ))
            })
        }
        "DONE" => Some(next_none("task is done", "任務已完成")),
        _ => None,
    }
}

/// The verify state label: a recorded FAIL verdict reads as fail, a moved
/// tip as stale, otherwise the display state.
pub(crate) fn verify_state_label(
    fail: &Option<String>,
    tip: &Option<String>,
    display: &str,
) -> String {
    match (fail, tip) {
        (Some(reviewed), Some(tip)) if reviewed == tip => "fail".to_string(),
        (Some(_), Some(_)) => "stale".to_string(),
        _ => display.to_string(),
    }
}

/// Only a FAIL that reopened the task can ask the worker for another
/// report. At the round limit or after retirement the leader acts first.
pub(crate) fn rework_in_progress(row: &StoredRecord) -> bool {
    matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "IN_PROGRESS")
}

/// The `next:`/`also:` lines for `review verify`. Empty when the project is
/// unknown (no complete command can be built).
#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_next_lines(
    state: &dyn StatePorts,
    project: Option<&str>,
    row: &wefton_state_ports::store::StoredRecord,
    caller: &str,
    state_label: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    use wefton_foundation::next_command::{also_line, next_line};
    let Some(project) = project else {
        return Vec::new();
    };
    let Ok(project_store) = state.project_store(project) else {
        return Vec::new();
    };
    let leader = leader_actor(project_store, project, caller);
    if leader.is_empty() || leader == "system:wefton" {
        return Vec::new();
    }
    if let Some(line) = after_promotion(state, project, row, &leader, data_dir, data_source) {
        return vec![line];
    }
    use wefton_feature_ports::task_wait::{DeliveryStep, delivery_step};
    let task = row.id.as_str();
    match delivery_step(row) {
        DeliveryStep::AnswerSaved => {
            return vec![wefton_foundation::next_command::next_none(
                "answer saved",
                "已儲存回答",
            )];
        }
        DeliveryStep::CloseAnswer if state_label == "fresh" => {
            return vec![next_line(&close_words(
                task,
                project,
                &leader,
                data_dir,
                data_source,
            ))];
        }
        _ => {}
    }
    match state_label {
        "fresh" => match project_main(state.store(), project) {
            Ok(Some(resolved)) => vec![next_line(&promote_words(
                task,
                project,
                &leader,
                &resolved.oid,
                data_dir,
                data_source,
            ))],
            Err(_) => vec![next_line(&set_main_branch_words(
                project,
                &leader,
                data_dir,
                data_source,
            ))],
            Ok(None) => vec![next_line(&show_words(
                task,
                project,
                &leader,
                data_dir,
                data_source,
            ))],
        },
        "stale" | "unverifiable" => vec![next_line(&assign_words(
            task,
            project,
            &leader,
            data_dir,
            data_source,
        ))],
        "fail" if rework_in_progress(row) => {
            let worker = match row.fields.get("assignee") {
                Some(JsonValue::String(assignee)) => Some(format!("agent:{assignee}")),
                _ => None,
            };
            let epoch = task_epoch(&row.fields);
            match worker {
                Some(worker) => vec![
                    next_line(&report_words(
                        task,
                        project,
                        &worker,
                        &report_summary(task, "<what changed>"),
                        epoch,
                        data_dir,
                        data_source,
                    )),
                    also_line(&show_words(task, project, &leader, data_dir, data_source)),
                ],
                None => vec![next_line(&show_words(
                    task,
                    project,
                    &leader,
                    data_dir,
                    data_source,
                ))],
            }
        }
        _ => vec![next_line(&show_words(
            task,
            project,
            &leader,
            data_dir,
            data_source,
        ))],
    }
}

/// The gate truth table: any machine reader suppresses every line.
#[cfg(test)]
mod gate_tests {
    use super::*;

    #[test]
    fn quote_data_dir_precedes_only_unquoted_terminator() {
        let command = "wefton message send --task 'a -- b' -- -holder '<answer>'";
        let rendered = command_at_data_dir(
            command.to_owned(),
            std::path::Path::new("/tmp/data path"),
            "flag",
        );
        assert_eq!(
            rendered,
            "wefton message send --task 'a -- b' --data-dir '/tmp/data path' -- -holder '<answer>'"
        );
    }

    #[test]
    fn only_a_person_reads_next_lines() {
        // (json, channeled) -> prints. A batch line is covered by the
        // process-wide flag the audience test drives end to end.
        for (json, channeled, prints) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
            (true, true, false),
        ] {
            assert_eq!(
                person_reads(json, channeled),
                prints,
                "json={json} channeled={channeled}"
            );
        }
    }

    #[test]
    fn json_flag_reads_the_context_or_the_raw_flag() {
        let context = GlobalContext {
            data_dir: std::path::PathBuf::new(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let plain = ["task".to_string(), "show".to_string(), "t".to_string()];
        assert!(!json_flag(&context, &plain));
        let flagged = ["task".to_string(), "show".to_string(), "--json".to_string()];
        assert!(json_flag(&context, &flagged));
        let ctx = GlobalContext {
            json_output: true,
            ..context
        };
        assert!(json_flag(&ctx, &plain));
    }

    #[test]
    fn break_leadwords_printed_close_carries_project() {
        // Every task-id command accepts --project so a printed command can
        // be re-targeted. The printed `task close` must carry it.
        let words = super::close_words(
            "task_1",
            "p",
            "human:alex",
            std::path::Path::new("/tmp/break-lw"),
            "flag",
        );
        assert!(
            words.iter().any(|w| w == "--project"),
            "printed close lacks --project: {words:?}"
        );
    }

    #[test]
    fn break_leadwords_printed_cancel_carries_project() {
        let words = super::cancel_words(
            "task_1",
            "p",
            "human:alex",
            std::path::Path::new("/tmp/break-lw"),
            "flag",
        );
        assert!(
            words.iter().any(|w| w == "--project"),
            "printed cancel lacks --project: {words:?}"
        );
    }

    #[test]
    fn every_printed_command_carries_project() {
        // The whole table: every printed `wefton` command carries
        // --project with the project, so it can be re-targeted by
        // editing flags. (`rebase_line` is a git command, not a
        // `wefton` one, so it is not in this table.)
        let dir = std::path::Path::new("/tmp/break-lw");
        let all: Vec<(&str, Vec<String>)> = vec![
            (
                "show",
                super::show_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "promote",
                super::promote_words("task_1", "p", "human:alex", "main", dir, "flag"),
            ),
            (
                "close",
                super::close_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "cancel",
                super::cancel_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "drop",
                super::drop_words("task_1", "p", "human:alex", "why", dir, "flag"),
            ),
            (
                "assign",
                super::assign_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "return_round",
                super::return_round_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "assign_round",
                super::assign_round_words("task_1", "p", "human:alex", Some("rev"), dir, "flag"),
            ),
            (
                "assign_round_no_reviewer",
                super::assign_round_words("task_1", "p", "human:alex", None, dir, "flag"),
            ),
            (
                "verify",
                super::verify_words("task_1", "p", "human:alex", dir, "flag"),
            ),
            (
                "report",
                super::report_words("task_1", "p", "agent:w", "s", 0, dir, "flag"),
            ),
            (
                "report_epoch",
                super::report_words("task_1", "p", "agent:w", "s", 3, dir, "flag"),
            ),
            (
                "handover",
                super::handover_words("task_1", "agent:w", "p", "human:alex", dir, "flag"),
            ),
        ];
        for (name, words) in &all {
            let at = words
                .iter()
                .position(|w| w == "--project")
                .unwrap_or_else(|| panic!("{name} lacks --project: {words:?}"));
            assert_eq!(
                words.get(at + 1).map(String::as_str),
                Some("p"),
                "{name} names no project: {words:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::store::InsertRecord;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn open_store(dir: &std::path::Path) -> wefton_storage::st_store::FileStore {
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    }

    /// R8 next commands: the project is a linked worktree, and the main-branch lookup still
    /// answers.
    #[test]
    fn project_main_on_a_linked_worktree_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("file.txt"), "v\n").unwrap();
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-qm", "base"]);
        let linked = root.join("linked");
        git(
            &main,
            &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");
        let head = git(&linked, &["rev-parse", "refs/heads/main"]);
        // The row the person's open would have stored for this linked worktree.
        let common = main.join(".git").canonicalize().unwrap();
        let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);

        let data = root.join("data");
        std::fs::create_dir(&data).unwrap();
        let store = open_store(&data);
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "proj_0123456789abcdef0123456789abcdef".into(),
                    fields: [
                        (
                            "repo".to_string(),
                            JsonValue::String(linked.to_str().unwrap().to_owned()),
                        ),
                        (
                            wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.to_string(),
                            stored.json(),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        assert_eq!(
            project_main(&store, "proj_0123456789abcdef0123456789abcdef")
                .unwrap()
                .map(|resolved| resolved.oid),
            Some(head)
        );
    }

    /// The review's case: a worktree path with a line break prints a
    /// runnable one-line `git -C ... rebase` that reaches exactly that
    /// path on every shell; a trailing line break names the folder.
    #[cfg(unix)]
    #[test]
    fn rebase_line_with_a_line_break_runs_with_the_true_path() {
        let worktree = "/tmp/wt-a\nb";
        let line = rebase_line(worktree, "main");
        assert!(line.starts_with("next: git -C "), "{line:?}");
        assert!(!line.contains('\n'), "{line:?}");
        assert!(line.contains("$(printf"), "{line:?}");
        let command = line.strip_prefix("next: ").unwrap();
        for shell in ["sh", "dash", "bash"] {
            let script = format!("git() {{ printf '%s\\0' \"$@\"; }}; {command}");
            let output = std::process::Command::new(shell)
                .args(["-c", &script])
                .output()
                .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
            assert!(output.status.success(), "{shell} {line:?}: {output:?}");
            assert!(output.stderr.is_empty(), "{shell} {line:?}: {output:?}");
            let mut argv: Vec<Vec<u8>> = output
                .stdout
                .split(|byte| *byte == 0)
                .map(<[u8]>::to_vec)
                .collect();
            assert_eq!(argv.pop(), Some(Vec::new()), "{shell} {line:?}");
            assert_eq!(
                argv,
                vec![
                    b"-C".to_vec(),
                    worktree.as_bytes().to_vec(),
                    b"rebase".to_vec(),
                    b"main".to_vec(),
                ],
                "{shell} {line:?}"
            );
        }
        let trailing = rebase_line("/tmp/wt\n", "main");
        assert!(trailing.contains("ends in a line break"), "{trailing:?}");
        assert!(trailing.contains("it lies in '/tmp'"), "{trailing:?}");
    }
}

#[cfg(test)]
mod leader_actor_tests {
    #[test]
    fn a_runner_without_a_leader_still_names_an_actor() {
        let temp = tempfile::tempdir().unwrap();
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: temp.path().to_path_buf(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            });
        let actor = super::leader_actor(&store, "project_1", "human:runner");
        assert_eq!(actor, "human:<name>");
    }
}

#[cfg(test)]
mod break_joinfive_p1_tests {
    // The two review_situation callers disagree on Err.
    // retired_reviewer_awaited maps Err to Some (awaited, shows assign) while
    // fail_with_worker_gone maps the same Err to None (hides rework). For one
    // corrupt REPORTED task with a retired worker and reviewer they must
    // agree (both surface the read failure, never split).
    #[test]
    fn break_joinfive_p1_review_error_callers_agree() {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct ReviewReadsFail<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected review read failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for ReviewReadsFail<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                if collection == "review-records" {
                    return Err(injected());
                }
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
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
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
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
        let store = wefton_testkit::store::FakeStore::new();
        for (id, role) in [("worker-gone", "worker"), ("reviewer-gone", "reviewer")] {
            store.seed(
                "agents",
                StoredRecord {
                    id: id.into(),
                    version: 1,
                    fields: [
                        ("status".into(), JsonValue::String("RETIRED".into())),
                        ("projectId".into(), JsonValue::String("project_both".into())),
                        ("role".into(), JsonValue::String(role.into())),
                    ]
                    .into(),
                },
            );
        }
        let failing = ReviewReadsFail(&store);
        let row = StoredRecord {
            id: "task_both".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("REPORTED".into())),
                ("assignee".into(), JsonValue::String("worker-gone".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("reviewer-gone".into()),
                ),
                (
                    "reviewRequestMessageId".into(),
                    JsonValue::String("msg-1".into()),
                ),
                ("projectId".into(), JsonValue::String("project_both".into())),
            ]
            .into(),
        };
        let awaited = super::retired_reviewer_awaited(&failing, &row);
        let failed = super::fail_with_worker_gone(&failing, &row);
        assert!(
            awaited.is_none() && failed.is_none(),
            "both callers must refuse to judge a review they cannot read (got awaited={awaited:?}, failed={failed:?})"
        );
    }
}
